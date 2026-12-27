use super::{fractional, pcm::SampleFormat, Mode, PlaybackStall};
use std::io;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

// AAC needs a second input frame before it can return the first access unit.
pub(super) const ENCODER_INPUT_CAPACITY: usize = 2;

pub(super) fn encoder_wait(until_due: Duration, outstanding: usize) -> Duration {
    if until_due.is_zero() && outstanding >= ENCODER_INPUT_CAPACITY {
        // The reader unparks us when it publishes an AU. Recheck a stalled worker
        // even if neither the encoder nor the PCM producer signals again.
        Duration::from_millis(1)
    } else {
        until_due
    }
}

const WINDOW_LENGTH: Duration = Duration::from_secs(10);

#[derive(Default)]
struct ReceiverStats {
    latest: fractional::Reading,
    // A ten-second report can straddle three five-second decision times.
    decisions: [Option<(fractional::Decision, i32)>; 3],
    motion: [u64; 5],
    busy: u64,
    stale: u64,
    first_clock: Option<(u64, i64)>,
    last_clock: Option<(u64, i64)>,
    interrupted: bool,
    count: u64,
    zeros: u64,
    outliers: u64,
    total_ms: u64,
    min_ms: u16,
    max_ms: u16,
}

impl ReceiverStats {
    fn observe(&mut self, reading: fractional::Reading, clock: Option<(u64, i64)>) {
        self.latest = reading;
        if reading.decided {
            if let Some(slot) = self.decisions.iter_mut().find(|entry| entry.is_none()) {
                *slot = reading.decision.map(|d| (d, reading.ppm));
            }
        }
        self.stale += u64::from(reading.wx_stale);
        self.interrupted |= clock.is_none();
        self.first_clock = self.first_clock.or(clock);
        self.last_clock = clock;
        match reading.wx_ms {
            None => (),
            Some(0) => self.zeros += 1,
            Some(ms @ 1..=500) => {
                self.min_ms = if self.count == 0 { ms } else { self.min_ms.min(ms) };
                self.max_ms = self.max_ms.max(ms);
                self.total_ms += u64::from(ms);
                self.count += 1;
            }
            Some(_) => self.outliers += 1,
        }
    }

    fn summary(&self) -> String {
        let estimate = if self.count == 0 {
            "wx_ms=unavailable".into()
        } else {
            format!("wx_ms_min={} wx_ms_mean={:.2} wx_ms_max={}",
                self.min_ms, self.total_ms as f64 / self.count as f64, self.max_ms)
        };
        // Use the driver's actual time map. The last requested ppm can differ
        // from the average after a renewal, lease expiry or a rejected write.
        let measured = match (self.first_clock, self.last_clock) {
            (Some((t0, a)), Some((t1, b))) if !self.interrupted && t1 > t0 => {
                let delta = i128::from(b) - i128::from(a);
                format!("{:.2}", delta as f64 * 1_000_000.0 / (t1 - t0) as f64)
            }
            _ => "unavailable".into(),
        };
        let [short, unavailable, other, rejected, long] = self.motion;
        let mut summary = format!("wx_samples={} wx_zero={} wx_outliers={} {estimate} clock_source={:?} clock_ppm={} clock_error={} clock_ppm_mean={measured} wx_short={short} wx_unavailable={unavailable} motion_other={other} motion_rejected={rejected} motion_busy={} wx_long={long} wx_stale={}",
            self.count, self.zeros, self.outliers, self.latest.source, self.latest.ppm,
            self.latest.error.unwrap_or(0), self.busy, self.stale);
        use std::fmt::Write;
        for (index, (d, ppm)) in self.decisions.iter().flatten().enumerate() {
            let n = index + 1;
            write!(summary, " wx{n}_median_ms={:.1} wx{n}_slots={} wx{n}_dips={} wx{n}_guard={} wx{n}_ppm={ppm}",
                f64::from(d.median_half_ms) * 0.5, d.slots, d.dip_slots, u8::from(d.guarded)).unwrap();
        }
        if let (fractional::Source::Feedback, Some(d)) = (self.latest.source, self.latest.decision) {
            write!(summary, " wx_decision_median_ms={:.1} wx_decision_slots={} wx_decision_slots_le_5ms={}",
                f64::from(d.median_half_ms) * 0.5, d.slots, d.low_slots).unwrap();
        }
        summary
    }
}

#[derive(Default)]
struct SenderDebt {
    samples: u64,
    max_us: u64,
    last_us: u64,
    peak_au: u64,
    peak_call_us: u64,
}

#[derive(Default)]
struct Counters {
    receiver: ReceiverStats,
    sender_debt: SenderDebt,
    render_delta: Option<[u64; 5]>,
    frames: u64,
    samples: u64,
    queue_total: u128,
    queue_min: u32,
    queue_max: u32,
    late_total_us: u128,
    late_max_us: u64,
    encoder_waits: u64,
    sends: u64,
    failed: u64,
    send_total_us: u128,
    send_max_us: u64,
    gap_max_us: u64,
    gaps_ge_15ms: u64,
    gaps_ge_40ms: u64,
    gaps_ge_60ms: u64,
    completed_aus: u64,
    intervals: u64,
    interval_total_ns: u128,
    interval_max_us: u64,
}

impl Counters {
    fn frame(&mut self, samples: usize, queued_frames: u32, late_us: u64) {
        self.queue_min = if self.frames == 0 {
            queued_frames
        } else {
            self.queue_min.min(queued_frames)
        };
        self.frames = self.frames.saturating_add(1);
        self.samples = self.samples.saturating_add(samples as u64);
        self.queue_total = self.queue_total.saturating_add(u128::from(queued_frames));
        self.queue_max = self.queue_max.max(queued_frames);
        self.late_total_us = self.late_total_us.saturating_add(u128::from(late_us));
        self.late_max_us = self.late_max_us.max(late_us);
    }

