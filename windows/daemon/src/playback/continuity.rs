// SPDX-License-Identifier: GPL-3.0-only
//! Accepted media accounting adapted from airpods-dongle's playback_continuity.h.
use std::time::{Duration, Instant};

// Allow ordinary scheduling jitter even at the 15 ms receiver target.
const MIN_RESERVE: Duration = Duration::from_millis(30);
const SHORT_TARGET: Duration = Duration::from_millis(15);
const CONFIRM_AFTER: Duration = Duration::from_millis(250);
const CLEAN_PLAYBACK: Duration = Duration::from_secs(30);
const RETRY_INTERVAL: Duration = Duration::from_secs(60);

// In these units one 48 kHz sample is exactly 10^9 ticks. Rounding each
// 1,024-sample AAC frame to a whole duration would accumulate false debt.
fn ticks(duration: Duration, offset_delta_hns: i128) -> u128 {
    duration
        .as_nanos()
        .saturating_add_signed(offset_delta_hns * 100)
        * 48_000
}

struct Shortfall {
    since: Instant,
    floor: u128,
    played: Duration,
}

#[derive(Default)]
pub(super) struct Continuity {
    last_packet: Option<(Instant, i64, bool)>,
    debt: u128,
    exhausted_since: Option<Instant>,
    shortfall: Option<Shortfall>,
    last_reprime: Option<Instant>,
    clean: Duration,
}

impl Continuity {
    /// A new START or a finite clock adjustment invalidates the old cadence.
    pub(super) fn reset(&mut self) {
        self.last_packet = None;
        self.debt = 0;
        self.exhausted_since = None;
        self.shortfall = None;
        self.observe_clean_playback(None);
    }

    pub(super) fn debt_us(&self) -> u64 {
        (self.debt / 48_000_000) as u64
    }

    // At fixed 30 ms, a queued AU can repay a crossing smaller than one
    // frame. Don't spend the live refill while the sender is catching up.
    // At 40 ms the counter saturates, so the real deficit may be much larger.
    pub(super) fn take_refill(&mut self, now: Instant, catch_up: bool) -> bool {
        let Some(first) = self.exhausted_since else {
            return false;
        };
        if catch_up
            && self.debt < ticks(Duration::from_millis(40), 0)
            && now.saturating_duration_since(first) < Duration::from_millis(30)
        {
            return false;
        }
        self.exhausted_since = None;
        true
    }

    /// Count all samples in an ELD packet and only the final fragment of an AAC frame.
    pub(super) fn accepted(
        &mut self,
        now: Instant,
        samples: usize,
        reserve: Duration,
        offset_hns: i64,
    ) -> bool {
        if samples == 0 {
            self.shortfall = None;
            return false;
        }
        let short = samples == 480 && reserve == SHORT_TARGET;
        let Some((last, previous_offset, was_short)) =
            self.last_packet.replace((now, offset_hns, short))
        else {
            return false;
        };
        let elapsed = now.saturating_duration_since(last);
        // The driver retains virtual minus real time across rate changes. Its
        // delta removes deliberate pacing drift while preserving send stalls.
        // Retry eligibility still measures actual time spent playing.
        let delta = i128::from(offset_hns) - i128::from(previous_offset);
        let limit = ticks(reserve.max(MIN_RESERVE), 0);
        let media = samples as u128 * 1_000_000_000;
        let previous_debt = self.debt;
        // Catch-up packets repay lost time. Early packets cannot bank credit
        // for a later stall. Saturate at one frame past the refill threshold.
        self.debt = (self.debt + ticks(elapsed, delta))
            .saturating_sub(media)
            .min(limit + media);
        let mut exhausted = self.debt > limit;
        if exhausted || !short || !was_short {
            self.shortfall = None;
        } else if let Some(loss) = &mut self.shortfall {
            // A blocked send alone cannot confirm sustained loss. Require both
            // elapsed time and a quarter second of subsequent accepted media.
            loss.played += Duration::from_millis(10);
            if self.debt <= loss.floor {
                self.shortfall = None;
            } else if loss.played >= CONFIRM_AFTER
                && now.saturating_duration_since(loss.since) >= CONFIRM_AFTER
            {
                exhausted = true;
                self.shortfall = None;
            }
        } else if elapsed >= Duration::from_millis(20) {
            // Only count debt added by this gap. Earlier clock drift cannot
            // turn an isolated late packet followed by catch-up into a refill.
            let floor = previous_debt + ticks(SHORT_TARGET, 0);
            if self.debt > floor {
                self.shortfall = Some(Shortfall {
                    since: now,
                    floor,
                    played: Duration::ZERO,
                });
            }
        }
        if exhausted {
            self.exhausted_since.get_or_insert(now);
        } else {
            self.exhausted_since = None;
        }
        self.observe_clean_playback(
            (!exhausted && self.debt <= ticks(MIN_RESERVE, 0)).then_some(elapsed),
        );
        exhausted
    }

