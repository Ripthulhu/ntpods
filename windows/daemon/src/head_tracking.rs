//! Live movement follows LibrePods android/rewrite, 34076c85:
//! AppleDevice.startHeadTracking and AACPManager.handleSensorData.
//! Graph samples remain in sensor units. Spatial playback uses timed attitude
//! reports from a recognized motion descriptor.

#[cfg(test)]
use crate::rtbuddy::MotionService;
use crate::rtbuddy::{
    fields, sensor_fields, unique, Frames, MotionSources, PendingMotion, SensorFields, Value, PREFIX,
};
#[path = "head_pose.rs"]
mod head_pose;
#[path = "motion_report.rs"]
pub mod motion_report;
use motion_report::Report;

const PERIOD_MS: u64 = 40;
const FRAGMENT_TIMEOUT_MS: u64 = 100;
const TIMEOUT_MS: u64 = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub horizontal: i16,
    pub vertical: i16,
}

fn service(firmware: &str) -> Option<u8> {
    let major = crate::device_models::firmware_major(firmware);
    (major > 0).then_some(if major >= 8 { 16 } else { 14 })
}

/// SensorDataWX.service_settings: setting 2, configuration mode 1 + interval µs.
pub fn command(sequence: u16, service: u8, on: bool) -> Vec<u8> {
    feature_command(sequence, service, 1, if on { 40_000 } else { 0 })
}

fn feature_command(sequence: u16, service: u8, report: u8, value: u32) -> Vec<u8> {
    let mut payload = vec![8];
    let mut seq = u32::from(sequence);
    loop {
        let byte = (seq & 0x7f) as u8;
        seq >>= 7;
        payload.push(byte | if seq != 0 { 0x80 } else { 0 });
        if seq == 0 {
            break;
        }
    }
    payload.extend_from_slice(&[0x42, 11, 8, service, 0x10, 2, 0x1a, 5, report]);
    payload.extend_from_slice(&value.to_le_bytes());
    let mut frame = PREFIX.to_vec();
    frame.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    frame.extend_from_slice(&payload);
    frame
}

pub fn control(
    sequence: impl FnMut() -> u16,
    service: u8,
    on: bool,
    native: bool,
    refresh: &PendingMotion,
    send: impl FnMut(&[u8]) -> bool,
) -> bool {
    control_transport(sequence, service, on, native, false, refresh, send)
}

pub fn control_transport(
    mut sequence: impl FnMut() -> u16,
    service: u8,
    on: bool,
    native: bool,
    remote_hid: bool,
    refresh: &PendingMotion,
    mut send: impl FnMut(&[u8]) -> bool,
) -> bool {
    // A descriptor can change while the previous write is in flight.
    let mut send_current = |packet: &[u8]| !refresh.is_pending() && send(packet);
    if remote_hid {
        return if service == 0 && on {
            send_current(&crate::rtbuddy::remote_hid::connect(sequence()))
        } else if service != 0 && native {
            send_current(&crate::rtbuddy::remote_hid::feature(
                sequence(),
                service,
                1,
                if on { 40_000 } else { 0 },
            ))
        } else {
            false
        };
    }
    if !native {
        return send_current(&command(sequence(), service, on));
    }
    let fifo = send_current(&feature_command(
        sequence(),
        service,
        4,
        if on { 1 } else { 10 },
    ));
    // A failed FIFO restore must not prevent the zero-interval stop request.
    let interval = send_current(&feature_command(
        sequence(),
        service,
        1,
        if on { 20_000 } else { 0 },
    ));
    fifo && interval
}