    fn record_call(&mut self, elapsed_us: u64, accepted: bool, gap_us: Option<u64>) {
        self.sends = self.sends.saturating_add(1);
        self.failed = self.failed.saturating_add(u64::from(!accepted));
        self.send_total_us = self.send_total_us.saturating_add(u128::from(elapsed_us));
        self.send_max_us = self.send_max_us.max(elapsed_us);
        if let Some(gap) = gap_us {
            self.gap_max_us = self.gap_max_us.max(gap);
            self.gaps_ge_15ms = self.gaps_ge_15ms.saturating_add(u64::from(gap >= 15_000));
            self.gaps_ge_40ms = self.gaps_ge_40ms.saturating_add(u64::from(gap >= 40_000));
            self.gaps_ge_60ms = self.gaps_ge_60ms.saturating_add(u64::from(gap >= 60_000));
        }
    }

    fn summary(&self) -> Option<String> {
        if self.frames == 0 {
            return None;
        }
        let queue_mean = self.queue_total as f64 / self.frames as f64;
        // Gaps describe successful local submissions. AAC or batched ELD may
        // exceed 15 ms at the nominal rate.
        Some(format!(
            "frames={} samples={} queue_frames_mean={:.1} queue_frames_max={} queue_ms_mean={:.3} queue_ms_max={:.3} late_us_mean={} late_us_max={} sends={} send_us_mean={} send_us_max={} accepted_gap_us_max={} gaps_ge_15ms={} gaps_ge_40ms={} gaps_ge_60ms={} encoder_waits={}",
            self.frames,
            self.samples,
            queue_mean,
            self.queue_max,
            queue_mean / 48.0,
            f64::from(self.queue_max) / 48.0,
            self.late_total_us / u128::from(self.frames),
            self.late_max_us,
            self.sends,
            self.send_total_us / u128::from(self.sends.max(1)),
            self.send_max_us,
            self.gap_max_us,
            self.gaps_ge_15ms,
            self.gaps_ge_40ms,
            self.gaps_ge_60ms,
            self.encoder_waits,
        ))
    }
}

#[derive(Default)]
struct PcmCounts {
    format: Option<SampleFormat>,
    full_scale: u64,
    out_of_range: u64,
    nonfinite: u64,
    zero_frames: u64,
}

struct Report {
    mode: Mode,
    group_aus: u64,
    span: Duration,
    skipped: u64,
    window: Counters,
    pcm: PcmCounts,
}

impl Report {
    fn summary(&self) -> String {
        let w = &self.window;
        let mut eld_stats = if self.mode == Mode::Eld {
            format!(" {}", w.receiver.summary())
        } else {
            String::new()
        };
        if self.mode == Mode::Eld && self.group_aus == 1 {
            use std::fmt::Write;
            let d = &w.sender_debt;
            write!(eld_stats, " sender_debt_samples={}", d.samples).unwrap();
            if d.samples != 0 {
                write!(eld_stats, " sender_debt_us_max={} sender_debt_us_last={} sender_debt_peak_au={} sender_debt_peak_call_us={}",
                    d.max_us, d.last_us, d.peak_au, d.peak_call_us).unwrap();
            }
        }
        let render = match w.render_delta {
            Some([packets, missing, zero, signal, gated]) => format!(
                "render_packets={packets} render_missing={missing} render_zero={zero} render_nonzero={signal} render_gated={gated}"
            ),
            None => "render_counts=unavailable".into(),
        };
        let group_us = self.mode.frame_samples() as u128 * u128::from(self.group_aus) * 1000 / 48;
        let au_mean = w.interval_total_ns
            / u128::from(w.intervals.max(1))
            / u128::from(self.group_aus.max(1))
            / 1000;
        let format = match self.pcm.format {
            Some(SampleFormat::S16) => "S16",
            Some(SampleFormat::Float32) => "Float32",
            None => "unknown",
        };
        format!(
            "playback window {}: span_ms={} skipped={} frames={} queue_frames_min={} queue_frames_max={} late_us_max={} encoder_waits={} accepted={} failed={} send_us_max={} accepted_gap_us_max={} gaps_ge_15ms={} gaps_ge_40ms={} gaps_ge_60ms={} completed_aus={} group_aus={} nominal_group_us={} group_gap_us_max={} au_period_us_mean={} pcm_format={format} pcm_full_scale_samples={} pcm_out_of_range_samples={} pcm_nonfinite_samples={} pcm_zero_frames={} {render}{eld_stats}",
            self.mode.name(), self.span.as_millis(), self.skipped, w.frames, w.queue_min,
            w.queue_max, w.late_max_us, w.encoder_waits, w.sends.saturating_sub(w.failed), w.failed, w.send_max_us,
            w.gap_max_us, w.gaps_ge_15ms, w.gaps_ge_40ms, w.gaps_ge_60ms, w.completed_aus, self.group_aus,
            group_us, w.interval_max_us, au_mean,
            self.pcm.full_scale, self.pcm.out_of_range, self.pcm.nonfinite, self.pcm.zero_frames,
        )
    }
}

// Keep one bounded queue even if a blocked log file outlives a playback session.
fn reporter() -> Option<SyncSender<Report>> {
    static REPORTS: OnceLock<Option<SyncSender<Report>>> = OnceLock::new();
    REPORTS
        .get_or_init(|| {
            let (sender, reports) = sync_channel::<Report>(2);
            std::thread::Builder::new()
                .name("playback timing".into())
                .spawn(move || {
                    for report in reports {
                        crate::log(&report.summary());
                    }
                })
                .ok()?;
            Some(sender)
        })
        .clone()
}