    fn observe_clean_playback(&mut self, elapsed: Option<Duration>) {
        // Once earned, keep the retry available through the stall that needs it.
        if self.last_reprime.is_some() && self.clean < CLEAN_PLAYBACK {
            self.clean = elapsed.map_or(Duration::ZERO, |gap| {
                self.clean.saturating_add(gap).min(CLEAN_PLAYBACK)
            });
        }
    }

    pub(super) fn can_reprime(&self, now: Instant) -> bool {
        self.last_reprime.is_none_or(|last| {
            self.clean >= CLEAN_PLAYBACK && now.saturating_duration_since(last) >= RETRY_INTERVAL
        })
    }

    pub(super) fn reprimed(&mut self, now: Instant) {
        self.last_reprime = Some(now);
        self.clean = Duration::ZERO;
        self.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_repaid_burst_does_not_spend_a_fixed_30_refill() {
        let mut cadence = Continuity::default();
        let start = Instant::now();
        for (elapsed, expected_us) in [
            (0, 0), (41, 31_000), (42, 22_000), (43, 13_000), (44, 4_000), (50, 0), (60, 0),
        ] {
            let now = start + ms(elapsed);
            let exhausted = cadence.accepted(now, 480, ms(30), 0);
            assert_eq!(cadence.debt_us(), expected_us);
            assert_eq!(exhausted, elapsed == 41);
            assert!(!cadence.take_refill(now, true));
        }
        assert!(!cadence.take_refill(start + ms(90), false));
    }

    #[test]
    fn persistent_or_saturated_debt_cannot_defer_recovery_indefinitely() {
        let mut cadence = Continuity::default();
        let start = Instant::now();
        assert!(!cadence.accepted(start, 480, ms(30), 0));
        for elapsed in [41, 51, 61, 71] {
            let now = start + ms(elapsed);
            assert!(cadence.accepted(now, 480, ms(30), 0));
            assert_eq!(cadence.take_refill(now, true), elapsed == 71);
        }
        assert!(!cadence.take_refill(start + ms(72), false));
        for (samples, target, gap, queued) in [
            (480, 30, 50, true), (480, 30, 150, true), (480, 30, 41, false),
            (480, 15, 41, false), (480, 60, 71, false), (960, 30, 51, false),
        ] {
            cadence.reset();
            assert!(!cadence.take_refill(start, false));
            assert_eq!(cadence.debt_us(), 0);
            assert!(!cadence.accepted(start, samples, ms(target), 0));
            assert!(cadence.accepted(start + ms(gap), samples, ms(target), 0));
            assert!(cadence.take_refill(start + ms(gap), queued));
        }
    }

    #[test]
    fn no_followup_or_a_new_start_ends_the_catch_up_window() {
        let start = Instant::now();
        for reset in [true, false] {
            let mut cadence = Continuity::default();
            cadence.accepted(start, 480, ms(30), 0);
            assert!(cadence.accepted(start + ms(41), 480, ms(30), 0));
            assert!(!cadence.take_refill(start + ms(70), true));
            if reset {
                cadence.reset();
            }
            assert_eq!(cadence.take_refill(start + ms(71), true), !reset);
        }
    }

    #[test]
    fn one_gap_must_leave_more_than_the_full_short_target_for_250_ms() {
        for gap in [20, 25, 26, 30, 40, 41] {
            let mut cadence = Continuity::default();
            let start = Instant::now();
            assert!(!cadence.accepted(start, 480, ms(15), 0));
            let late = start + ms(gap);
            assert_eq!(cadence.accepted(late, 480, ms(15), 0), gap > 40);
            if gap <= 40 {
                for n in 1..=60 {
                    assert_eq!(
                        cadence.accepted(late + ms(n * 10), 480, ms(15), 0),
                        gap > 25 && n == 25,
                        "gap={gap} packet={n}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_blocked_send_cannot_replace_the_confirmation_packets() {
        let mut cadence = Continuity::default();
        let start = Instant::now();
        assert!(!cadence.accepted(start, 480, ms(15), 0));
        let late = start + ms(26);
        assert!(!cadence.accepted(late, 480, ms(15), 0));
        for n in 1..=23 {
            assert!(!cadence.accepted(late + ms(n * 10), 480, ms(15), 0));
        }
        assert!(!cadence.accepted(late + ms(250), 480, ms(15), 0));
        assert!(cadence.accepted(late + ms(260), 480, ms(15), 0));
    }

    #[test]
    fn little_errors_and_a_repaid_spike_do_not_confirm_a_shortfall() {
        let mut cadence = Continuity::default();
        let mut now = Instant::now();
        assert!(!cadence.accepted(now, 480, ms(15), 0));
        for _ in 0..200 {
            now += Duration::from_micros(10_050);
            assert!(!cadence.accepted(now, 480, ms(15), 0));
        }
        // A 30 ms gap adds 20 ms. One immediate catch-up AU leaves 10 ms
        // from the gap plus 10 ms from the earlier small errors.
        now += ms(30);
        assert!(!cadence.accepted(now, 480, ms(15), 0));
        assert!(!cadence.accepted(now, 480, ms(15), 0));
        for _ in 0..100 {
            now += Duration::from_micros(10_050);
            assert!(!cadence.accepted(now, 480, ms(15), 0));
        }
        assert_eq!(cadence.debt, ticks(ms(25), 0));
    }

    #[test]
    fn the_gap_and_its_repayment_use_the_driver_clock() {
        for offset in [-250, 250] {
            let mut cadence = Continuity::default();
            let start = Instant::now();
            assert!(!cadence.accepted(start, 480, ms(15), 0));
            let late = start + ms(25);
            assert!(!cadence.accepted(late, 480, ms(15), offset));
            for n in 1..=25 {
                assert_eq!(
                    cadence.accepted(late + ms(n * 10), 480, ms(15), offset),
                    offset > 0 && n == 25
                );
            }
        }
    }

    #[test]
    fn changes_in_target_packet_size_or_run_cancel_shortfall_confirmation() {
        for (samples, target) in [(480, 30), (960, 15), (0, 15), (480, 15)] {
            let mut cadence = Continuity::default();
            let start = Instant::now();
            assert!(!cadence.accepted(start, 480, ms(15), 0));
            assert!(!cadence.accepted(start + ms(30), 480, ms(15), 0));
            if samples == 480 && target == 15 {
                cadence.reset();
            }
            assert!(!cadence.accepted(start + ms(40), samples, ms(target), 0));
            for n in 1..=40 {
                assert!(!cadence.accepted(start + ms(40 + n * 10), 480, ms(15), 0));
            }
        }
    }

    #[test]
    fn successive_short_stalls_exhaust_the_receiver_even_without_one_long_gap() {
        for (target, crossing) in [(60, 4), (150, 8)] {
            let mut cadence = Continuity::default();
            let start = Instant::now();
            assert!(!cadence.accepted(start, 960, ms(target), 0));
            for n in 1..=crossing {
                assert_eq!(
                    cadence.accepted(start + ms(n * 40), 960, ms(target), 0),
                    n == crossing
                );
            }
        }
    }

    #[test]
    fn catch_up_repays_debt_but_steady_cadence_keeps_it() {
        for units in 1..=3 {
            let mut cadence = Continuity::default();
            let mut now = Instant::now();
            let samples = 480 * units;
            let packet = ms(units as u64 * 10);
            assert!(!cadence.accepted(now, samples, ms(15), 0));
            for _ in 0..100 {
                now += packet * 2;
                assert!(!cadence.accepted(now, samples, ms(15), 0));
                assert!(!cadence.accepted(now, samples, ms(15), 0));
            }
            assert_eq!(cadence.debt, 0);
            assert!(!cadence.accepted(now, samples, ms(15), 0));
            now += packet + ms(30);
            assert!(!cadence.accepted(now, samples, ms(15), 0));
            now += packet;
            assert!(!cadence.accepted(now, samples, ms(15), 0));
            assert!(cadence.accepted(now + packet + ms(1), samples, ms(15), 0));
        }
    }

    #[test]
    fn long_eld_run_with_isolated_late_packets_does_not_trigger_a_fixed_refill() {
        let mut cadence = Continuity::default();
        let start = Instant::now();
        // Synthetic jitter at the measured upper bound, not a radio trace.
        // A producer that catches up delivers all four 10 ms packets on time
        // on average. A genuine deficit after this must still be detected.
        for n in 0..180_000 {
            let jitter_us = match n % 2400 {
                1 => 24_015,
                2 => 15_000,
                3 => 6_000,
                _ => 0,
            };
            let at = start + Duration::from_micros(10_000 * n + jitter_us);
            assert!(!cadence.accepted(at, 480, ms(15), 0));
        }
        assert!(cadence.accepted(start + ms(1_800_035), 480, ms(15), 0));
    }

    #[test]
    fn fractional_rates_preserve_real_debt_without_triggering_a_refill() {
        let mut cadence = Continuity::default();
        let mut now = Instant::now();
        let mut offset = 0;
        assert!(!cadence.accepted(now, 480, ms(15), offset));
        now += ms(15);
        assert!(!cadence.accepted(now, 480, ms(15), offset));
        // Simulate one minute each at -1000 ppm, nominal and +1000 ppm.
        // The driver retains the accrued offset at each change of rate.
        for rate in [999_000, 1_000_000, 1_001_000] {
            let start = now;
            let origin = offset;
            for n in 1..=6_000_u64 {
                let virtual_hns = n * 100_000;
                let real_hns = (virtual_hns * 1_000_000).div_ceil(rate);
                now = start + Duration::from_nanos(real_hns * 100);
                offset = origin + virtual_hns as i64 - real_hns as i64;
                assert!(!cadence.accepted(now, 480, ms(15), offset));
            }
            assert_eq!(cadence.debt, ticks(ms(5), 0));
        }
        assert!(cadence.accepted(now + ms(36), 480, ms(15), offset));
    }

    #[test]
    fn only_complete_packets_in_the_same_run_set_the_offset_baseline() {
        let mut cadence = Continuity::default();
        let start = Instant::now();
        assert!(!cadence.accepted(start, 480, ms(15), -500_000));
        assert!(!cadence.accepted(start + ms(5), 0, ms(15), -500_050));
        let next = start + Duration::from_micros(15_015);
        assert!(!cadence.accepted(next, 480, ms(15), -500_150));
        assert_eq!(cadence.debt, ticks(ms(5), 0));
        cadence.reset();
        assert!(!cadence.accepted(start + ms(500), 480, ms(15), 100_000));
        assert!(cadence.accepted(start + ms(541), 480, ms(15), 99_590));
    }

    #[test]
    fn fragmented_aac_credits_exactly_three_frames_per_64_ms() {
        let mut cadence = Continuity::default();
        let mut now = Instant::now();
        assert!(!cadence.accepted(now, 0, ms(30), 0));
        now += ms(100);
        assert!(!cadence.accepted(now, 1024, ms(30), 0));
        for _ in 0..1_000 {
            for gap in [22, 21, 21] {
                assert!(!cadence.accepted(now + ms(20), 0, ms(30), 0));
                now += ms(gap);
                assert!(!cadence.accepted(now, 1024, ms(30), 0));
            }
            assert_eq!(cadence.debt, 0);
        }
        assert!(!cadence.accepted(now + ms(45), 0, ms(30), 0));
        assert!(cadence.accepted(now + ms(52), 1024, ms(30), 0));
    }

    #[test]
    fn a_new_start_excludes_old_debt_and_idle_time() {
        let mut cadence = Continuity::default();
        let start = Instant::now();
        assert!(!cadence.accepted(start, 480, ms(30), 0));
        assert!(!cadence.accepted(start + ms(40), 480, ms(30), 0));
        cadence.reset();
        let resumed = start + Duration::from_secs(600);
        assert!(!cadence.accepted(resumed, 480, ms(30), 0));
        assert!(!cadence.accepted(resumed + ms(40), 480, ms(30), 0));
        assert!(cadence.accepted(resumed + ms(51), 480, ms(30), 0));
    }

    fn steady(cadence: &mut Continuity, start: Instant, packets: u64) -> Instant {
        for n in 0..=packets {
            assert!(!cadence.accepted(start + ms(10 * n), 480, ms(60), 0));
        }
        start + ms(10 * packets)
    }

    #[test]
    fn retry_needs_both_clean_media_and_a_cooldown() {
        let mut cadence = Continuity::default();
        let start = Instant::now();
        assert!(cadence.can_reprime(start));
        cadence.reprimed(start);
        let clean = steady(&mut cadence, start, 3_000);
        assert!(!cadence.can_reprime(clean));
        assert!(!cadence.can_reprime(start + ms(59_999)));
        let stall = start + ms(60_000);
        assert!(cadence.accepted(stall, 480, ms(60), 0));
        assert!(cadence.can_reprime(stall));
        cadence.reprimed(stall);
        assert!(!cadence.can_reprime(stall + ms(120_000)));
    }

    #[test]
    fn pauses_and_unrepaid_stalls_break_partial_rearm_progress() {
        let mut cadence = Continuity::default();
        let start = Instant::now();
        cadence.reprimed(start);
        steady(&mut cadence, start, 2_999);
        cadence.reset();
        let resumed = start + ms(90_000);
        let last = steady(&mut cadence, resumed, 2_999);
        assert!(!cadence.can_reprime(last));
        assert!(!cadence.accepted(last + ms(50), 480, ms(60), 0));
        let clean = steady(&mut cadence, last + ms(50), 2_999);
        assert!(!cadence.can_reprime(clean));
        assert!(!cadence.accepted(clean + ms(10), 480, ms(60), 0));
        assert!(cadence.can_reprime(clean + ms(10)));
    }
}