impl From<Report> for Sample {
    fn from(report: Report) -> Self {
        Self {
            horizontal: report.gyro_raw[1],
            vertical: report.gyro_raw[2],
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ReportKind {
    TimedWx(u16),
    LongPacked,
    Other,
}

fn parse(
    payload: &[u8],
    expected_service: u8,
    native: bool,
) -> Option<(Sample, Option<Report>, ReportKind)> {
    let SensorFields { top, buffer_ms } = sensor_fields(payload)?;
    let log = match unique(&top, 2)? {
        Value::Number(log @ (1 | 3 | 5 | 7)) => log,
        _ => return None,
    };
    let mut command = None;
    let mut packed = 0;
    let mut newest: Option<Report> = None;
    let mut sequence = None;
    for (field, value) in top {
        match (field, value) {
            (1, Value::Number(n)) if sequence.is_none() => sequence = Some(n),
            (7, Value::Bytes(data)) if command.is_none() => command = Some(data),
            (3, Value::Bytes(data)) if native => {
                packed += 1;
                if !matches!((log, data.len()), (1 | 3, 58 | 60) | (5 | 7, 58))
                    || data[..2] != [expected_service, 0]
                {
                    continue;
                }
                if let Some(report) = Report::parse(&data[2..]) {
                    if newest.is_none_or(|old| report.timestamp_ns > old.timestamp_ns) {
                        newest = Some(report);
                    }
                }
            }
            (1 | 3 | 5 | 7, _) => return None,
            _ => {}
        }
    }
    if packed > 0 {
        if command.is_some() || (log == 7 && packed != 1) {
            return None;
        }
        let report = newest?;
        // Older direct streams can send untimed singletons. A batch needs a
        // valid device clock to pick its newest pose regardless of field order.
        if (packed > 1 || log == 7) && report.timestamp_ns.is_none() {
            return None;
        }
        let kind = match buffer_ms {
            Some(ms) => ReportKind::TimedWx(ms),
            // Only 60-byte packed records include the 32-bit motion counter.
            None if matches!(log, 1 | 3) && report.counter.is_some() => ReportKind::LongPacked,
            None => ReportKind::Other,
        };
        return Some((report.into(), Some(report), kind));
    }
    let command = fields(command?)?;
    if !matches!(log, 1 | 3)
        || !matches!(unique(&command, 1)?, Value::Number(n) if n == u64::from(expected_service))
    {
        return None;
    }
    let Value::Bytes(record) = unique(&command, 3)? else {
        return None;
    };
    if native {
        let report = Report::parse(record)?;
        return Some((report.into(), Some(report), ReportKind::Other));
    }
    // Legacy firmware fallback exposes raw channels even without a known report ID.
    if record.len() != 58 {
        return None;
    }
    let sample = Sample {
        horizontal: i16::from_le_bytes([record[28], record[29]]),
        vertical: i16::from_le_bytes([record[30], record[31]]),
    };
    Some((sample, Report::parse(record), ReportKind::Other))
}

#[derive(Default)]
struct Decoder {
    frames: Frames,
    last_chunk: Option<u64>,
    last_timestamp: Option<u64>,
    last_report: Option<Report>,
    buffer: Option<(u64, u16)>,
    short_reports: u64,
    unavailable_reports: u64,
    other_reports: u64,
    rejected_times: u64,
    long_packed_reports: u64,
}

impl Decoder {
    fn reset(&mut self) {
        self.frames.reset();
        self.last_chunk = None;
        self.last_timestamp = None;
        self.last_report = None;
        self.buffer = None;
    }

    fn begin_chunk(&mut self, data: &[u8], now: u64) {
        let expired = self
            .last_chunk
            .replace(now)
            .is_some_and(|then| now.saturating_sub(then) > FRAGMENT_TIMEOUT_MS);
        // A dropped fragment can splice an old header onto an unrelated pose.
        // Abandon only the partial envelope, retaining the device clock.
        if expired
            || data.starts_with(&PREFIX)
            || data.starts_with(&crate::rtbuddy::remote_hid::PREFIX)
        {
            self.frames.reset();
        }
    }

    fn feed(
        &mut self,
        chunk: &[u8],
        service: u8,
        native: bool,
        remote_hid: bool,
    ) -> Option<Sample> {
        let mut latest = None;
        let mut accept = |sample, full: Option<Report>, kind| {
            let next = full.and_then(|r| r.timestamp_ns);
            // Replayed or clockless poses cannot refresh the watchdog once
            // this native subscription has established a device clock.
            if native && self.last_timestamp.is_some() && next <= self.last_timestamp {
                self.rejected_times += 1;
                return;
            }
            latest = Some(sample);
            self.last_timestamp = next;
            self.last_report = full;
            // A newer pose in this chunk can lack a trailer. Only a timed
            // WX trailer replaces the estimate or changes its receive time.
            if let ReportKind::TimedWx(ms) = kind {
                self.short_reports += 1;
                if ms == u16::MAX {
                    self.unavailable_reports += 1;
                    self.buffer = None;
                } else {
                    self.buffer = self.last_chunk.map(|at| (at, ms));
                }
            } else {
                self.other_reports += 1;
                self.long_packed_reports += u64::from(kind == ReportKind::LongPacked);
            }
        };
        if remote_hid {
            self.frames
                .feed_prefix(chunk, &crate::rtbuddy::remote_hid::PREFIX, |body| {
                    let Some(packets) = crate::rtbuddy::remote_hid::packets(body) else {
                        return;
                    };
                    for p in packets {
                        if p.kind != 2
                            || p.device != service
                            || p.response
                            || p.status
                            || p.payload.len() != 58
                        {
                            continue;
                        }
                        if let Some(mut full) = motion_report::Report::parse(p.payload) {
                            if full.timestamp_ns.is_none() {
                                full.timestamp_ns =
                                    p.timestamp.filter(|t| *t > 0 && *t <= i64::MAX as u64);
                            }
                            accept(full.into(), Some(full), ReportKind::Other);
                        }
                    }
                });
        } else {
            self.frames.feed(chunk, |payload| {
                if let Some((sample, full, kind)) = parse(payload, service, native) {
                    accept(sample, full, kind);
                }
            });
        }
        latest
    }
}

// Keep this on the receiver thread. A control write can briefly hold the
// tracker lock while a primary change passes through the AAP receive loop.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub struct Primary {
    role: Option<[u8; 4]>,
    switching: bool,
    generation: u64,
}

impl Primary {
    pub fn observe(&mut self, data: &[u8]) {
        let (role, switching) = match data {
            [4, 0, 4, 0, 0x47 | 0x48, 0, ..] => (None, true),
            [4, 0, 4, 0, 0x49 | 0x4a, 0, ..] if self.switching => (None, false),
            [4, 0, 4, 0, 8, 0, ..] => match crate::aap::accessory::parse(data) {
                Some(crate::aap::accessory::Report::BudRole {
                    primary: primary @ (1 | 2),
                    flags: [a, b, c],
                }) => (Some([primary, a, b, c]), false),
                _ => (None, self.switching || self.role.is_some()),
            },
            _ => return,
        };
        if self.role != role || self.switching != switching {
            self.role = role;
            self.switching = switching;
            self.generation = self.generation.wrapping_add(1);
        }
    }
}

#[derive(Default)]
pub struct Tracker {
    pub enabled: bool,
    pub manual: bool,
    spatial: bool,
    feedback: bool,
    primary: Primary,
    pub state: &'static str,
    pub error: Option<&'static str>,
    stream_error: Option<&'static str>,
    revision: u64,
    calibration_revision: u64,
    active_service: Option<u8>,
    active_native: bool,
    active_remote: bool,
    remote_model: bool,
    remote_requested: bool,
    sources: MotionSources,
    awaiting_descriptor: bool,
    stop_pending: bool,
    stop_attempts: u8,
    stop_retry_at: u64,
    wait_started: Option<u64>,
    last_sample: Option<u64>,
    buffer_epoch: u64,
    last_published: Option<u64>,
    decoder: Decoder,
    pose: head_pose::Pose,
    pub latest_report: Option<Report>,
}

impl Tracker {
    #[cfg(feature = "experimental-playback")]
    pub fn buffer_primary(&self) -> u64 {
        self.primary.generation
    }

    #[cfg(feature = "experimental-playback")]
    pub fn buffer_epoch(&self) -> u64 {
        self.buffer_epoch
    }

    /// Monotonic receive time and the WX receiver estimate, both in milliseconds.
    pub fn buffer_reading(&self) -> Option<(u64, u16)> {
        self.decoder.buffer
    }

    /// Cumulative across subscriptions, counting each packed envelope once.
    /// Short reports include unavailable trailers. Other reports include long packed WX.
    pub fn buffer_counts(&self) -> [u64; 5] {
        [
            self.decoder.short_reports,
            self.decoder.unavailable_reports,
            self.decoder.other_reports,
            self.decoder.rejected_times,
            self.decoder.long_packed_reports,
        ]
    }

    pub fn set_primary(&mut self, primary: Primary) {
        if primary != self.primary {
            self.primary = primary;
            self.pose = head_pose::Pose::default();
            self.reset_samples();
        }
    }

    /// Exclusive expiry in monotonic milliseconds and room-to-listener XYZW rotation.
    pub fn orientation(&self, now_ms: u64) -> Option<(u64, [f32; 4])> {
        self.pose.orientation(now_ms)
    }

    pub fn pose_degrees(&self, now_ms: u64) -> Option<[i16; 3]> {
        self.pose.pose_degrees(now_ms)
    }

    /// Right-positive heading. Use the same monotonic clock as receive().
    pub fn yaw_degrees(&self, now_ms: u64) -> Option<f32> {
        self.pose.yaw_degrees(now_ms)
    }

    pub fn recenter(&mut self) {
        // Preserve the decoder's clock so a duplicate cannot establish forward.
        self.pose.recenter();
    }

    fn can_calibrate(&self, now_ms: u64) -> bool {
        self.spatial && self.primary.role.is_some() && self.orientation(now_ms).is_some()
    }

    pub fn calibration(&self, now_ms: u64) -> (Option<&'static str>, Option<&'static str>) {
        self.pose.calibration.status(self.can_calibrate(now_ms))
    }

    pub fn calibrate(&mut self, stage: &str, now_ms: u64, owner: &mut Option<u64>) {
        self.pose.calibration.tick(now_ms);
        let holding = self.pose.calibration.holding();
        if holding && *owner != Some(self.calibration_revision) {
            return;
        }
        let ready = self.can_calibrate(now_ms);
        if self.pose.calibration.command(stage, now_ms, ready) {
            self.recenter();
        }
        if !self.pose.calibration.holding() {
            *owner = None;
        } else if !holding {
            // A primary change replaces the pose while old command pipes can stay open.
            self.calibration_revision = self.calibration_revision.wrapping_add(1);
            *owner = Some(self.calibration_revision);
        }
    }

    pub fn release_calibration(&mut self, owner: u64) -> bool {
        if owner != self.calibration_revision || !self.pose.calibration.holding() {
            return false;
        }
        self.pose.calibration.cancel();
        true
    }

    pub fn set_remote_model(&mut self, allowed: bool) {
        self.remote_model = allowed;
    }

    fn reset_samples(&mut self) {
        // The idle sensor poll calls stop repeatedly, even with no subscription.
        // Only invalidate an epoch if it actually delivered an observation.
        if self.last_sample.is_some() {
            self.buffer_epoch = self.buffer_epoch.wrapping_add(1);
        }
        self.decoder.reset();
        self.pose.calibration.cancel();
        self.recenter();
        self.latest_report = None;
        self.last_sample = None;
        self.last_published = None;
        self.wait_started = None;
    }

    #[cfg(test)]
    pub fn refresh_services(&mut self, motion: Option<MotionService>) {
        self.refresh_sources(MotionSources { service: motion, ..Default::default() });
    }

    /// Keep the user's stream ownership across a sensor-service handoff.
    pub fn refresh_sources(&mut self, sources: MotionSources) {
        let had_mapping = self.sources.service.is_some() || self.awaiting_descriptor;
        let motion = sources.service;
        self.sources = sources;
        self.remote_requested = false;
        self.pose = head_pose::Pose::default();
        self.reset_samples();
        self.awaiting_descriptor = had_mapping && motion.is_none();
        self.stream_error = None;
        if self.awaiting_descriptor
            || (motion.is_none() && self.active_service.is_some_and(|s| !sources.allows_legacy(s)))
            || motion.is_some_and(|s| {
                self.active_service != Some(s.id) || self.active_remote != s.remote_hid
            })
        {
            // The old address may now belong to another sensor.
            self.active_service = None;
            self.active_native = false;
            self.active_remote = false;
            self.stop_pending = false;
            self.stop_attempts = 0;
            self.stop_retry_at = 0;
        }
        if self.active_service.is_some() {
            self.stop_pending = true;
            // A failed stop remains a cleanup obligation; announcements cannot extend retries.
            if self.stop_attempts == 0 {
                self.stop_retry_at = 0;
            }
        } else {
            self.error = None;
        }
        self.state = if self.enabled { "starting" } else { "idle" };
    }

    pub fn request(&mut self, enabled: bool) -> u64 {
        self.revision = self.revision.wrapping_add(1);
        self.manual = enabled;
        if !(self.spatial || self.feedback) || (enabled && self.error.is_some()) {
            self.configure(enabled);
        }
        self.discard_unowned_pose();
        self.revision
    }

    // Timing is carried on native devmotion6 reports. Neither the graph's
    // guessed service nor the RemoteHID transport supplies these trailers.
    pub fn set_feedback(&mut self, requested: bool) -> bool {
        let enabled =
            requested && !self.remote_model && self.sources.service.is_some_and(|s| !s.remote_hid);
        if self.feedback == enabled {
            return false;
        }
        self.feedback = enabled;
        if !self.manual && !self.spatial {
            self.configure(enabled);
        }
        true
    }

    fn feedback_only(&self) -> bool {
        self.feedback && !self.manual && !self.spatial
    }

    fn discard_unowned_pose(&mut self) {
        if self.feedback_only() {
            self.latest_report = None;
            self.decoder.last_report = None;
            self.last_published = None;
        }
    }

    pub fn set_spatial(&mut self, enabled: bool) {
        if self.spatial == enabled {
            return;
        }
        self.spatial = enabled;
        self.pose.calibration.cancel();
        self.recenter();
        // The graph, spatial renderer and receiver clock share a subscription.
        // Closing one owner must leave any other owner's stream intact.
        if !(self.manual || self.feedback) || (enabled && self.error.is_some()) {
            self.configure(enabled);
        }
        self.discard_unowned_pose();
    }

    fn configure(&mut self, enabled: bool) {
        self.enabled = enabled;
        self.stream_error = None;
        self.remote_requested = false;
        self.reset_samples();
        if !self.stop_pending {
            self.state = if enabled { "starting" } else { "idle" };
            self.error = None;
        }
        self.stop_attempts = 0;
        self.stop_retry_at = 0;
    }

    pub fn release(&mut self, owner: u64) -> bool {
        if self.revision != owner {
            return false;
        }
        self.request(false);
        true
    }

    fn stop(&mut self, now: u64, send: &mut impl FnMut(u8, bool, bool, bool) -> bool) -> bool {
        // An outstanding cleanup write does not extend the lifetime of a pose.
        self.reset_samples();
        if let Some(service) = self.active_service {
            if self.stop_attempts >= 2 || now < self.stop_retry_at {
                return false;
            }
            self.stop_attempts += 1;
            if !send(service, false, self.active_native, self.active_remote) {
                self.stop_pending = true;
                self.stop_retry_at = now.saturating_add(500);
                self.state = "error";
                self.error = Some("Could not stop head tracking. Reconnect the AirPods.");
                return false;
            }
            self.active_service = None;
        }
        if self.stop_pending {
            self.error = self.stream_error;
        }
        self.stop_pending = false;
        self.stop_attempts = 0;
        self.remote_requested = false;
        true
    }

    pub fn update(
        &mut self,
        now: u64,
        worn: bool,
        firmware: &str,
        mut send: impl FnMut(u8, bool, bool) -> bool,
    ) {
        self.update_with_transport(now, worn, firmware, |service, on, native, remote| {
            !remote && send(service, on, native)
        });
    }

    pub fn update_with_transport(
        &mut self,
        now: u64,
        worn: bool,
        firmware: &str,
        mut send: impl FnMut(u8, bool, bool, bool) -> bool,
    ) {
        self.pose.calibration.tick(now);
        if self.stop_pending && !self.stop(now, &mut send) {
            return;
        }
        if !self.enabled || !worn {
            self.stop(now, &mut send);
            if self.error.is_none() {
                self.state = if self.enabled {
                    "waiting_for_ear"
                } else {
                    "idle"
                };
            }
            return;
        }
        if self.error.is_some() {
            return;
        }
        // The firmware fallback exposes graph channels without verifying a
        // motion descriptor. Playback alone must never start that service.
        let discovered = self.sources.service;
        if !self.manual && !self.remote_model && discovered.is_none() {
            if self.active_service.is_none() || self.stop(now, &mut send) {
                self.state = "starting";
            }
            return;
        }
        let since = *self.wait_started.get_or_insert(now);
        if now.saturating_sub(self.last_sample.unwrap_or(since)) >= TIMEOUT_MS {
            self.stream_error = Some("No head-tracking data. Pause and start to try again.");
            self.stop(now, &mut send);
            self.state = "error";
            if !self.stop_pending {
                self.error = self.stream_error;
            }
            return;
        }
        if self.active_service.is_none() && (!self.awaiting_descriptor || self.remote_model) {
            self.state = "starting";
            if self.remote_model && discovered.is_none() {
                if !self.remote_requested {
                    self.remote_requested = true;
                    if !send(0, true, false, true) {
                        self.state = "error";
                        self.error = Some("Could not discover head tracking sensors. Try again.");
                    }
                }
                return;
            }
            if let Some(service) = discovered.map(|s| s.id)
                .or_else(|| service(firmware).filter(|&id| self.sources.allows_legacy(id)))
            {
                if discovered.is_some_and(|s| s.remote_hid) && !self.remote_model {
                    self.state = "error";
                    self.error = Some("RemoteHID requires a verified AirPods 3 model.");
                    return;
                }
                self.active_service = Some(service);
                self.active_native = discovered.is_some();
                self.active_remote = discovered.is_some_and(|s| s.remote_hid);
                if !send(service, true, self.active_native, self.active_remote) {
                    self.stream_error = Some("Could not start head tracking. Try again.");
                    self.stop(now, &mut send);
                    self.state = "error";
                    if !self.stop_pending {
                        self.error = self.stream_error;
                    }
                }
            }
        }
    }

    pub fn receive(&mut self, data: &[u8], now: u64) -> Option<Sample> {
        if data.is_empty()
            || !self.enabled
            || self.primary.switching
            || self.error.is_some()
            || self.stop_pending
        {
            return None;
        }
        self.decoder.begin_chunk(data, now);
        let sample = self.decoder.feed(
            data,
            self.active_service?,
            self.active_native,
            self.active_remote,
        )?;
        if self.feedback_only() {
            // Only readings usable by the playback clock renew this request.
            self.discard_unowned_pose();
            if self.decoder.buffer.is_some_and(|(at, ms)| at == now && (1..=500).contains(&ms)) {
                self.last_sample = Some(now);
                self.state = "streaming";
            }
            return None;
        }
        self.latest_report = self.decoder.last_report;
        self.last_sample = Some(now);
        self.state = "streaming";
        // A graph update may be throttled while a newer pose is available to audio.
        if self.spatial && self.active_native {
            if let Some(report) = self.latest_report {
                self.pose.update(report, now);
            }
        }
        if self.last_published.is_some_and(|t| {
            now.saturating_sub(t) < if self.active_native { 20 } else { PERIOD_MS }
        }) {
            return None;
        }
        self.last_published = Some(now);
        Some(sample)
    }

    pub fn disconnected(&mut self) {
        self.spatial = false;
        self.feedback = false;
        self.primary = Primary::default();
        self.pose = head_pose::Pose::default();
        self.request(false);
        self.active_service = None;
        self.active_native = false;
        self.active_remote = false;
        self.remote_model = false;
        self.remote_requested = false;
        self.sources = MotionSources::default();
        self.awaiting_descriptor = false;
        self.stop_pending = false;
        self.error = None;
        self.state = "idle";
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_hid_model_gate_discovery_rearm_and_full_report() {
        let f: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/sensor-wire-v1.json")).unwrap();
        let hex = |s: &str| {
            s.as_bytes()
                .chunks_exact(2)
                .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
                .collect::<Vec<_>>()
        };
        let input = hex(f["motion"]["input"].as_str().unwrap());
        let mut tracker = Tracker::default();
        tracker.set_remote_model(true);
        tracker.request(true);
        let mut calls = Vec::new();
        tracker.update_with_transport(0, true, "6A321", |id, on, native, remote| {
            calls.push((id, on, native, remote));
            true
        });
        tracker.update_with_transport(100, true, "6A321", |_, _, _, _| {
            panic!("discovery repeated")
        });
        assert_eq!(calls, [(0, true, false, true)]);
        tracker.refresh_services(Some(MotionService {
            id: 7,
            remote_hid: true,
        }));
        tracker.update_with_transport(200, true, "6A321", |id, on, native, remote| {
            calls.push((id, on, native, remote));
            true
        });
        assert_eq!(calls.last(), Some(&(7, true, true, true)));
        assert_eq!(
            tracker.receive(&input, 250),
            Some(Sample {
                horizontal: 20,
                vertical: -30
            })
        );
        assert_eq!(tracker.latest_report.unwrap().gyro_raw, [-10, 20, -30]);
        assert_eq!(tracker.buffer_reading(), None);
        assert!(tracker.receive(&input, 290).is_none());
        assert_eq!(tracker.buffer_counts(), [0, 0, 1, 1, 0]);
        assert_eq!(tracker.last_sample, Some(250));
        tracker.refresh_services(None);
        assert!(tracker.receive(&input, 300).is_none());
        tracker.update_with_transport(300, true, "6A321", |id, on, native, remote| {
            calls.push((id, on, native, remote));
            true
        });
        assert_eq!(calls.last(), Some(&(0, true, false, true)));
        tracker.refresh_services(Some(MotionService {
            id: 12,
            remote_hid: true,
        }));
        tracker.update_with_transport(400, true, "6A321", |id, on, native, remote| {
            calls.push((id, on, native, remote));
            true
        });
        assert!(tracker.receive(&input, 450).is_none());
        tracker.request(false);
        tracker.update_with_transport(500, true, "6A321", |id, on, native, remote| {
            calls.push((id, on, native, remote));
            true
        });
        assert_eq!(calls.last(), Some(&(12, false, true, true)));
        let mut other = Tracker::default();
        other.request(true);
        other.refresh_services(Some(MotionService {
            id: 7,
            remote_hid: true,
        }));
        other.update_with_transport(0, true, "9A348", |_, _, _, _| {
            panic!("unvalidated model wrote RemoteHID")
        });
        assert_eq!(other.state, "error");
    }

    fn frame(service: u8, horizontal: i16, vertical: i16) -> Vec<u8> {
        let mut record = [0; 58];
        record[28..30].copy_from_slice(&horizontal.to_le_bytes());
        record[30..32].copy_from_slice(&vertical.to_le_bytes());
        let mut payload = vec![8, 1, 0x10, 1, 0x3a, 62, 8, service, 0x1a, 58];
        payload.extend_from_slice(&record);
        let mut out = PREFIX.to_vec();
        out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        out.extend_from_slice(&payload);
        out
    }

    fn native_frame(service: u8, packed: bool, log: u8) -> Vec<u8> {
        native_frame_with_size(service, packed, log, 56)
    }

    fn native_frame_with_size(service: u8, packed: bool, log: u8, size: u8) -> Vec<u8> {
        let mut report = vec![0; size.into()];
        report[0] = 1;
        report[26..28].copy_from_slice(&1234i16.to_le_bytes());
        report[28..30].copy_from_slice(&(-2345i16).to_le_bytes());
        report[30..32].copy_from_slice(&3456i16.to_le_bytes());
        let mut payload = vec![8, 1, 16, log];
        if packed {
            payload.extend_from_slice(&[0x1a, size + 2, service, 0]);
        } else {
            payload.extend_from_slice(&[0x3a, size + 4, 8, service, 0x1a, size]);
        }
        payload.extend_from_slice(&report);
        if log == 5 {
            payload.extend_from_slice(&[0xff, 0xff]);
        }
        let mut out = PREFIX.to_vec();
        out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        out.extend_from_slice(&payload);
        out
    }

    fn timed_motion(log: u8, records: &[(u8, u8, i64)]) -> Vec<u8> {
        let mut frame = PREFIX.to_vec();
        frame.extend_from_slice(&[0, 0, 8, 1, 16, log]);
        for &(service, size, time) in records {
            let mut input = native_frame_with_size(service, true, 3, size);
            input[21..29].copy_from_slice(&time.to_le_bytes());
            input[48..50].copy_from_slice(&(time as i16).to_le_bytes());
            frame.extend_from_slice(&input[16..]);
        }
        if log == 5 {
            frame.extend_from_slice(&[0xff, 0xff]);
        }
        let length = (frame.len() - 12) as u16;
        frame[10..12].copy_from_slice(&length.to_le_bytes());
        frame
    }

    fn heading(degrees: f64, ms: u64) -> Vec<u8> {
        let mut frame = native_frame_with_size(16, true, 3, 58);
        let report = &mut frame[20..];
        report[1..9].copy_from_slice(&(ms * 1_000_000).to_le_bytes());
        let z = ((degrees.to_radians() / 2.0).sin() * 32768.0).round() as i16;
        report[24..26].copy_from_slice(&z.to_le_bytes());
        report[48..50].copy_from_slice(&(-4096i16).to_le_bytes());
        report[54..58].copy_from_slice(&((ms / 5) as u32).to_le_bytes());
        frame
    }

    fn spatial_tracker() -> Tracker {
        let mut tracker = Tracker::default();
        tracker.refresh_services(Some(MotionService {
            id: 16,
            remote_hid: false,
        }));
        tracker.set_spatial(true);
        tracker.update(0, true, "9B47", |id, on, native| {
            (id, on, native) == (16, true, true)
        });
        tracker
    }

    impl Tracker {
        pub(crate) fn for_calibration_test(now: u64) -> Self {
            let mut tracker = spatial_tracker();
            let mut primary = Primary::default();
            primary.observe(&[4, 0, 4, 0, 8, 0, 1, 0, 0, 0]);
            tracker.set_primary(primary);
            tracker.receive(&heading(15., 100), now);
            tracker.receive(&heading(5., 120), now);
            tracker
        }
    }

    #[test]
    fn only_the_calibrating_client_can_advance_or_release_a_hold() {
        let mut t = Tracker::for_calibration_test(120);
        let mut owner = None;
        let mut other = None;
        t.calibrate("neutral", 120, &mut owner);
        for ms in (140..=1120).step_by(20) {
            t.receive(&heading(5., ms), ms);
        }
        for stage in ["neutral", "up", "cancel"] {
            t.calibrate(stage, 1120, &mut other);
            assert_eq!(other, None);
            assert_eq!(t.calibration(1120), (Some("neutral"), None));
        }
        t.calibrate("up", 1120, &mut owner);
        assert_eq!(t.calibration(1120), (Some("up"), None));
        let old = owner.unwrap();
        assert!(t.release_calibration(old));
        assert_eq!(t.calibration(1120), (Some("ready"), None));
        assert!(t.enabled && !t.manual);
        assert_eq!(t.pose_degrees(1120), Some([10, 0, 0]));
        t.calibrate("neutral", 1120, &mut other);
        assert!(!t.release_calibration(old));
        assert_eq!(t.calibration(1120), (Some("neutral"), None));
        assert!(t.release_calibration(other.unwrap()));
    }

    #[test]
    fn fresh_native_poses_reach_audio_before_the_graph_and_recenter_cannot_replay() {
        let mut t = spatial_tracker();
        assert!(t.receive(&heading(25., 100), 0).is_some());
        assert_eq!(t.orientation(0), None);
        assert!(t.receive(&heading(13., 110), 10).is_none());
        assert_eq!(t.pose_degrees(10), Some([12, 0, 0]));
        assert_eq!(t.pose_degrees(185), Some([6, 0, 0]));
        assert!(t.receive(&heading(13., 110), 220).is_none());
        assert_eq!(t.yaw_degrees(260), None);
        t.receive(&heading(15., 380), 280);
        t.receive(&heading(20., 400), 300);
        assert_eq!(t.pose_degrees(300), Some([-5, 0, 0]));
        t.recenter();
        t.receive(&heading(20., 400), 320);
        t.receive(&heading(10., 440), 340);
        assert_eq!(t.orientation(340), None);
        t.receive(&heading(7., 460), 360);
        assert_eq!(t.pose_degrees(360), Some([3, 0, 0]));
        t.update(361, false, "9B47", |_, _, _| true);
        assert_eq!(t.orientation(361), None);
    }

    #[test]
    fn manual_graph_and_spatial_playback_share_only_the_subscription() {
        let mut t = spatial_tracker();
        assert!(!t.manual);
        t.receive(&heading(25., 100), 100);
        let owner = t.request(true);
        t.receive(&heading(15., 120), 120);
        assert!(t.release(owner));
        assert!(!t.manual && t.enabled);
        assert_eq!(t.pose_degrees(120), Some([10, 0, 0]));
        let owner = t.request(true);
        t.set_spatial(false);
        t.update(140, true, "9B47", |_, _, _| {
            panic!("the graph still owns the stream")
        });
        assert!(t.receive(&heading(10., 140), 140).is_some());
        assert_eq!(t.orientation(140), None);
        t.set_spatial(true);
        t.receive(&heading(10., 160), 160);
        t.receive(&heading(20., 180), 180);
        assert_eq!(t.pose_degrees(180), Some([-10, 0, 0]));
        t.set_spatial(false);
        assert!(t.release(owner));
        assert!(!t.enabled);
        let mut stops = 0;
        t.update(200, true, "9B47", |_, on, _| {
            assert!(!on);
            stops += 1;
            true
        });
        assert_eq!(stops, 1);
    }

    #[test]
    fn playback_waits_for_a_descriptor_and_releases_a_graph_only_fallback() {
        let mut t = Tracker::default();
        t.set_spatial(true);
        t.update(0, true, "9B47", |_, _, _| panic!("unverified service"));
        let owner = t.request(true);
        let mut writes = Vec::new();
        t.update(10, true, "9B47", |service, on, native| {
            writes.push((service, on, native));
            true
        });
        t.release(owner);
        t.update(20, true, "9B47", |service, on, native| {
            writes.push((service, on, native));
            true
        });
        assert_eq!(writes, [(16, true, false), (16, false, false)]);
        assert!(t.enabled && !t.manual);
        assert!(t.orientation(20).is_none());
    }

    #[test]
    fn calibration_tracks_the_exact_role_and_cannot_span_a_primary_switch() {
        let mut t = spatial_tracker();
        let mut primary = Primary::default();
        t.receive(&heading(15., 100), 100);
        t.receive(&heading(5., 120), 120);
        assert_eq!(t.calibration(120), (None, None));
        let left = [4, 0, 4, 0, 8, 0, 1, 0, 0, 0];
        primary.observe(&left);
        t.set_primary(primary);
        t.receive(&heading(15., 140), 140);
        t.receive(&heading(5., 160), 160);
        assert_eq!(t.calibration(160), (Some("ready"), None));
        let mut old = None;
        t.calibrate("neutral", 160, &mut old);
        primary.observe(&left);
        t.set_primary(primary);
        assert_eq!(t.calibration(160), (Some("neutral"), None));
        // The entire swap can pass during one slow sensor control write.
        primary.observe(&[4, 0, 4, 0, 0x47, 0]);
        primary.observe(&left);
        t.set_primary(primary);
        assert_eq!(t.orientation(170), None);
        assert_eq!(t.calibration(170), (None, None));
        t.receive(&heading(15., 10), 180);
        t.receive(&heading(10., 30), 200);
        assert_eq!(t.pose_degrees(200), Some([5, 0, 0]));
        let mut current = None;
        t.calibrate("neutral", 200, &mut current);
        assert!(!t.release_calibration(old.unwrap()));
        assert_eq!(t.calibration(200), (Some("neutral"), None));
        t.disconnected();
        assert!(t.orientation(200).is_none());
    }

    #[test]
    fn packed_batches_choose_the_latest_valid_time_after_validating_the_whole_envelope() {
        let records = [
            (16, 56, 4),
            (17, 56, 9),
            (16, 58, 6),
            (16, 56, 5),
            (16, 56, 0),
            (16, 56, -1),
        ];
        for (log, expected) in [(1, 6), (3, 6), (5, 5)] {
            let mut frame = timed_motion(log, &records);
            let end = frame.len() - if log == 5 { 2 } else { 0 };
            frame[14..end].rotate_left(2); // Log type follows the records.
            let mut decoder = Decoder::default();
            let sample = decoder.feed(&frame, 16, true, false).unwrap();
            assert_eq!(sample.horizontal, expected);
            assert_eq!(
                decoder.last_report.unwrap().timestamp_ns,
                Some(expected as u64)
            );
            frame.insert(end, 0x1a);
            frame[10] += 1;
            assert_eq!(Decoder::default().feed(&frame, 16, true, false), None);
        }
        for frame in [
            timed_motion(3, &[(16, 56, 0), (16, 58, -1)]),
            timed_motion(7, &[(16, 56, 1), (16, 56, 2)]),
            timed_motion(7, &[(16, 58, 1)]),
        ] {
            assert_eq!(Decoder::default().feed(&frame, 16, true, false), None);
        }
    }

    fn buffer_frame(log: u8, time: i64, estimate: u16) -> Vec<u8> {
        let mut frame = timed_motion(3, &[(16, 56, time)]);
        frame[15] = log;
        frame.extend_from_slice(&estimate.to_le_bytes());
        frame[10] += 2;
        frame
    }

    #[test]
    fn timed_wx_estimates_require_the_current_native_service() {
        for (log, estimate) in [(5, 35), (7, 328)] {
            let mut frame = buffer_frame(log, 2, estimate);
            for split in 0..frame.len() {
                let mut decoder = Decoder::default();
                decoder.begin_chunk(&frame[..split], 10);
                assert!(decoder.feed(&frame[..split], 16, true, false).is_none());
                decoder.begin_chunk(&frame[split..], 20);
                assert!(decoder.feed(&frame[split..], 16, true, false).is_some());
                assert_eq!(decoder.buffer, Some((20, estimate)));
            }
            for (id, native, remote) in [(14, true, false), (16, false, false), (16, true, true)] {
                let mut decoder = Decoder::default();
                decoder.begin_chunk(&frame, 10);
                assert_eq!(decoder.feed(&frame, id, native, remote), None);
                assert_eq!(decoder.buffer, None);
                assert_eq!(decoder.short_reports, 0);
            }
            frame[21] = 0;
            assert_eq!(Decoder::default().feed(&frame, 16, true, false), None);
        }
    }

    #[test]
    fn feedback_needs_a_descriptor_and_keeps_only_timing() {
        let mut t = Tracker::default();
        assert!(!t.set_feedback(true));
        t.refresh_services(Some(MotionService { id: 7, remote_hid: true }));
        assert!(!t.set_feedback(true));
        t.update(0, true, "9B47", |_, _, _| panic!("unverified service"));
        t.refresh_services(Some(MotionService { id: 16, remote_hid: false }));
        assert!(t.set_feedback(true));
        assert!(!t.set_feedback(true));
        let mut writes = vec![];
        t.update(1, true, "9B47", |s, on, native| {
            writes.push((s, on, native));
            true
        });
        assert!(t.enabled && !t.manual && !t.spatial);
        assert!(t.receive(&buffer_frame(5, 200, 21), 40).is_none());
        assert!(t.receive(&buffer_frame(5, 200, 120), 41).is_none());
        assert_eq!(t.buffer_reading(), Some((40, 21)));
        assert!(t.latest_report.is_none() && t.decoder.last_report.is_none());
        assert!(t.orientation(40).is_none());
        assert_eq!(t.buffer_counts(), [1, 0, 0, 1, 0]);
        assert!(t.set_feedback(false));
        assert!(!t.enabled);
        assert_eq!(t.buffer_reading(), None);
        t.update(50, true, "9B47", |s, on, native| {
            writes.push((s, on, native));
            true
        });
        assert_eq!(writes, [(16, true, true), (16, false, true)]);
        assert_eq!(t.state, "idle");
    }

    #[test]
    fn feedback_shares_the_native_service_without_disturbing_either_pose_owner() {
        let mut t = spatial_tracker();
        t.receive(&heading(25., 100), 100);
        assert!(t.set_feedback(true));
        t.receive(&heading(15., 120), 120);
        assert_eq!(t.pose_degrees(120), Some([10, 0, 0]));
        let owner = t.request(true);
        assert!(t.set_feedback(false));
        t.set_spatial(false);
        t.update(130, true, "9B47", |_, _, _| panic!("manual owner"));
        assert!(t.receive(&buffer_frame(5, 300_000_000, 28), 150).is_some());
        assert!(t.latest_report.is_some());
        assert!(t.set_feedback(true));
        assert!(t.release(owner));
        assert!(t.latest_report.is_none());
        assert_eq!(t.buffer_reading(), Some((150, 28)));
        t.update(160, true, "9B47", |_, _, _| panic!("feedback owner"));
        t.disconnected();
        assert!(!t.enabled && !t.feedback);
        assert_eq!(t.buffer_reading(), None);
        t.update(200, true, "9B47", |_, _, _| panic!("unowned"));
    }

    #[test]
    fn unusable_motion_cannot_renew_automatic_feedback_forever() {
        for ms in [0, 501, u16::MAX] {
            assert_feedback_times_out(ms);
        }
    }

    fn assert_feedback_times_out(ms: u16) {
        let mut t = Tracker::default();
        t.refresh_services(Some(MotionService { id: 16, remote_hid: false }));
        t.set_feedback(true);
        t.update(0, true, "9B47", |_, on, _| on);
        for i in 1..=5 {
            t.receive(&buffer_frame(5, i, ms), i as u64 * 999);
        }
        let mut stopped = false;
        t.update(5000, true, "9B47", |_, on, _| { stopped = !on; true });
        assert!(stopped);
        assert!(!t.set_feedback(true));
        t.update(6000, true, "9B47", |_, _, _| panic!("unbounded retry"));
        t.request(true);
        t.update(6100, true, "9B47", |_, on, _| on);
        assert!(t.receive(&heading(0., 10), 6200).is_some());
    }

    #[test]
    fn buffer_readings_follow_device_time_even_when_graph_updates_are_throttled() {
        let mut tracker = spatial_tracker();
        let mut batch = buffer_frame(5, 40, 100);
        batch.extend_from_slice(&buffer_frame(7, 39, 20));
        tracker.receive(&batch, 10);
        assert_eq!(tracker.buffer_reading(), Some((10, 100)));
        tracker.receive(&buffer_frame(7, 40, 0), 11);
        assert_eq!(tracker.buffer_reading(), Some((10, 100)));
        assert!(tracker.receive(&buffer_frame(5, 41, 100), 12).is_none());
        assert_eq!(tracker.buffer_reading(), Some((12, 100)));
        tracker.receive(&buffer_frame(7, 42, 0), 13);
        assert_eq!(tracker.buffer_reading(), Some((13, 0)));
        tracker.receive(&buffer_frame(5, 43, u16::MAX), 14);
        assert_eq!(tracker.buffer_reading(), None);
        tracker.receive(&buffer_frame(7, 44, 80), 15);
        tracker.receive(&timed_motion(3, &[(16, 58, 45)]), 16);
        assert_eq!(tracker.buffer_reading(), Some((15, 80)));
        assert_eq!(tracker.buffer_counts(), [5, 1, 1, 2, 1]);
    }

    #[test]
    fn coalesced_motion_neither_erases_nor_refreshes_the_buffer_estimate() {
        let mut tracker = spatial_tracker();
        let mut batch = timed_motion(5, &[(16, 56, 1), (16, 56, 2)]);
        let end = batch.len();
        batch[end - 2..].copy_from_slice(&35u16.to_le_bytes());
        batch.extend_from_slice(&timed_motion(1, &[(16, 58, 3)]));
        tracker.receive(&batch, 10);
        assert_eq!(tracker.latest_report.unwrap().timestamp_ns, Some(3));
        assert_eq!(tracker.buffer_reading(), Some((10, 35)));
        tracker.receive(&timed_motion(3, &[(16, 58, 4)]), 120);
        tracker.receive(&buffer_frame(7, 4, u16::MAX), 121);
        assert_eq!(tracker.buffer_reading(), Some((10, 35)));
        assert_eq!(tracker.buffer_counts(), [1, 0, 2, 1, 2]);
        tracker.receive(&buffer_frame(5, 5, u16::MAX), 122);
        assert_eq!(tracker.buffer_reading(), None);
        tracker.disconnected();
        assert_eq!(tracker.buffer_counts(), [2, 1, 2, 1, 2]);
    }

    #[test]
    fn long_packed_count_follows_only_the_accepted_native_record() {
        let mut tracker = spatial_tracker();
        tracker.receive(&native_frame_with_size(16, false, 3, 58), 10);
        tracker.receive(&timed_motion(1, &[(16, 58, 1), (16, 56, 2)]), 20);
        tracker.receive(&timed_motion(3, &[(16, 58, 2)]), 30);
        tracker.receive(&timed_motion(1, &[(17, 58, 3)]), 40);
        assert_eq!(tracker.buffer_counts(), [0, 0, 2, 1, 0]);
        tracker.receive(&timed_motion(3, &[(16, 58, 4), (16, 56, 3)]), 50);
        assert_eq!(tracker.buffer_counts(), [0, 0, 3, 1, 1]);
        assert_eq!(tracker.buffer_reading(), None);
    }

    #[test]
    fn idle_sensor_polls_do_not_invalidate_playback_clock_observations() {
        let mut tracker = Tracker::default();
        let epoch = tracker.buffer_epoch;
        for i in 0..=60 {
            tracker.update(i * 100, true, "9B47", |_, _, _| {
                panic!("unrequested motion")
            });
        }
        assert_eq!(tracker.buffer_epoch, epoch);
    }

    #[test]
    fn buffer_readings_cannot_span_a_primary_or_stream_change() {
        let mut tracker = spatial_tracker();
        let packet = buffer_frame(5, 10, 75);
        let mut primary = Primary::default();
        primary.observe(&[4, 0, 4, 0, 8, 0, 1, 0, 0, 0]);
        tracker.receive(&packet, 20);
        assert_eq!(tracker.buffer_reading(), Some((20, 75)));
        let epoch = tracker.buffer_epoch;
        tracker.set_primary(primary);
        assert_ne!(tracker.buffer_epoch, epoch);
        assert_eq!(tracker.buffer_reading(), None);
        tracker.receive(&packet, 30);
        assert_eq!(tracker.buffer_reading(), Some((30, 75)));
        tracker.refresh_services(None);
        assert_eq!(tracker.buffer_reading(), None);
    }

    #[test]
    fn expired_or_interrupted_fragments_cannot_repopulate_the_live_pose() {
        let mut tracker = Tracker::default();
        tracker.refresh_services(Some(MotionService {
            id: 16,
            remote_hid: false,
        }));
        tracker.request(true);
        tracker.update(0, true, "9B47", |_, _, _| true);
        let partial = timed_motion(3, &[(16, 58, 40)]);
        assert!(tracker.receive(&partial[..50], 1).is_none());
        assert!(tracker.receive(&partial[50..], 102).is_none());
        assert!(tracker.receive(&partial[..50], 103).is_none());
        let current = timed_motion(3, &[(16, 58, 50)]);
        assert_eq!(tracker.receive(&current, 104).unwrap().horizontal, 50);
        assert!(tracker.receive(&partial, 205).is_none());
        let next = timed_motion(3, &[(16, 58, 60)]);
        assert!(tracker.receive(&next[..50], 206).is_none());
        assert_eq!(tracker.receive(&next[50..], 306).unwrap().horizontal, 60);
    }

    #[test]
    fn interrupted_legacy_frames_cannot_splice_an_old_graph_sample() {
        let mut tracker = Tracker::default();
        tracker.request(true);
        tracker.update(0, true, "7E93", |_, _, _| true);
        let old = frame(14, 100, -200);
        assert!(tracker.receive(&old[..64], 1).is_none());
        assert!(tracker.receive(&old[64..], 102).is_none());
        assert!(tracker.receive(&old[..64], 103).is_none());
        let fresh = frame(14, 20, -40);
        assert_eq!(tracker.receive(&fresh, 104).unwrap().horizontal, 20);
    }

    #[test]
    fn replays_do_not_extend_the_watchdog_and_a_new_stream_gets_a_new_clock() {
        let mut tracker = Tracker::default();
        let service = Some(MotionService {
            id: 16,
            remote_hid: false,
        });
        tracker.refresh_services(service);
        tracker.request(true);
        tracker.update(0, true, "9B47", |_, _, _| true);
        let packet = |time| timed_motion(3, &[(16, 58, time)]);
        let mut batch = packet(40);
        batch.extend_from_slice(&packet(32));
        assert_eq!(tracker.receive(&batch, 1).unwrap().horizontal, 40);
        for (now, time) in [(21, 40), (41, 39), (61, 0), (4999, 40)] {
            assert!(tracker.receive(&packet(time), now).is_none());
        }
        assert_eq!(tracker.latest_report.unwrap().timestamp_ns, Some(40));
        tracker.update(5001, true, "9B47", |_, on, _| {
            assert!(!on);
            false
        });
        assert!(tracker.stop_pending);
        assert!(tracker.latest_report.is_none());
        tracker.update(5501, true, "9B47", |_, _, _| true);
        assert_eq!(tracker.state, "error");
        tracker.request(true);
        tracker.update(5502, true, "9B47", |_, _, _| true);
        assert!(tracker.receive(&packet(2), 5503).is_some());
        tracker.refresh_services(service);
        tracker.update(5504, true, "9B47", |_, _, _| true);
        assert!(tracker.receive(&packet(1), 5505).is_some());
    }

    #[test]
    fn native_packed_and_command_envelopes_use_the_same_report_offsets() {
        let expected = Some(Sample {
            horizontal: -2345,
            vertical: 3456,
        });
        for frame in [
            native_frame(16, true, 5),
            native_frame(16, true, 1),
            native_frame(16, true, 3),
            native_frame_with_size(16, true, 1, 58),
            native_frame_with_size(16, true, 3, 58),
            native_frame(16, false, 1),
            native_frame(16, false, 3),
        ] {
            for split in 0..frame.len() {
                let mut decoder = Decoder::default();
                assert_eq!(decoder.feed(&frame[..split], 16, true, false), None);
                assert_eq!(decoder.feed(&frame[split..], 16, true, false), expected);
            }
            assert_eq!(Decoder::default().feed(&frame, 14, true, false), None);
            assert_eq!(Decoder::default().feed(&frame, 16, false, false), None);
        }
        let frame = native_frame(16, true, 5);
        let mut bad_trailer = frame.clone();
        *bad_trailer.last_mut().unwrap() = 0;
        assert_eq!(Decoder::default().feed(&bad_trailer, 16, true, false), None);
        let mut missing_trailer = frame[..frame.len() - 2].to_vec();
        missing_trailer[10] -= 2;
        assert_eq!(
            Decoder::default().feed(&missing_trailer, 16, true, false),
            None
        );
        let mut wrong_report = native_frame(16, false, 1);
        wrong_report[22] = 2;
        assert_eq!(
            Decoder::default().feed(&wrong_report, 16, true, false),
            None
        );
    }

    #[test]
    fn windows_packed_motion_rejects_other_sizes_logs_and_service_prefixes() {
        for size in [55, 57, 59, 60] {
            let frame = native_frame_with_size(16, true, 1, size);
            assert_eq!(Decoder::default().feed(&frame, 16, true, false), None);
        }
        for log in [0, 2, 4, 5, 7] {
            let frame = native_frame_with_size(16, true, log, 58);
            assert_eq!(Decoder::default().feed(&frame, 16, true, false), None);
        }
        let mut frame = native_frame_with_size(16, true, 1, 58);
        frame[19] = 1; // High byte of the little-endian service ID.
        assert_eq!(Decoder::default().feed(&frame, 16, true, false), None);
        for log in [1, 3] {
            let mut frame = native_frame_with_size(16, true, log, 58);
            frame.extend_from_slice(&[0xff, 0xff]);
            frame[10] += 2;
            assert_eq!(Decoder::default().feed(&frame, 16, true, false), None);
        }
    }

    #[test]
    fn captured_native_control_order_restores_fifo_and_always_attempts_interval_stop() {
        let mut sequence = 0;
        let mut writes = Vec::new();
        let refresh = PendingMotion::default();
        for on in [true, false] {
            assert!(control(
                || {
                    sequence += 1;
                    sequence
                },
                16,
                on,
                true,
                &refresh,
                |p| {
                    writes.push(p.to_vec());
                    true
                }
            ));
        }
        assert_eq!(
            writes.iter().map(|p| &p[p.len() - 5..]).collect::<Vec<_>>(),
            [
                &[4, 1, 0, 0, 0][..],
                &[1, 0x20, 0x4e, 0, 0],
                &[4, 10, 0, 0, 0],
                &[1, 0, 0, 0, 0],
            ]
        );
        writes.clear();
        assert!(!control(
            || 5,
            16,
            false,
            true,
            &refresh,
            |p| {
                writes.push(p.to_vec());
                false
            }
        ));
        assert_eq!(writes.len(), 2);
        assert_eq!(&writes[1][writes[1].len() - 5..], &[1, 0, 0, 0, 0]);
    }

    #[test]
    fn handoff_restarts_only_enabled_streams_and_preserves_owner_and_stop_cleanup() {
        let mut tracker = Tracker::default();
        let owner = tracker.request(true);
        tracker.update(0, true, "9A348", |_, _, _| true);
        tracker.refresh_services(Some(MotionService {
            id: 27,
            remote_hid: false,
        }));
        let mut writes = Vec::new();
        tracker.update(1, true, "9A348", |s, on, native| {
            writes.push((s, on, native));
            true
        });
        assert_eq!(writes, [(27, true, true)]);
        assert!(tracker.receive(&native_frame(27, true, 5), 2).is_some());
        assert!(tracker.receive(&native_frame(27, true, 5), 21).is_none());
        assert!(tracker.receive(&native_frame(27, true, 5), 22).is_some());
        assert!(tracker.release(owner));
        tracker.refresh_services(Some(MotionService {
            id: 27,
            remote_hid: false,
        }));
        tracker.update(23, true, "9A348", |s, on, native| {
            assert_eq!((s, on, native), (27, false, true));
            false
        });
        tracker.refresh_services(Some(MotionService {
            id: 27,
            remote_hid: false,
        }));
        tracker.update(24, true, "9A348", |_, _, _| {
            panic!("must keep bounded stop backoff")
        });
        tracker.update(523, true, "9A348", |s, on, native| {
            assert_eq!((s, on, native), (27, false, true));
            true
        });
        assert!(!tracker.enabled);
        assert_eq!(tracker.state, "idle");
    }

    #[test]
    fn refresh_during_native_start_blocks_remaining_writes_and_stale_cleanup() {
        for resume in [false, true] {
            let mut tracker = Tracker::default();
            let refresh = PendingMotion::default();
            tracker.refresh_services(Some(MotionService {
                id: 16,
                remote_hid: false,
            }));
            tracker.request(true);
            let mut writes = Vec::new();
            tracker.update(0, true, "9A348", |service, on, native| {
                control(
                    || 1,
                    service,
                    on,
                    native,
                    &refresh,
                    |packet| {
                        writes.push((service, on, packet.to_vec()));
                        refresh.publish(MotionSources {
                            service: Some(MotionService { id: 20, remote_hid: false }),
                            ..Default::default()
                        });
                        true
                    },
                )
            });
            assert_eq!(writes.len(), 1); // FIFO only; no old interval or failure cleanup.
            assert_eq!((writes[0].0, writes[0].1), (16, true));
            assert!(tracker.stop_pending);

            tracker.refresh_sources(refresh.take().unwrap());
            if !resume {
                tracker.request(false); // Session-close cleanup after the queued remap.
            }
            tracker.update(1, true, "9A348", |service, on, native| {
                control(
                    || 2,
                    service,
                    on,
                    native,
                    &refresh,
                    |packet| {
                        writes.push((service, on, packet.to_vec()));
                        true
                    },
                )
            });
            assert_eq!(writes.len(), if resume { 3 } else { 1 });
            assert!(writes[1..].iter().all(|w| (w.0, w.1) == (20, true)));
            assert!(!tracker.stop_pending && tracker.error.is_none());
        }
    }

    #[test]
    fn native_remap_retires_the_old_address_but_same_address_refresh_stops_it() {
        let mut tracker = Tracker::default();
        tracker.refresh_services(Some(MotionService {
            id: 16,
            remote_hid: false,
        }));
        tracker.request(true);
        tracker.update(0, true, "9A348", |_, _, _| true);
        assert!(tracker.receive(&native_frame(16, true, 5), 1).is_some());

        tracker.refresh_services(Some(MotionService {
            id: 20,
            remote_hid: false,
        }));
        let mut writes = Vec::new();
        tracker.update(2, true, "9A348", |s, on, native| {
            writes.push((s, on, native));
            true
        });
        assert_eq!(writes, [(20, true, true)]);
        assert!(tracker.receive(&native_frame(16, true, 5), 3).is_none());
        assert!(tracker.receive(&native_frame(20, true, 5), 3).is_some());

        writes.clear();
        tracker.refresh_services(Some(MotionService {
            id: 20,
            remote_hid: false,
        }));
        tracker.update(4, true, "9A348", |s, on, native| {
            writes.push((s, on, native));
            true
        });
        assert_eq!(writes, [(20, false, true), (20, true, true)]);
    }

    #[test]
    fn incomplete_discovery_cannot_stop_or_restart_a_stale_address() {
        let mut tracker = Tracker::default();
        tracker.refresh_services(Some(MotionService {
            id: 16,
            remote_hid: false,
        }));
        tracker.request(true);
        tracker.update(0, true, "9A348", |_, _, _| true);
        tracker.request(false);
        tracker.update(1, true, "9A348", |_, _, _| false);
        assert!(tracker.stop_pending);

        tracker.refresh_services(None);
        tracker.update(501, true, "9A348", |_, _, _| panic!("stale stop"));
        assert!(!tracker.stop_pending);
        tracker.request(true);
        tracker.refresh_services(None);
        tracker.update(502, true, "9A348", |_, _, _| panic!("guessed start"));
        assert!(tracker.receive(&native_frame(16, true, 5), 503).is_none());
        tracker.refresh_services(Some(MotionService {
            id: 27,
            remote_hid: false,
        }));
        tracker.update(504, true, "9A348", |s, on, native| {
            assert_eq!((s, on, native), (27, true, true));
            true
        });

        tracker.refresh_services(None);
        tracker.disconnected();
        tracker.request(true);
        tracker.update(505, true, "9A348", |s, on, native| {
            assert_eq!((s, on, native), (16, true, false));
            true
        });
    }

    #[test]
    fn legacy_motion_keeps_firmware_fallback_without_a_known_motion_descriptor() {
        let mut tracker = Tracker::default();
        tracker.refresh_services(None);
        tracker.request(true);
        let mut writes = Vec::new();
        tracker.update(0, true, "7E93", |s, on, native| {
            writes.push((s, on, native));
            true
        });
        assert_eq!(writes, [(14, true, false)]);
        assert!(tracker.receive(&frame(14, 100, -200), 1).is_some());

        writes.clear();
        tracker.refresh_services(None);
        tracker.update(2, true, "7E93", |s, on, native| {
            writes.push((s, on, native));
            true
        });
        assert_eq!(writes, [(14, false, false), (14, true, false)]);
        assert!(tracker.receive(&frame(14, 100, -200), 3).is_some());
    }

    #[test]
    fn retired_fallback_never_receives_stop_or_a_retry_on_the_same_connection() {
        let mut tracker = Tracker::default();
        tracker.request(true);
        tracker.update(0, true, "9B47", |id, on, native| (id, on, native) == (16, true, false));
        assert!(tracker.receive(&frame(16, 5, 6), 1).is_some());

        let mut discovery = crate::rtbuddy::Discovery::default();
        let mut withdrawal = PREFIX.to_vec();
        withdrawal.extend_from_slice(&[8, 0, 8, 1, 16, 3, 50, 2, 8, 16]);
        assert!(discovery.feed(&withdrawal));
        let refresh = PendingMotion::default();
        refresh.publish(discovery.motion_sources());
        let sources = refresh.take().unwrap();
        assert!(sources.allows_legacy(14) && !sources.allows_legacy(16));
        tracker.refresh_sources(sources);
        for enabled in [true, false, true] {
            tracker.request(enabled);
            tracker.update(100, true, "9B47", |_, _, _| panic!("retired service"));
            assert!(tracker.receive(&frame(16, 5, 6), 101).is_none());
        }
        tracker.disconnected();
        tracker.request(true);
        tracker.update(200, true, "9B47", |id, on, native| (id, on, native) == (16, true, false));
        assert!(tracker.receive(&frame(16, 5, 6), 201).is_some());
    }

    #[test]
    fn commands_match_android_sensor_settings_and_public_firmware_selection() {
        assert_eq!(service("9A348"), Some(16));
        assert_eq!(service("8B34"), Some(16));
        assert_eq!(service("7E93"), Some(14));
        assert_eq!(service(""), None);
        assert_eq!(service("unknown"), None);
        assert_eq!(service("6619472"), None);
        assert_eq!(service("6F21"), Some(14));
        assert_eq!(
            &command(1, 16, true)[10..],
            &[15, 0, 8, 1, 0x42, 11, 8, 16, 0x10, 2, 0x1a, 5, 1, 0x40, 0x9c, 0, 0]
        );
        assert_eq!(
            &command(1, 14, false)[10..],
            &[15, 0, 8, 1, 0x42, 11, 8, 14, 0x10, 2, 0x1a, 5, 1, 0, 0, 0, 0]
        );
        assert_eq!(&command(128, 16, true)[10..15], &[16, 0, 8, 0x80, 1]);
    }

    #[test]
    fn signed_axes_decode_across_every_fragment_boundary_and_batched_frames() {
        for service in [14, 16] {
            let frame = frame(service, -32768, 32767);
            let expected = Sample {
                horizontal: -32768,
                vertical: 32767,
            };
            for split in 0..frame.len() {
                let mut decoder = Decoder::default();
                assert_eq!(decoder.feed(&frame[..split], service, false, false), None);
                assert_eq!(
                    decoder.feed(&frame[split..], service, false, false),
                    Some(expected)
                );
            }
            let mut batch = frame;
            batch.extend_from_slice(&super::tests::frame(service, 123, -456));
            assert_eq!(
                Decoder::default().feed(&batch, service, false, false),
                Some(Sample {
                    horizontal: 123,
                    vertical: -456
                })
            );
        }
    }

    #[test]
    fn only_live_exact_motion_records_are_accepted() {
        let good = frame(16, 123, -456);
        assert_eq!(Decoder::default().feed(&good, 14, false, false), None);
        for (offset, byte) in [
            (0, 0),
            (4, 0x58),
            (8, 0),
            (15, 2),
            (16, 0x42),
            (19, 19),
            (21, 57),
        ] {
            let mut bad = good.clone();
            bad[offset] = byte;
            assert_eq!(
                Decoder::default().feed(&bad, 16, false, false),
                None,
                "offset {offset}"
            );
        }
        let mut duplicate = good[12..].to_vec();
        duplicate.extend_from_slice(&[0x10, 1]);
        assert_eq!(parse(&duplicate, 16, false), None);
        let mut overflow = vec![0x80; 10];
        overflow.push(2);
        assert!(fields(&overflow).is_none());
        assert!(fields(&[8, 0].repeat(97)).is_none());
        let mut oversized = PREFIX.to_vec();
        oversized.extend_from_slice(&[0xff, 0xff]);
        oversized.extend_from_slice(&good);
        assert!(Decoder::default()
            .feed(&oversized, 16, false, false)
            .is_some());
    }

    #[test]
    fn start_timeout_stops_once_and_requires_an_explicit_retry() {
        let mut tracker = Tracker::default();
        let mut writes = Vec::new();
        tracker.request(true);
        tracker.update(0, true, "9A348", |s, on, _| {
            writes.push((s, on));
            true
        });
        tracker.update(4999, true, "9A348", |s, on, _| {
            writes.push((s, on));
            true
        });
        assert_eq!(tracker.state, "starting");
        tracker.update(5000, true, "9A348", |s, on, _| {
            writes.push((s, on));
            true
        });
        for now in [10_000, 20_000] {
            tracker.update(now, true, "9A348", |s, on, _| {
                writes.push((s, on));
                true
            });
        }
        assert_eq!(writes, [(16, true), (16, false)]);
        assert_eq!(tracker.state, "error");
        assert!(tracker.receive(&frame(16, 1, 2), 20_000).is_none());
        tracker.request(true);
        tracker.update(21_000, true, "9A348", |s, on, _| {
            writes.push((s, on));
            true
        });
        assert_eq!(writes.last(), Some(&(16, true)));
    }

    #[test]
    fn movement_is_rate_limited_and_ear_removal_suspends_then_resumes() {
        let mut tracker = Tracker::default();
        tracker.request(true);
        tracker.update(0, true, "9A348", |_, _, _| true);
        let sample = frame(16, 100, -200);
        assert!(tracker.receive(&sample, 1).is_some());
        assert_eq!(tracker.state, "streaming");
        assert!(tracker.receive(&sample, 40).is_none());
        assert!(tracker.receive(&sample, 41).is_some());
        let mut writes = Vec::new();
        tracker.update(42, false, "9A348", |s, on, _| {
            writes.push((s, on));
            true
        });
        assert_eq!(tracker.state, "waiting_for_ear");
        assert!(tracker.enabled);
        assert!(tracker.receive(&sample, 43).is_none());
        tracker.update(50_000, false, "9A348", |s, on, _| {
            writes.push((s, on));
            true
        });
        tracker.update(50_040, true, "9A348", |s, on, _| {
            writes.push((s, on));
            true
        });
        assert_eq!(writes, [(16, false), (16, true)]);
        assert!(tracker.receive(&sample, 50_041).is_some());
        tracker.request(false);
        assert!(tracker.receive(&sample, 50_100).is_none());
        tracker.update(50_100, true, "9A348", |s, on, _| {
            writes.push((s, on));
            true
        });
        assert_eq!(writes.last(), Some(&(16, false)));
    }

    #[test]
    fn old_client_disconnect_cannot_stop_new_owner_and_session_end_never_rearms() {
        let mut tracker = Tracker::default();
        let old = tracker.request(true);
        let current = tracker.request(true);
        assert!(!tracker.release(old));
        assert!(tracker.enabled);
        assert!(tracker.release(current));
        assert!(!tracker.enabled);
        tracker.request(true);
        tracker.update(0, true, "9A348", |_, _, _| true);
        tracker.disconnected();
        tracker.update(1000, true, "9A348", |_, _, _| panic!("must not restart"));
        assert!(!tracker.enabled);
        assert_eq!(tracker.state, "idle");
    }

    #[test]
    fn failed_start_and_missing_firmware_never_retry_unboundedly() {
        let mut tracker = Tracker::default();
        tracker.request(true);
        let mut writes = 0;
        tracker.update(0, true, "9A348", |_, _, _| {
            writes += 1;
            false
        });
        tracker.update(10_000, true, "9A348", |_, _, _| {
            writes += 1;
            false
        });
        assert_eq!(writes, 3); // One start and at most two stop attempts.
        assert_eq!(tracker.state, "error");
        tracker.disconnected();
        tracker.request(true);
        tracker.update(0, true, "", |_, _, _| panic!("unknown service"));
        tracker.update(5000, true, "", |_, _, _| panic!("unknown service"));
        assert_eq!(tracker.state, "error");
    }

    #[test]
    fn failed_stop_keeps_cleanup_obligation_and_retries_only_once_without_a_new_request() {
        let mut tracker = Tracker::default();
        tracker.request(true);
        tracker.update(0, true, "9A348", |_, _, _| true);
        tracker.request(false);
        let mut writes = 0;
        for now in [1, 100, 500, 501, 1000, 10_000] {
            tracker.update(now, true, "9A348", |service, on, _| {
                assert_eq!((service, on), (16, false));
                writes += 1;
                false
            });
            assert_eq!(tracker.state, "error");
            assert_eq!(tracker.active_service, Some(16));
            assert!(tracker.stop_pending);
        }
        assert_eq!(writes, 2);
        tracker.request(false);
        assert_eq!(tracker.state, "error");
        assert!(tracker.error.is_some());
        tracker.update(10_001, true, "9A348", |service, on, _| {
            assert_eq!((service, on), (16, false));
            true
        });
        assert_eq!(tracker.active_service, None);
        assert_eq!(tracker.state, "idle");
        assert!(tracker.error.is_none());
    }

    #[test]
    fn successful_stop_retry_does_not_restart_a_timed_out_stream() {
        let mut tracker = Tracker::default();
        tracker.request(true);
        tracker.update(0, true, "9A348", |_, _, _| true);
        tracker.update(5000, true, "9A348", |_, _, _| false);
        assert!(tracker.stop_pending);
        tracker.update(5500, true, "9A348", |_, on, _| {
            assert!(!on);
            true
        });
        assert!(!tracker.stop_pending);
        assert!(tracker.error.is_some());
        tracker.update(20_000, true, "9A348", |_, _, _| panic!("must not restart"));
    }
}