pub(super) struct Timing {
    mode: Mode,
    group_aus: usize,
    reports: Option<SyncSender<Report>>,
    skipped: u64,
    started: Option<Instant>,
    last_complete: Option<Instant>,
    last_accepted: Option<Instant>,
    pending_debt_us: Option<u64>,
    render_baseline: Option<(u32, [u64; 5])>,
    motion_baseline: Option<[u64; 5]>,
    waiting_for_encoder: bool,
    window: Counters,
    pcm: PcmCounts,
    totals: Counters,
}

impl Timing {
    pub(super) fn new(mode: Mode, eld_aus: usize) -> Self {
        Self::with_reporter(mode, eld_aus, reporter())
    }

    fn with_reporter(mode: Mode, eld_aus: usize, reports: Option<SyncSender<Report>>) -> Self {
        Self {
            mode,
            group_aus: if mode == Mode::Eld { eld_aus } else { 1 },
            reports,
            skipped: 0,
            started: None,
            last_complete: None,
            last_accepted: None,
            pending_debt_us: None,
            render_baseline: None,
            motion_baseline: None,
            waiting_for_encoder: false,
            window: Counters::default(),
            pcm: PcmCounts::default(),
            totals: Counters::default(),
        }
    }

    pub(super) fn start(&mut self) {
        // Idle time between AVDTP starts is outside the packet cadence.
        self.started = None;
        self.last_complete = None;
        self.last_accepted = None;
        self.pending_debt_us = None;
        self.render_baseline = None;
        self.motion_baseline = None;
        self.waiting_for_encoder = false;
        self.window = Counters::default();
        self.pcm = PcmCounts::default();
    }

    // Only the final RTP fragment completes an AAC unit. ELD sends a complete
    // group without the marker. Both packetizers use a fixed 12-byte header.
    pub(super) fn packet_samples(&self, packet: &[u8]) -> usize {
        if packet.len() <= 12 || packet[0] != 0x80 {
            return 0;
        }
        match (self.mode, packet[1]) {
            (Mode::Aac, 0xe0) => self.mode.frame_samples(),
            (Mode::Eld, 0x60) if matches!(self.group_aus, 1..=3) => {
                let mut payload = &packet[12..];
                for _ in 0..self.group_aus {
                    if payload.len() < 4 || payload[0] & 0xf0 != 0xb0 || payload[2] & 0xf0 != 0x10 {
                        return 0;
                    }
                    let size = usize::from(u16::from_be_bytes([payload[2] & 0xf, payload[3]]));
                    if size == 0 || size + 4 > payload.len() {
                        return 0;
                    }
                    payload = &payload[4 + size..];
                }
                if payload.is_empty() {
                    self.group_aus * self.mode.frame_samples()
                } else {
                    0
                }
            }
            _ => 0,
        }
    }

    pub(super) fn admit(
        &mut self,
        lateness: Option<Duration>,
        outstanding: usize,
    ) -> io::Result<Option<Duration>> {
        let Some(late) = lateness else {
            return Ok(None);
        };
        if late > Duration::from_millis(100) {
            return Err(io::Error::other(PlaybackStall::DeadlineMiss));
        }
        // A delayed media send can leave several absolute deadlines due at
        // once. Leave the PCM and frame clock untouched until the nonblocking
        // writer is guaranteed a slot, and drain completed units meanwhile.
        if outstanding >= ENCODER_INPUT_CAPACITY {
            if !self.waiting_for_encoder {
                for stats in [&mut self.totals, &mut self.window] {
                    stats.encoder_waits = stats.encoder_waits.saturating_add(1);
                }
                self.waiting_for_encoder = true;
            }
            return Ok(None);
        }
        self.waiting_for_encoder = false;
        Ok(Some(late))
    }

    // Measure the encoder input, including priming silence. A full-scale
    // sample alone cannot establish that the source clipped.
    pub(super) fn observe_pcm(&mut self, format: SampleFormat, data: &[u8]) -> bool {
        if data.is_empty() || data.len() % format.frame_bytes() != 0 {
            return false;
        }
        let mut nonzero = false;
        let mut full_scale = 0;
        let mut out_of_range = 0;
        let mut nonfinite = 0;
        match format {
            SampleFormat::S16 => {
                for bytes in data.chunks_exact(2) {
                    let value = i16::from_le_bytes(bytes.try_into().unwrap());
                    nonzero |= value != 0;
                    full_scale += u64::from(matches!(value, i16::MIN | i16::MAX));
                }
            }
            SampleFormat::Float32 => {
                for bytes in data.chunks_exact(4) {
                    // Ignore the sign of zero while retaining subnormals even
                    // when the thread flushes tiny floating-point values to zero.
                    let magnitude = u32::from_le_bytes(bytes.try_into().unwrap()) & 0x7fff_ffff;
                    nonzero |= magnitude != 0;
                    if magnitude >= 1.0_f32.to_bits() {
                        if magnitude == 1.0_f32.to_bits() {
                            full_scale += 1;
                        } else if magnitude < f32::INFINITY.to_bits() {
                            out_of_range += 1;
                        } else {
                            nonfinite += 1;
                        }
                    }
                }
            }
        }
        let pcm = &mut self.pcm;
        pcm.format = Some(format);
        pcm.full_scale = pcm.full_scale.saturating_add(full_scale);
        pcm.out_of_range = pcm.out_of_range.saturating_add(out_of_range);
        pcm.nonfinite = pcm.nonfinite.saturating_add(nonfinite);
        pcm.zero_frames = pcm.zero_frames.saturating_add(u64::from(!nonzero));
        nonzero
    }

    pub(super) fn frame(&mut self, samples: usize, queued_frames: u32, lateness: Duration) {
        let late_us = micros(lateness);
        self.totals.frame(samples, queued_frames, late_us);
        self.window.frame(samples, queued_frames, late_us);
    }

