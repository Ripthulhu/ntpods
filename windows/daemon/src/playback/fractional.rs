// SPDX-License-Identifier: GPL-3.0-only
//! Timed WX receiver estimates and optional 15 ms ELD clock steering.
//! Rate is absolute. Both ACX and packet pacing follow the same virtual clock.
use std::io;

const PERIOD_MS: u64 = 5_000;
const SLOT_MS: u64 = 200;
const SLOTS: usize = (PERIOD_MS / SLOT_MS) as usize;
const FRESH_MS: u64 = 100;
// At most 1.5 ms of extra sender time per five seconds at this rate.
const GUARD_PPM: i32 = 300;
const LOW_MS: u16 = 5;
const GUARD_MAX_MEDIAN_MS: f64 = 23.0;
const _: () = assert!(2 * SLOTS <= u64::BITS as usize);
// Model tuning for loss of previously useful feedback. A small positive
// margin prioritizes avoiding underruns over reaching the target quickly.
const LOSS_MARGIN_PPM: f64 = 15.0;

pub(super) enum Gate {
    Allow,
    Busy,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Decision {
    pub median_half_ms: u16,
    pub slots: u8,
    pub low_slots: u8,
    pub dip_slots: u8,
    pub guarded: bool,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Reading {
    pub wx_ms: Option<u16>,
    pub wx_stale: bool,
    pub motion_counts: Option<[u64; 5]>,
    pub ppm: i32,
    pub source: Source,
    pub decision: Option<Decision>,
    pub decided: bool,
    pub error: Option<i32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Source {
    #[default]
    Nominal,
    Initial,
    Feedback,
    Fallback,
    Unavailable,
}

// Slow pole of the 9B47 five-second loop. The initial AVDTP measurement is
// near the end of a 10 ms access unit. Use its midpoint, not its peak.
fn initial(ms: f64) -> f64 {
    ((ms - 20.0) * 0.734_777_989).clamp(0.0, 100.0)
}

struct Control {
    generation: u32,
    next: u64,
    slots: [u16; SLOTS],
    // One bit per 200 ms slot. The upper window collects the current dips,
    // the lower window holds dips from the preceding covered decision.
    dips: u64,
    last_valid: Option<u64>,
    startup_ppm: f64,
    tracked: f64,
    fallback: f64,
    source: Source,
    decision: Option<Decision>,
    ppm: i32,
}

impl Control {
    fn lost_feedback(&self, now: u64) -> bool {
        (self.ppm < 0 || self.decision.is_some_and(|d| d.guarded))
            && self
                .last_valid
                .is_none_or(|at| now.saturating_sub(at) > 500)
    }

    fn observe(&mut self, at: u64, ms: u16) {
        if self.source == Source::Nominal || !(1..=500).contains(&ms) {
            return;
        }
        self.last_valid = Some(at);
        let start = self.next - PERIOD_MS;
        if (start..self.next).contains(&at) {
            let slot = ((at - start) / SLOT_MS) as usize;
            self.slots[slot] = ms;
            if ms <= LOW_MS {
                self.dips |= 1 << (SLOTS + slot);
            }
        }
    }

    fn decide(&mut self, now: u64) -> i32 {
        // One observation per time slot prevents bursts or a cached value
        // from standing in for five seconds of coverage.
        let mut values = std::mem::take(&mut self.slots);
        let dips = std::mem::take(&mut self.dips);
        let timely = now >= self.next
            && now - self.next <= SLOT_MS
            && self
                .last_valid
                .is_some_and(|at| now.saturating_sub(at) <= SLOT_MS);
        self.next = now + PERIOD_MS;
        if self.source == Source::Nominal {
            self.source = Source::Initial;
        } else if timely && values[SLOTS - 1] > 0 && values.iter().filter(|&&v| v > 0).count() >= 20
        {
            values.sort_unstable();
            let valid = &values[values.partition_point(|&v| v == 0)..];
            let median_half_ms = valid[valid.len() / 2] + valid[(valid.len() - 1) / 2];
            let median = f64::from(median_half_ms) * 0.5;
            let excess = (median - 20.0).max(0.0);
            self.tracked = (self.tracked + 0.011_844_717 * excess).min(100.0);
            self.fallback = (self.tracked + initial(median) + LOSS_MARGIN_PPM).min(100.0);
            self.source = Source::Feedback;
            // The receiver can keep draining at nominal speed. Restore the
            // startup bias gradually across the estimator's 20–15 ms transition.
            let blend = ((20.0 - median) / 5.0).clamp(0.0, 1.0);
            let correction = -25.0 * (excess + (median - 15.0).min(0.0));
            let rate = (correction + self.startup_ppm * blend)
                .round()
                .clamp(-1000.0, 1000.0) as i32;
            // A burst straddling a slot boundary must not count twice.
            // Require a new dip and at least one intervening slot between
            // the earliest and latest dips. Never accumulate a rate offset.
            let current = dips >> SLOTS;
            if median <= GUARD_MAX_MEDIAN_MS {
                self.dips = current;
            }
            let guarded = self.dips != 0
                && dips.ilog2() - dips.trailing_zeros() >= 2
                && rate < GUARD_PPM;
            self.decision = Some(Decision {
                median_half_ms,
                slots: valid.len() as u8,
                low_slots: valid.partition_point(|&ms| ms <= LOW_MS) as u8,
                dip_slots: current.count_ones() as u8,
                guarded,
            });
            return if guarded { GUARD_PPM } else { rate };
        } else {
            // Never keep draining the receiver on the last known estimate.
            self.source = Source::Fallback;
            self.decision = None;
        }
        self.fallback.round() as i32
    }
}

pub(super) struct Clock {
    enabled: bool,
    control: Option<Control>,
    error: Option<i32>,
    pending_cancel: Option<u32>,
    last_ms: u64,
    epoch: Option<u64>,
    primary: Option<u64>,
}

impl Clock {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            control: None,
            last_ms: 0,
            epoch: None,
            primary: None,
            error: None,
            pending_cancel: None,
        }
    }

    // Only the fresh report for this specific automatic target can seed a hold.
    pub fn seed(&mut self, generation: u32, report_tenths: u16, settled_ms: u64) {
        if self.enabled
            && self.error.is_none()
            && self.control.is_none()
            && (150..=5000).contains(&report_tenths)
        {
            let startup_ppm = initial(f64::from(report_tenths) / 10.0).round();
            self.control = Some(Control {
                generation,
                next: settled_ms,
                slots: [0; SLOTS],
                dips: 0,
                last_valid: None,
                startup_ppm,
                tracked: 0.0,
                fallback: startup_ppm,
                source: Source::Nominal,
                decision: None,
                ppm: 0,
            });
        }
    }

    pub fn reset(
        &mut self,
        now_ms: u64,
        write: impl FnOnce(u32, i32) -> io::Result<()>,
    ) -> io::Result<()> {
        self.last_ms = now_ms;
        self.epoch = None;
        self.primary = None;
        if let Some(c) = self.control.take() {
            if c.ppm != 0 {
                self.pending_cancel = Some(c.generation);
            }
        }
        // A failed cancellation remains a cleanup obligation. Never apply
        // it to a new producer, including on an in-place re-prime.
        if let Some(id) = self.pending_cancel {
            if let Err(e) = write(id, 0) {
                self.error = Some(e.raw_os_error().unwrap_or(-1));
                return Err(e);
            }
            self.pending_cancel = None;
        }
        Ok(())
    }

    // The sensor subscription can change without a new playback session.
    // Discard both windows and withdraw a slowdown or temporary guard.
    pub fn observe_epoch(&mut self, epoch: u64) {
        if self.epoch.replace(epoch).is_some_and(|old| old != epoch) {
            if let Some(c) = &mut self.control {
                c.slots.fill(0);
                c.dips = 0;
                c.last_valid = None;
            }
        }
    }

    pub fn due(&self, now: u64) -> bool {
        self.control
            .as_ref()
            .is_some_and(|c| now >= c.next || c.lost_feedback(now))
    }

    pub fn sample(
        &mut self,
        now: u64,
        sensor: Option<(u64, Option<(u64, u16)>)>,
        generation: u32,
        gate: Gate,
        mut write: impl FnMut(u32, i32) -> io::Result<()>,
    ) -> Reading {
        let mut changed = false;
        let mut decided = false;
        let mut wx_stale = false;
        // A newly arrived sample must not conceal a gap or an epoch reset.
        let lost = self.control.as_ref().is_some_and(|c| c.lost_feedback(now));
        let wx_ms = sensor.and_then(|(primary, reading)| {
            // Generation zero without a reading is still waiting for the first role report.
            if primary != 0 || self.primary.is_some() || reading.is_some() {
                changed = self
                    .primary
                    .replace(primary)
                    .is_some_and(|old| old != primary);
            }
            let (at, ms) = reading?;
            if at <= self.last_ms || at > now || ms == u16::MAX {
                return None;
            }
            // Count a late first observation only once, even if an ordinary
            // pose leaves the same trailer in the tracker for many polls.
            self.last_ms = at;
            if now - at > FRESH_MS {
                wx_stale = true;
                return None;
            }
            if let Some(c) = &mut self.control {
                c.observe(at, ms);
            }
            Some(ms)
        });
        if let Some(c) = &mut self.control {
            let timeout =
                matches!(gate, Gate::Busy) && (lost || now.saturating_sub(c.next) >= SLOT_MS);
            if matches!(gate, Gate::Cancel) || timeout || c.generation != generation || changed {
                let _ = self.reset(now, write);
            } else if matches!(gate, Gate::Allow) && (now >= c.next || lost) {
                let rate = c.decide(now);
                decided = c.source == Source::Feedback;
                // A report stamped exactly at the boundary belongs to the
                // first slot of the next window, not the one just closed.
                if let Some(ms) = wx_ms.filter(|_| self.last_ms == now) {
                    c.observe(now, ms);
                }
                // Even an unchanged nonzero rate must renew the driver's lease.
                if rate != 0 || c.ppm != 0 {
                    if let Err(e) = write(generation, rate) {
                        // An older driver can lack this optional IOCTL. Do not
                        // interrupt playback or retry it on every accepted AU.
                        self.error = Some(e.raw_os_error().unwrap_or(-1));
                        let _ = self.reset(now, write);
                    } else {
                        c.ppm = rate;
                    }
                }
            }
        }
        Reading {
            wx_ms,
            wx_stale,
            motion_counts: None,
            ppm: self.control.as_ref().map_or(0, |c| c.ppm),
            decision: self.control.as_ref().and_then(|c| c.decision),
            decided: decided && self.control.is_some(),
            source: match &self.control {
                Some(c) => c.source,
                None if self.error.is_some() => Source::Unavailable,
                None => Source::Nominal,
            },
            error: self.error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unexpected(_: u32, _: i32) -> io::Result<()> {
        panic!("unexpected clock write")
    }
    fn sensor(at: u64, ms: u16) -> Option<(u64, Option<(u64, u16)>)> {
        Some((1, Some((at, ms))))
    }
    fn active() -> Clock {
        let mut clock = Clock::new(true);
        clock.seed(7, 1450, 1000);
        assert!(!clock.due(999));
        clock.sample(999, None, 7, Gate::Allow, unexpected);
        let r = clock.sample(1000, None, 7, Gate::Allow, |id, ppm| {
            assert_eq!((id, ppm), (7, 92));
            Ok(())
        });
        assert_eq!((r.ppm, r.source), (92, Source::Initial));
        clock
    }

    #[test]
    fn passive_reader_counts_distinct_current_estimates_without_writes() {
        let mut c = Clock::new(false);
        c.reset(500, unexpected).unwrap();
        c.seed(7, 1400, 501);
        for (now, at, level, result) in [
            (510, 500, 140, None),
            (511, 501, 153, Some(153)),
            (520, 501, 153, None),
            (550, 560, 140, None),
            (680, 579, 100, None),
            (680, 580, 0, Some(0)),
            (700, 698, 65535, None),
            (800, 780, 18, Some(18)),
        ] {
            let r = c.sample(now, sensor(at, level), 7, Gate::Allow, unexpected);
            assert_eq!(r.wx_ms, result);
            assert_eq!(r.source, Source::Nominal);
        }
    }

    #[test]
    fn late_first_observation_is_counted_once_and_never_steers() {
        let mut c = active();
        for (now, at, late, expected) in [
            (1200, 1099, true, None),
            (1210, 1099, false, None),
            (1220, 1120, false, Some(40)),
            (1400, 1120, false, None),
            (1410, 1300, true, None),
            (1420, 1430, false, None),
            (1430, 1430, false, Some(40)),
        ] {
            let r = c.sample(now, sensor(at, 40), 7, Gate::Allow, unexpected);
            assert_eq!((r.wx_stale, r.wx_ms), (late, expected));
        }
    }

    #[test]
    fn invalid_reports_never_seed_and_missing_motion_renews_a_bounded_rate() {
        for report in [0, 149, 5001, 65535] {
            let mut c = Clock::new(true);
            c.seed(7, report, 1000);
            assert!(!c.due(2000));
        }
        let mut c = active();
        let mut writes = 0;
        for now in (1010..=3_601_000).step_by(10) {
            let r = c.sample(now, None, 7, Gate::Allow, |id, ppm| {
                assert_eq!((id, ppm), (7, 92));
                assert_eq!(now % PERIOD_MS, 1000);
                writes += 1;
                Ok(())
            });
            assert_eq!(r.ppm, 92);
        }
        assert_eq!(writes, 720);
        assert_eq!(initial(500.0), 100.0);
    }

    fn window(c: &mut Clock, start: u64, ms: impl Fn(u64) -> u16) -> Reading {
        for i in 0..25 {
            let at = start + i * SLOT_MS + 100;
            c.sample(at, sensor(at, ms(i)), 7, Gate::Allow, |_, _| Ok(()));
        }
        c.sample(start + PERIOD_MS, None, 7, Gate::Allow, |_, _| Ok(()))
    }

    #[test]
    fn covered_median_restores_the_startup_bias_gradually_below_20_ms() {
        let mut c = active();
        for (i, (level, ppm)) in [
            (140, -1000),
            (26, -150),
            (20, 0),
            (19, 18),
            (18, 37),
            (17, 55),
            (16, 74),
            (15, 92),
            (12, 167),
            (1, 442),
        ]
        .into_iter()
        .enumerate()
        {
            let r = window(&mut c, 1000 + i as u64 * PERIOD_MS, |n| {
                if n < 5 {
                    500
                } else {
                    level
                }
            });
            assert_eq!((r.source, r.ppm), (Source::Feedback, ppm));
        }
    }

    #[test]
    fn startup_bias_blends_only_with_covered_feedback_and_survives_a_gap() {
        let mut c = Clock::new(true);
        c.seed(7, 1400, 1000);
        let first = c.sample(1000, None, 7, Gate::Allow, |_, _| Ok(()));
        assert_eq!(first.ppm, 88);
        // Exactly 20 occupied slots with an even median of 17.5 ms.
        let half = window(&mut c, 1000, |i| match i {
            0..=4 => 0,
            5..=14 => 17,
            _ => 18,
        });
        assert_eq!((half.source, half.ppm), (Source::Feedback, 44));
        assert_eq!(
            half.decision,
            Some(Decision {
                median_half_ms: 35,
                slots: 20,
                low_slots: 0,
                dip_slots: 0,
                guarded: false,
            })
        );
        let sparse = window(&mut c, 6000, |i| if i < 6 { 0 } else { 15 });
        assert_eq!((sparse.source, sparse.ppm), (Source::Fallback, 15));
        assert_eq!(sparse.decision, None);
        let full = window(&mut c, 11000, |_| 15);
        assert_eq!((full.source, full.ppm), (Source::Feedback, 88));
    }

    #[test]
    fn decision_counts_only_the_last_valid_value_per_slot_until_the_next_decision() {
        let mut c = active();
        for i in 0..25 {
            let at = 1000 + i * SLOT_MS;
            let level = match i {
                0 => 1,
                1 => 5,
                2 => 6,
                _ => 18,
            };
            for (offset, ms) in [(1, 3), (10, level), (20, 0), (30, 501)] {
                let t = at + offset;
                c.sample(t, sensor(t, ms), 7, Gate::Allow, unexpected);
            }
        }
        let r = c.sample(6000, None, 7, Gate::Allow, |_, _| Ok(()));
        assert_eq!(
            r.decision,
            Some(Decision {
                median_half_ms: 36,
                slots: 25,
                low_slots: 2,
                dip_slots: 25,
                guarded: true,
            })
        );
        let next = c.sample(6010, sensor(6010, 1), 7, Gate::Allow, unexpected);
        assert_eq!(next.decision, r.decision);
        assert_eq!(window(&mut c, 6000, |_| 5).decision.unwrap().low_slots, 25);
    }

    #[test]
    fn separated_dips_survive_later_healthy_samples_and_expire_on_recovery() {
        let mut c = active();
        for i in 0..25 {
            let t = 1000 + i * SLOT_MS;
            if matches!(i, 1 | 20) {
                c.sample(t, sensor(t, 5), 7, Gate::Allow, unexpected);
            }
            c.sample(t + 90, sensor(t + 90, 22), 7, Gate::Allow, unexpected);
        }
        let r = c.sample(6000, None, 7, Gate::Allow, |_, _| Ok(()));
        assert!(r.decided);
        let d = r.decision.unwrap();
        assert_eq!((d.low_slots, d.dip_slots, d.median_half_ms), (0, 2, 44));
        assert!(d.guarded);
        assert_eq!(r.ppm, GUARD_PPM);
        assert!(!c.sample(6010, None, 7, Gate::Allow, unexpected).decided);
        let clean = window(&mut c, 6000, |_| 22);
        assert_eq!(clean.ppm, -50);
        assert!(!clean.decision.unwrap().guarded);
        let isolated = window(&mut c, 11000, |i| if i == 0 { 1 } else { 18 });
        assert_eq!(isolated.ppm, 37);
    }

    #[test]
    fn dips_across_windows_cannot_count_one_burst_twice() {
        let mut c = active();
        let a = window(&mut c, 1000, |i| if i == 24 { 1 } else { 20 });
        assert_eq!(a.ppm, 0);
        let b = window(&mut c, 6000, |i| if i == 0 { 3 } else { 20 });
        assert_eq!(b.ppm, 0);
        for n in 2..12 {
            let r = window(&mut c, 1000 + n * PERIOD_MS, |i| if i == 12 { 5 } else { 20 });
            assert_eq!(r.ppm, GUARD_PPM);
            assert!(r.decision.unwrap().guarded);
        }
        assert_eq!(window(&mut c, 61000, |_| 1).ppm, 442);
    }

    #[test]
    fn boundary_dip_belongs_to_the_new_window_only() {
        let mut c = active();
        for i in 0..25 {
            let t = 1100 + i * SLOT_MS;
            c.sample(t, sensor(t, 20), 7, Gate::Allow, unexpected);
        }
        let r = c.sample(6000, sensor(6000, 2), 7, Gate::Allow, |_, _| Ok(()));
        assert_eq!(r.decision.unwrap().dip_slots, 0);
        let next = window(&mut c, 6000, |i| if i == 2 { 5 } else { 20 });
        assert_eq!(next.ppm, GUARD_PPM);
        assert_eq!(next.decision.unwrap().dip_slots, 2);
    }

    #[test]
    fn invalid_sparse_or_high_windows_never_arm_the_guard() {
        let mut c = active();
        for (i, ms) in [0, 501, u16::MAX, 6].into_iter().enumerate() {
            let r = window(&mut c, 1000 + i as u64 * PERIOD_MS, |n| if n < 3 { ms } else { 20 });
            assert_eq!(r.decision.unwrap().dip_slots, 0);
            assert_eq!(r.ppm, 0);
        }
        let high = window(&mut c, 21000, |i| if i < 4 { 5 } else { 24 });
        assert_eq!(high.ppm, -100);
        assert_eq!(window(&mut c, 26000, |i| if i == 10 { 5 } else { 20 }).ppm, 0);
        let sparse = window(&mut c, 31000, |i| if i < 6 { 0 } else { 1 });
        assert_eq!(sparse.source, Source::Fallback);
        assert_eq!(window(&mut c, 36000, |i| if i == 10 { 1 } else { 20 }).ppm, 0);
    }

    #[test]
    fn guard_is_revoked_on_lost_reports_and_sensor_epoch_change() {
        for epoch_change in [true, false] {
            let mut c = active();
            c.observe_epoch(1);
            let r = window(&mut c, 1000, |i| if i < 3 { 2 } else { 19 });
            assert_eq!(r.ppm, GUARD_PPM);
            let now = if epoch_change {
                c.observe_epoch(2);
                6010
            } else {
                6500
            };
            assert!(c.due(now));
            let r = c.sample(now, None, 7, Gate::Allow, |_, _| Ok(()));
            assert_eq!((r.source, r.ppm), (Source::Fallback, 15));
            assert_eq!(window(&mut c, now, |i| if i == 10 { 3 } else { 20 }).ppm, 0);
        }
    }

    #[test]
    fn no_repeated_zero_outlier_burst_or_stale_window_can_drain_the_receiver() {
        for invalid in [0, 501, u16::MAX] {
            let mut c = active();
            let r = window(&mut c, 1000, |i| if i < 6 { invalid } else { 145 });
            assert_eq!((r.source, r.ppm), (Source::Fallback, 92));
        }
        let mut c = active();
        for now in 1001..=1100 {
            c.sample(now, sensor(now, 140), 7, Gate::Allow, unexpected);
        }
        assert_eq!(
            c.sample(6000, sensor(1100, 140), 7, Gate::Allow, |_, _| Ok(()))
                .ppm,
            92
        );
        assert_eq!(window(&mut c, 6000, |_| 140).ppm, -1000);
        let lost = c.sample(11500, None, 7, Gate::Allow, |_, p| {
            assert!((0..=100).contains(&p));
            Ok(())
        });
        assert_eq!(lost.source, Source::Fallback);
    }

    #[test]
    fn stopping_motion_discards_partial_windows_and_replaces_negative_bias_once() {
        let mut c = active();
        c.observe_epoch(1);
        assert_eq!(window(&mut c, 1000, |_| 40).ppm, -500);
        for i in 0..21 {
            let t = 6100 + i * SLOT_MS;
            c.sample(t, sensor(t, 125), 7, Gate::Allow, unexpected);
        }
        c.observe_epoch(2);
        assert!(c.due(10110));
        let mut writes = vec![];
        for t in [10110, 10120, 15110] {
            let r = c.sample(t, Some((1, None)), 7, Gate::Allow, |_, p| {
                writes.push(p);
                Ok(())
            });
            assert_eq!(r.source, Source::Fallback);
        }
        assert_eq!(writes, [30, 30]);
    }

    #[test]
    fn a_new_sample_cannot_extend_a_stale_negative_rate_across_an_epoch() {
        let mut c = active();
        c.observe_epoch(1);
        assert_eq!(window(&mut c, 1000, |_| 140).ppm, -1000);
        c.observe_epoch(2);
        let r = c.sample(6010, sensor(6010, 130), 7, Gate::Allow, |_, p| {
            assert!((0..=100).contains(&p));
            Ok(())
        });
        assert_eq!(r.source, Source::Fallback);
    }

    #[test]
    fn primary_switch_revokes_the_fallback_without_a_timed_reading() {
        let mut c = active();
        c.sample(1100, Some((0, None)), 7, Gate::Allow, unexpected);
        c.sample(1200, Some((1, None)), 7, Gate::Allow, unexpected);
        let mut writes = vec![];
        let mut write = |id, ppm| {
            writes.push((id, ppm));
            Ok(())
        };
        let r = c.sample(6000, Some((1, None)), 7, Gate::Allow, &mut write);
        assert_eq!((r.source, r.ppm), (Source::Fallback, 92));
        let r = c.sample(6010, Some((2, None)), 7, Gate::Allow, &mut write);
        assert_eq!((r.source, r.ppm), (Source::Nominal, 0));
        c.sample(12000, Some((2, None)), 7, Gate::Allow, unexpected);
        assert_eq!(writes, [(7, 92), (7, 0)]);
    }

    #[test]
    fn contention_can_defer_once_but_mic_primary_or_generation_change_revokes() {
        for (generation, epoch, gate) in [
            (7, 1, Gate::Cancel),
            (8, 1, Gate::Allow),
            (7, 2, Gate::Allow),
        ] {
            let mut c = active();
            c.sample(5000, sensor(5000, 12), 7, Gate::Allow, unexpected);
            c.sample(6000, None, 7, Gate::Busy, unexpected);
            let mut calls = vec![];
            c.sample(6010, None, 7, Gate::Allow, |id, p| {
                calls.push((id, p));
                Ok(())
            });
            c.sample(6020, Some((epoch, None)), generation, gate, |id, p| {
                calls.push((id, p));
                Ok(())
            });
            assert_eq!(calls, [(7, 92), (7, 0)]);
            c.sample(20000, None, generation, Gate::Allow, unexpected);
        }
        let mut c = active();
        let r = c.sample(6200, None, 7, Gate::Busy, |_, p| {
            assert_eq!(p, 0);
            Ok(())
        });
        assert_eq!(r.source, Source::Nominal);
    }

    #[test]
    fn unsupported_driver_does_not_restart_or_repeat_and_cancellation_remains_due() {
        let mut c = Clock::new(true);
        c.seed(7, 1450, 1000);
        let r = c.sample(1000, None, 7, Gate::Allow, |_, _| {
            Err(io::Error::from_raw_os_error(1))
        });
        assert_eq!((r.source, r.error), (Source::Unavailable, Some(1)));
        c.reset(2000, unexpected).unwrap();
        c.seed(7, 1450, 3000);
        c.sample(3000, None, 7, Gate::Allow, unexpected);

        let mut c = active();
        assert!(c
            .reset(1250, |_, _| Err(io::Error::from_raw_os_error(5)))
            .is_err());
        let mut calls = vec![];
        c.reset(1500, |id, p| {
            calls.push((id, p));
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, [(7, 0)]);
        c.reset(2000, unexpected).unwrap();
    }

    #[test]
    fn same_generation_restart_needs_a_fresh_report_and_fresh_observations() {
        let mut c = active();
        assert_eq!(window(&mut c, 1000, |_| 140).ppm, -1000);
        c.reset(6100, |id, p| {
            assert_eq!((id, p), (7, 0));
            Ok(())
        })
        .unwrap();
        assert_eq!(
            c.sample(6110, sensor(6100, 140), 7, Gate::Allow, unexpected)
                .wx_ms,
            None
        );
        c.sample(12000, None, 7, Gate::Allow, unexpected);
        c.seed(7, 200, 12500);
        let r = c.sample(12500, None, 7, Gate::Allow, unexpected);
        assert_eq!((r.ppm, r.source), (0, Source::Initial));
        assert_eq!(window(&mut c, 12500, |_| 15).ppm, 0);
    }
}