    pub(super) fn sample_receiver(&mut self, reading: fractional::Reading, clock: Option<(u64, i64)>) {
        // Count complete reports upstream of playback polling. An unavailable
        // trailer, a pose without one and a missed tracker lock look alike here.
        let receiver = &mut self.window.receiver;
        if let Some(counts) = reading.motion_counts {
            if let Some(previous) = self.motion_baseline.replace(counts) {
                for (total, (new, old)) in receiver.motion.iter_mut().zip(counts.into_iter().zip(previous)) {
                    *total += new.saturating_sub(old);
                }
            }
        } else {
            receiver.busy += 1;
        }
        receiver.observe(reading, clock);
    }

    // Only read the existing, non-destructive counters at window boundaries.
    // A generation change, failed read or counter reset breaks the comparison.
    pub(super) fn sample_render(
        &mut self, now: Instant, generation: u32, read: impl FnOnce() -> Option<[u64; 5]>,
    ) {
        if self.reports.is_none()
            || self.started.is_some_and(|start| now.saturating_duration_since(start) < WINDOW_LENGTH)
        {
            return;
        }
        let previous = self.render_baseline.take();
        let Some(counts) = read() else { return };
        self.render_baseline = Some((generation, counts));
        if let Some((old_generation, old)) = previous {
            if old_generation == generation && counts.iter().zip(old).all(|(&n, p)| n >= p && n != u64::MAX) {
                self.window.render_delta = Some(std::array::from_fn(|i| counts[i] - old[i]));
            }
        }
    }

    // Stage the continuity monitor's capped, clock-adjusted sender estimate for
    // this send. It excludes finite shifts and cannot establish radio delivery.
    pub(super) fn sample_debt(&mut self, debt_us: u64) {
        if self.mode == Mode::Eld && self.group_aus == 1 {
            self.pending_debt_us = Some(debt_us);
        }
    }

    pub(super) fn send(
        &mut self,
        started: Instant,
        finished: Instant,
        accepted: bool,
        packet_samples: usize,
    ) {
        let elapsed_us = micros(finished.saturating_duration_since(started));
        let gap_us = if accepted {
            self.last_accepted
                .replace(finished)
                .map(|previous| micros(finished.saturating_duration_since(previous)))
        } else {
            None
        };
        self.totals.record_call(elapsed_us, accepted, gap_us);
        let debt = self.pending_debt_us.take();
        let Some(reports) = &self.reports else { return };
        let w = &mut self.window;
        w.record_call(elapsed_us, accepted, gap_us);
        if accepted && packet_samples != 0 {
            w.completed_aus = w.completed_aus.saturating_add(self.group_aus as u64);
            if let Some(us) = debt {
                let d = &mut w.sender_debt;
                // Keep the first peak's one-based AU and time inside that media
                // call. The rest of the delay can precede the call.
                if d.samples == 0 || us > d.max_us {
                    d.max_us = us;
                    d.peak_au = w.completed_aus;
                    d.peak_call_us = elapsed_us;
                }
                d.last_us = us;
                d.samples = d.samples.saturating_add(1);
            }
            if let Some(previous) = self.last_complete.replace(finished) {
                let interval = finished.saturating_duration_since(previous);
                w.intervals = w.intervals.saturating_add(1);
                w.interval_total_ns = w.interval_total_ns.saturating_add(interval.as_nanos());
                w.interval_max_us = w.interval_max_us.max(micros(interval));
            }
        }
        let span = finished.saturating_duration_since(*self.started.get_or_insert(started));
        if accepted && span < WINDOW_LENGTH {
            return;
        }
        // Preserve the last successful timestamps across windows. A failed
        // send ends the stream, so publish its partial window immediately.
        let report = Report {
            mode: self.mode,
            group_aus: self.group_aus as u64,
            span,
            skipped: self.skipped,
            window: std::mem::take(w),
            pcm: std::mem::take(&mut self.pcm),
        };
        self.started = Some(finished);
        self.skipped = if reports.try_send(report).is_err() {
            self.skipped.saturating_add(1)
        } else {
            0
        };
    }

    pub(super) fn summary(&self) -> Option<String> {
        self.totals.summary()
    }
}

fn micros(duration: Duration) -> u64 {
    duration.as_micros().min(u128::from(u64::MAX)) as u64
}

#[cfg(test)]
mod tests {
    use super::super::pcm::FrameClock;
    use super::*;
    use std::sync::mpsc::TrySendError;

    #[test]
    fn sender_debt_distinguishes_clustered_gaps_with_the_same_maximum() {
        let replay = |shifts: [u64; 6]| {
            let (sender, reports) = sync_channel(1);
            let mut timing = Timing::with_reporter(Mode::Eld, 1, Some(sender));
            let start = Instant::now();
            timing.send(start, start, true, 480);
            // Debt is the monitor's excess over the nominal 10 ms schedule.
            for (index, shift_ms) in shifts.into_iter().enumerate() {
                let n = index as u64 + 1;
                let at = start + Duration::from_millis(n * 10 + shift_ms);
                timing.sample_debt(shift_ms * 1000);
                timing.send(at - Duration::from_micros(n * 100), at, true, 480);
            }
            let stop = start + Duration::from_millis(60);
            timing.send(stop, stop, false, 480);
            reports.try_recv().unwrap().summary()
        };
        let spaced = replay([2, 0, 2, 0, 2, 0]);
        let clustered = replay([2, 4, 6, 4, 2, 0]);
        for line in [&spaced, &clustered] {
            assert!(line.contains("accepted_gap_us_max=12000 gaps_ge_15ms=0"));
            assert!(line.contains("sender_debt_samples=6"));
        }
        assert!(spaced.contains("sender_debt_us_max=2000 sender_debt_us_last=0 sender_debt_peak_au=2 sender_debt_peak_call_us=100"));
        assert!(clustered.contains("sender_debt_us_max=6000 sender_debt_us_last=0 sender_debt_peak_au=4 sender_debt_peak_call_us=300"));
    }

    #[test]
    fn sender_debt_excludes_incomplete_sends_and_resets_at_windows_and_starts() {
        let (sender, reports) = sync_channel(1);
        let mut timing = Timing::with_reporter(Mode::Eld, 1, Some(sender));
        let start = Instant::now();
        let end = start + WINDOW_LENGTH;
        timing.sample_debt(1000);
        timing.send(start, start, true, 0);
        timing.send(start, start, true, 480);
        timing.sample_debt(0);
        timing.send(end, end, true, 480);
        assert!(reports.try_recv().unwrap().summary().contains("sender_debt_samples=1 sender_debt_us_max=0"));
        timing.sample_debt(5000);
        timing.send(end, end, false, 480);
        assert!(reports.try_recv().unwrap().summary().contains("sender_debt_samples=0"));
        timing.sample_debt(2000);
        timing.start();
        timing.send(end, end, true, 480);
        timing.send(end, end, false, 480);
        let line = reports.try_recv().unwrap().summary();
        assert!(line.contains("sender_debt_samples=0"));
        assert!(!line.contains("sender_debt_us_max="));
    }

    #[test]
    fn receiver_windows_keep_invalid_estimates_out_of_the_mean_and_reset_on_start() {
        let (sender, reports) = sync_channel(1);
        let mut timing = Timing::with_reporter(Mode::Eld, 1, Some(sender));
        let t = Instant::now();
        timing.send(t, t, true, 480);
        for (i, wx_ms) in [Some(0), Some(501), None, Some(15), Some(18), None].into_iter().enumerate() {
            timing.sample_receiver(fractional::Reading {
                wx_ms, ppm: -50, source: fractional::Source::Feedback, ..Default::default()
            }, Some((i as u64 * 20_000_000, 7000 - 1000 * i as i64)));
        }
        timing.send(t + WINDOW_LENGTH, t + WINDOW_LENGTH, true, 480);
        let line = reports.try_recv().unwrap().summary();
        assert!(line.contains("wx_samples=2 wx_zero=1 wx_outliers=1 wx_ms_min=15 wx_ms_mean=16.50 wx_ms_max=18"));
        assert!(line.contains("clock_source=Feedback clock_ppm=-50 clock_error=0 clock_ppm_mean=-50.00"));
        timing.sample_receiver(fractional::Reading { wx_ms: Some(51), ..Default::default() }, None);
        timing.start();
        timing.send(t, t, false, 480);
        assert!(reports.try_recv().unwrap().summary().contains("wx_ms=unavailable clock_source=Nominal"));
    }

    #[test]
    fn receiver_summary_shows_only_the_current_feedback_decision() {
        let mut stats = ReceiverStats::default();
        let mut reading = fractional::Reading {
            source: fractional::Source::Feedback,
            decision: Some(fractional::Decision {
                median_half_ms: 35, slots: 20, low_slots: 3, dip_slots: 4, guarded: true,
            }),
            ppm: 300,
            decided: true,
            ..Default::default()
        };
        stats.observe(reading, None);
        reading.decided = false;
        stats.observe(reading, None);
        assert!(stats.summary().contains("wx1_median_ms=17.5 wx1_slots=20 wx1_dips=4 wx1_guard=1 wx1_ppm=300"));
        assert!(!stats.summary().contains("wx2_"));
        assert!(stats.summary().ends_with(
            "wx_decision_median_ms=17.5 wx_decision_slots=20 wx_decision_slots_le_5ms=3"
        ));
        reading.decided = true;
        reading.ppm = 0;
        reading.decision = Some(fractional::Decision {
            median_half_ms: 40, slots: 25, low_slots: 0, dip_slots: 0, guarded: false,
        });
        stats.observe(reading, None);
        reading.source = fractional::Source::Fallback;
        reading.decided = false;
        stats.observe(reading, None);
        assert!(stats.summary().contains("wx2_median_ms=20.0 wx2_slots=25 wx2_dips=0 wx2_guard=0 wx2_ppm=0"));
        assert!(!stats.summary().contains("wx3_"));
        assert!(!stats.summary().contains("wx_decision_"));
    }

    #[test]
    fn motion_counters_span_poll_gaps_and_window_boundaries_but_not_new_starts() {
        let (sender, reports) = sync_channel(1);
        let mut timing = Timing::with_reporter(Mode::Eld, 1, Some(sender));
        let t = Instant::now();
        let motion = |motion_counts| fractional::Reading { motion_counts, ..Default::default() };
        timing.send(t, t, true, 480);
        timing.sample_receiver(motion(Some([30, 2, 20, 4, 12])), None);
        timing.sample_receiver(motion(None), None);
        timing.sample_receiver(fractional::Reading {
            wx_stale: true, ..motion(Some([34, 3, 29, 6, 20]))
        }, None);
        timing.send(t + WINDOW_LENGTH, t + WINDOW_LENGTH, true, 480);
        assert!(reports.try_recv().unwrap().summary().contains(
            "wx_short=4 wx_unavailable=1 motion_other=9 motion_rejected=2 motion_busy=1 wx_long=8 wx_stale=1"
        ));
        timing.sample_receiver(motion(Some([35, 3, 30, 6, 20])), None);
        assert_eq!(timing.window.receiver.motion, [1, 0, 1, 0, 0]);
        timing.start();
        timing.sample_receiver(motion(Some([48, 4, 33, 6, 20])), None);
        assert_eq!(timing.window.receiver.motion, [0; 5]);
    }

    #[test]
    fn finite_adjustment_or_missing_clock_invalidates_the_measured_window_rate() {
        let mut stats = ReceiverStats::default();
        for clock in [Some((100, 0)), None, Some((10_000_100, 25_000))] {
            stats.observe(fractional::Reading::default(), clock);
        }
        assert!(stats.summary().contains("clock_ppm_mean=unavailable"));
    }

    #[test]
    fn render_windows_only_compare_current_monotonic_driver_counts() {
        let (sender, reports) = sync_channel(1);
        let mut timing = Timing::with_reporter(Mode::Eld, 1, Some(sender));
        let t = Instant::now();
        let packet = |timing: &mut Timing, n, generation, counts| {
            let at = t + WINDOW_LENGTH * n;
            timing.sample_render(at, generation, || counts);
            timing.send(at, at, true, 480);
        };
        packet(&mut timing, 0, 7, Some([51, 1, 0, 50, 0]));
        timing.sample_render(t + Duration::from_secs(9), 7, || panic!("extra read"));
        packet(&mut timing, 1, 7, Some([1051, 2, 1, 1048, 3]));
        let report = reports.try_recv().unwrap();
        assert_eq!(report.window.render_delta, Some([1000, 1, 1, 998, 3]));
        assert!(report.summary().contains("render_missing=1"));
        for (n, generation, counts) in [
            (2, 8, Some([1500; 5])), (3, 8, Some([3; 5])),
            (4, 8, None), (5, 8, Some([55; 5])),
        ] {
            packet(&mut timing, n, generation, counts);
            assert!(reports.try_recv().unwrap().window.render_delta.is_none());
        }
        timing.start();
        packet(&mut timing, 6, 8, Some([100; 5]));
        assert!(timing.window.render_delta.is_none());
    }

    #[test]
    fn signed_pcm_counts_both_limits_per_channel_and_silence_per_frame() {
        let (sender, reports) = sync_channel(1);
        let mut timing = Timing::with_reporter(Mode::Eld, 1, Some(sender));
        let at = Instant::now();
        let data = [i16::MIN, i16::MAX, i16::MIN + 1, i16::MAX - 1, 0, 1]
            .map(i16::to_le_bytes)
            .concat();
        assert!(timing.observe_pcm(SampleFormat::S16, &data));
        assert!(!timing.observe_pcm(SampleFormat::S16, &[0; 480 * 4]));
        assert!(!timing.observe_pcm(SampleFormat::S16, &[]));
        assert!(!timing.observe_pcm(SampleFormat::S16, &[0; 3]));
        timing.frame(480, 480, Duration::ZERO);
        timing.send(at, at, true, 480);
        timing.send(at, at + WINDOW_LENGTH, true, 480);
        let report = reports.try_recv().unwrap();
        assert!(report.summary().contains("pcm_format=S16 pcm_full_scale_samples=2 pcm_out_of_range_samples=0 pcm_nonfinite_samples=0 pcm_zero_frames=1"));
        assert!(!timing.summary().unwrap().contains("pcm_"));
        assert_eq!(timing.pcm.full_scale, 0);
        assert_eq!(timing.pcm.zero_frames, 0);
    }

    #[test]
    fn float_pcm_separates_full_scale_finite_overs_and_nonfinite_samples() {
        let (sender, reports) = sync_channel(1);
        let mut timing = Timing::with_reporter(Mode::Aac, 1, Some(sender));
        let format = SampleFormat::Float32;
        let zeros = [0.0, -0.0].map(f32::to_le_bytes).concat();
        assert!(!timing.observe_pcm(format, &zeros));
        let tiny = [0.0, f32::from_bits(1)].map(f32::to_le_bytes).concat();
        assert!(timing.observe_pcm(format, &tiny));
        let data = [
            1.0,
            -1.0,
            0.999,
            -0.999,
            1.001,
            -1.001,
            f32::MAX,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ]
        .map(f32::to_le_bytes)
        .concat();
        assert!(timing.observe_pcm(format, &data));
        let at = Instant::now();
        timing.send(at, at, false, 1024);
        let report = reports.try_recv().unwrap();
        assert!(report.summary().contains("pcm_format=Float32 pcm_full_scale_samples=2 pcm_out_of_range_samples=3 pcm_nonfinite_samples=3 pcm_zero_frames=1"));
        timing.observe_pcm(format, &data);
        timing.observe_pcm(format, &zeros);
        timing.start();
        assert_eq!(timing.pcm.format, None);
        assert_eq!(timing.pcm.full_scale, 0);
        assert_eq!(timing.pcm.out_of_range, 0);
        assert_eq!(timing.pcm.nonfinite, 0);
        assert_eq!(timing.pcm.zero_frames, 0);
    }

    #[test]
    fn packet_samples_counts_complete_groups_and_final_fragments_only() {
        let aac = Timing::with_reporter(Mode::Aac, 3, None);
        let mut packet = vec![0x80, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        assert_eq!(aac.packet_samples(&packet), 0);
        packet[1] = 0xe0;
        assert_eq!(aac.packet_samples(&packet), 1024);
        for size in 0..=12 {
            assert_eq!(aac.packet_samples(&packet[..size]), 0);
        }
        packet[1] = 0x60;
        packet.truncate(12);
        for units in 1..=3 {
            let eld = Timing::with_reporter(Mode::Eld, units, None);
            assert_eq!(eld.packet_samples(&packet), 0);
            packet.extend_from_slice(&[0xb0, units as u8, 0x10, 1, 0x55]);
            assert_eq!(eld.packet_samples(&packet), units * 480);
            assert_eq!(eld.packet_samples(&packet[..packet.len() - 1]), 0);
            packet.push(0);
            assert_eq!(eld.packet_samples(&packet), 0);
            packet.pop();
        }
        let eld = Timing::with_reporter(Mode::Eld, 3, None);
        for offset in [0, 1, 12, 14, 15] {
            let mut malformed = packet.clone();
            malformed[offset] = 0;
            assert_eq!(eld.packet_samples(&malformed), 0);
        }
    }

    #[test]
    fn active_windows_keep_boundary_gaps_and_reset_frame_and_wait_counts() {
        let (sender, reports) = sync_channel(1);
        let mut timing = Timing::with_reporter(Mode::Eld, 2, Some(sender));
        let start = Instant::now();
        timing.start();
        for _ in 0..3 {
            assert_eq!(timing.admit(Some(Duration::ZERO), 2).unwrap(), None);
        }
        for i in 0..=500 {
            let at = start + Duration::from_millis(i * 20);
            if i == 500 {
                assert!(reports.try_recv().is_err());
            }
            timing.frame(480, 120, Duration::ZERO);
            timing.frame(480, 720, Duration::from_micros(450));
            timing.send(at, at, true, 960);
        }
        let first = reports.try_recv().unwrap();
        assert_eq!(first.span, WINDOW_LENGTH);
        assert_eq!(first.window.frames, 1002);
        assert_eq!((first.window.queue_min, first.window.queue_max), (120, 720));
        assert_eq!(first.window.late_max_us, 450);
        assert_eq!(first.window.encoder_waits, 1);
        assert_eq!(first.window.completed_aus, 1002);
        assert_eq!(first.window.intervals, 500);
        assert_eq!(first.window.gaps_ge_15ms, 500);
        assert_eq!(first.window.gaps_ge_40ms, 0);
        assert!(!first.summary().contains("sender_debt_"));
        assert!(first
            .summary()
            .contains("nominal_group_us=20000 group_gap_us_max=20000 au_period_us_mean=10000"));

        for i in 3..=500 {
            let at = start + WINDOW_LENGTH + Duration::from_millis(i * 20);
            timing.frame(480, 0, Duration::ZERO);
            timing.send(at, at, true, 960);
        }
        let second = reports.try_recv().unwrap().window;
        assert_eq!(second.frames, 498);
        assert_eq!(second.queue_max, 0);
        assert_eq!(second.late_max_us, 0);
        assert_eq!(second.encoder_waits, 0);
        assert_eq!(second.gap_max_us, 60_000);
        assert_eq!(second.interval_max_us, 60_000);
        assert_eq!((second.gaps_ge_40ms, second.gaps_ge_60ms), (1, 1));
        assert_eq!(timing.totals.frames, 1500);
        assert_eq!(timing.totals.sends, 999);
    }

    #[test]
    fn failed_aac_fragment_flushes_a_partial_window_without_completing_audio() {
        let (sender, reports) = sync_channel(1);
        let mut timing = Timing::with_reporter(Mode::Aac, 2, Some(sender));
        let start = Instant::now();
        for (elapsed, samples) in [
            (0, 0),
            (1_000, 1024),
            (21_333, 0),
            (22_333, 1024),
            (42_667, 0),
        ] {
            let at = start + Duration::from_micros(elapsed);
            timing.send(at, at, true, samples);
        }
        let last = start + Duration::from_micros(42_667);
        timing.send(last, last + Duration::from_millis(70), false, 1024);
        let report = reports.try_recv().unwrap();
        assert_eq!(report.window.send_max_us, 70_000);
        assert_eq!(report.window.gap_max_us, 20_334);
        assert_eq!(report.window.completed_aus, 2);
        assert_eq!(report.window.intervals, 1);
        assert!(!report.summary().contains("sender_debt_"));
        assert!(report.summary().contains("accepted=5 failed=1"));
        assert!(report
            .summary()
            .contains("nominal_group_us=21333 group_gap_us_max=21333 au_period_us_mean=21333"));
    }

    #[test]
    fn restarting_discards_partial_windows_and_preserves_cumulative_counts() {
        let (sender, reports) = sync_channel(1);
        let mut timing = Timing::with_reporter(Mode::Eld, 1, Some(sender));
        let at = Instant::now();
        timing.frame(480, 480, Duration::ZERO);
        timing.send(at, at, true, 480);
        timing.admit(Some(Duration::ZERO), 2).unwrap();
        timing.start();
        let resumed = at + Duration::from_secs(60);
        timing.admit(Some(Duration::ZERO), 2).unwrap();
        timing.send(resumed, resumed, true, 480);
        assert!(reports.try_recv().is_err());
        timing.send(resumed, resumed, false, 480);
        let report = reports.try_recv().unwrap();
        assert_eq!(report.span, Duration::ZERO);
        assert_eq!(report.window.frames, 0);
        assert_eq!(report.window.encoder_waits, 1);
        assert_eq!(report.window.gap_max_us, 0);
        assert_eq!(report.window.interval_max_us, 0);
        assert_eq!(timing.totals.encoder_waits, 2);
        assert_eq!(timing.totals.sends, 3);
        assert_eq!(timing.totals.frames, 1);
    }

    #[test]
    fn slow_or_disconnected_logger_never_blocks_the_sender() {
        let (sender, reports) = sync_channel(1);
        let mut timing = Timing::with_reporter(Mode::Eld, 1, Some(sender));
        let mut at = Instant::now();
        timing.send(at, at, true, 480);
        for _ in 0..3 {
            at += WINDOW_LENGTH;
            timing.send(at, at, true, 480);
        }
        assert_eq!(reports.try_recv().unwrap().skipped, 0);
        at += WINDOW_LENGTH;
        timing.send(at, at, true, 480);
        assert_eq!(reports.try_recv().unwrap().skipped, 2);
        drop(reports);
        at += WINDOW_LENGTH;
        timing.send(at, at, true, 480);
        assert_eq!(timing.totals.sends, 6);
        assert_eq!(timing.skipped, 1);
    }

    #[test]
    fn late_wake_drains_the_encoder_before_another_due_frame_without_advancing_pcm() {
        let start = Instant::now();
        let now = start + Duration::from_millis(52);
        for samples in [480, 1_024] {
            let mut timing = Timing::with_reporter(Mode::Eld, 1, None);
            let mut clock = FrameClock::new(samples, start).unwrap();
            let (writer, worker) = sync_channel(ENCODER_INPUT_CAPACITY);
            // Hold the writer idle while three deadlines pass. Both AAC
            // lookahead frames must be admitted before the first output.
            for index in 0..2 {
                let due = clock.lateness(now, None).unwrap();
                assert!(timing.admit(due, index).unwrap().is_some());
                writer.try_send(index).unwrap();
                clock.advance();
            }
            assert_eq!(writer.try_send(2), Err(TrySendError::Full(2)));
            let deadline = clock.deadline();
            let due = clock.lateness(now, None).unwrap();
            assert!(due.is_some());
            for _ in 0..3 {
                assert_eq!(timing.admit(due, 2).unwrap(), None);
                assert_eq!(encoder_wait(Duration::ZERO, 2), Duration::from_millis(1));
            }
            assert_eq!(timing.totals.encoder_waits, 1);
            assert_eq!(worker.recv().unwrap(), 0);
            assert_eq!(encoder_wait(Duration::ZERO, 1), Duration::ZERO);
            assert_eq!(timing.admit(due, 1).unwrap(), Some(now - deadline));
            writer.try_send(2).unwrap();
            clock.advance();
            assert_eq!(worker.recv().unwrap(), 1);
            assert_eq!(worker.recv().unwrap(), 2);
            assert_eq!(
                clock.deadline() - start,
                Duration::from_millis(if samples == 480 { 30 } else { 64 })
            );
        }
    }

    #[test]
    fn backpressure_preserves_the_virtual_clock_and_deadline_recovery() {
        let now = Instant::now();
        let mut clock = FrameClock::new(480, now).unwrap();
        clock.use_driver_clock(0, Duration::from_millis(20));
        let mut timing = Timing::with_reporter(Mode::Eld, 1, None);
        let late = |hns| clock.lateness(now, Some(hns)).unwrap();
        assert_eq!(timing.admit(late(180_000), 2).unwrap(), None);
        assert_eq!(timing.totals.encoder_waits, 0);
        let remaining = clock.until_due(now, Some(180_000)).unwrap();
        assert_eq!(encoder_wait(remaining, 2), Duration::from_millis(2));
        assert_eq!(timing.admit(late(1_200_000), 2).unwrap(), None);
        assert_eq!(timing.totals.encoder_waits, 1);
        for outstanding in [0, 2] {
            let error = timing.admit(late(1_200_001), outstanding).unwrap_err();
            assert!(matches!(
                error
                    .get_ref()
                    .and_then(|e| e.downcast_ref::<PlaybackStall>()),
                Some(PlaybackStall::DeadlineMiss)
            ));
        }
    }

    #[test]
    fn accepted_gaps_exclude_idle_time_and_do_not_count_failed_calls_as_delivery() {
        let mut timing = Timing::with_reporter(Mode::Eld, 1, None);
        let mut at = Instant::now();
        timing.send(at, at, true, 480);
        for (elapsed, accepted) in [
            (14_999, true),
            (15_000, true),
            (40_000, true),
            (20_000, false),
            (40_000, true),
        ] {
            at += Duration::from_micros(elapsed);
            timing.send(at, at, accepted, 480);
        }
        timing.start();
        at += Duration::from_secs(5);
        timing.send(at, at, true, 480);
        assert_eq!(timing.totals.gap_max_us, 60_000);
        assert_eq!(timing.totals.gaps_ge_15ms, 3);
        assert_eq!(timing.totals.gaps_ge_40ms, 2);
        assert_eq!(timing.totals.gaps_ge_60ms, 1);
        assert_eq!(timing.totals.sends, 7);
    }

    #[test]
    fn reports_queue_duration_for_48khz_pcm_and_aggregates_local_timings() {
        let mut timing = Timing::with_reporter(Mode::Eld, 1, None);
        timing.frame(480, 480, Duration::from_micros(500));
        timing.frame(480, 960, Duration::from_micros(1500));
        let now = Instant::now();
        timing.send(now, now + Duration::from_micros(200), true, 480);
        timing.send(
            now + Duration::from_millis(10),
            now + Duration::from_micros(10_800),
            true,
            480,
        );
        assert_eq!(timing.summary().unwrap(),
            "frames=2 samples=960 queue_frames_mean=720.0 queue_frames_max=960 queue_ms_mean=15.000 queue_ms_max=20.000 late_us_mean=1000 late_us_max=1500 sends=2 send_us_mean=500 send_us_max=800 accepted_gap_us_max=10600 gaps_ge_15ms=0 gaps_ge_40ms=0 gaps_ge_60ms=0 encoder_waits=0");
    }

    #[test]
    fn empty_session_is_silent_and_unsent_frame_has_no_send_time() {
        let mut timing = Timing::with_reporter(Mode::Eld, 1, None);
        assert!(timing.summary().is_none());
        timing.frame(1024, 1024, Duration::ZERO);
        let summary = timing.summary().unwrap();
        assert!(summary.contains("queue_ms_mean=21.333 queue_ms_max=21.333"));
        assert!(summary.contains("sends=0 send_us_mean=0 send_us_max=0 accepted_gap_us_max=0"));
    }

    #[test]
    fn counters_and_duration_conversion_do_not_wrap() {
        let mut timing = Counters {
            frames: u64::MAX,
            samples: u64::MAX,
            queue_total: u128::MAX,
            late_total_us: u128::MAX,
            sends: u64::MAX,
            send_total_us: u128::MAX,
            ..Counters::default()
        };
        timing.frame(480, 480, micros(Duration::MAX));
        timing.record_call(micros(Duration::MAX), true, None);
        assert_eq!(timing.frames, u64::MAX);
        assert_eq!(timing.samples, u64::MAX);
        assert_eq!(timing.sends, u64::MAX);
        assert_eq!(timing.queue_total, u128::MAX);
        assert_eq!(timing.late_total_us, u128::MAX);
        assert_eq!(timing.send_total_us, u128::MAX);
        assert_eq!(timing.late_max_us, u64::MAX);
        assert_eq!(timing.send_max_us, u64::MAX);
        assert!(timing.summary().is_some());
    }
}
