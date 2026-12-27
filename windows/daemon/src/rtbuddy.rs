//! Bounded RTBuddy framing and device-supplied sensor descriptions.

#[path = "remote_hid.rs"]
pub mod remote_hid;

pub const PREFIX: [u8; 10] = [4, 0, 4, 0, 0x17, 0, 0, 0, 0x10, 0];
const MAX_PAYLOAD: usize = 16 * 1024;

#[derive(Clone, Copy, Debug)]
pub enum Value<'a> {
    Number(u64),
    Bytes(&'a [u8]),
    Other,
}

fn varint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut value = 0;
    for shift in (0..=63).step_by(7) {
        let byte = *data.get(*pos)?;
        *pos += 1;
        if shift == 63 && byte > 1 {
            return None;
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

pub fn fields(data: &[u8]) -> Option<Vec<(u64, Value<'_>)>> {
    if data.len() > MAX_PAYLOAD {
        return None;
    }
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < data.len() {
        if out.len() == 96 {
            return None;
        }
        let key = varint(data, &mut pos)?;
        if key >> 3 == 0 || key >> 3 > 4096 {
            return None;
        }
        let value = match key & 7 {
            0 => Value::Number(varint(data, &mut pos)?),
            2 => {
                let length = usize::try_from(varint(data, &mut pos)?).ok()?;
                let end = pos.checked_add(length)?;
                let bytes = data.get(pos..end)?;
                pos = end;
                Value::Bytes(bytes)
            }
            wire @ (1 | 5) => {
                pos = pos.checked_add(if wire == 1 { 8 } else { 4 })?;
                if pos > data.len() {
                    return None;
                }
                Value::Other
            }
            _ => return None,
        };
        out.push((key >> 3, value));
    }
    Some(out)
}

pub fn unique<'a>(fields: &[(u64, Value<'a>)], id: u64) -> Option<Value<'a>> {
    let mut matches = fields.iter().filter(|(number, _)| *number == id);
    let value = matches.next()?.1;
    matches.next().is_none().then_some(value)
}

pub struct SensorFields<'a> {
    pub top: Vec<(u64, Value<'a>)>,
    /// An explicit u16::MAX withdraws a reading. Other reports can omit the trailer.
    pub buffer_ms: Option<u16>,
}

// 9B47 appends one estimate after a single short report or a log-5 pair.
// The trailer can itself look like a protobuf field, so check the entire layout.
fn timed_wx_body(body: &[u8]) -> bool {
    let [16, log, records @ ..] = body else {
        return false;
    };
    if !matches!((*log, records.len()), (5 | 7, 60) | (5, 120)) {
        return false;
    }
    let mut previous = 0;
    for record in records.chunks_exact(60) {
        if !matches!(record, [0x1a, 58, 1..=127, 0, 1, ..]) || record[2] != records[2] {
            return false;
        }
        let timestamp = i64::from_le_bytes(record[5..13].try_into().unwrap());
        if timestamp <= previous {
            return false;
        }
        previous = timestamp;
    }
    true
}

pub fn sensor_fields(payload: &[u8]) -> Option<SensorFields<'_>> {
    if matches!(payload.len(), 64..=67 | 124..=127) {
        let mut start = 0;
        if payload[0] == 8 {
            start = 1;
            varint(payload, &mut start)?;
        }
        let (body, tail) = payload.split_last_chunk::<2>()?;
        if timed_wx_body(&body[start..]) {
            return Some(SensorFields {
                top: fields(body)?,
                buffer_ms: Some(u16::from_le_bytes(*tail)),
            });
        }
    }
    let top = if let Some(parsed) = fields(payload) {
        (!matches!(unique(&parsed, 2), Some(Value::Number(5)))).then_some(parsed)?
    } else {
        // Other log-5 envelopes support only the unavailable marker.
        let body = payload.strip_suffix(&[0xff, 0xff])?;
        let parsed = fields(body)?;
        matches!(unique(&parsed, 2), Some(Value::Number(5))).then_some(parsed)?
    };
    Some(SensorFields {
        top,
        buffer_ms: None,
    })
}

#[derive(Default)]
pub struct Frames {
    carry: Vec<u8>,
}

impl Frames {
    pub fn reset(&mut self) {
        self.carry.clear();
    }

    pub fn feed(&mut self, chunk: &[u8], mut visit: impl FnMut(&[u8])) {
        self.feed_prefix(chunk, &PREFIX, &mut visit);
    }

    pub fn feed_prefix(&mut self, chunk: &[u8], prefix: &[u8; 10], mut visit: impl FnMut(&[u8])) {
        if chunk.len() > MAX_PAYLOAD || self.carry.len() + chunk.len() > 2 * MAX_PAYLOAD {
            self.reset();
            return;
        }
        self.carry.extend_from_slice(chunk);
        let mut consumed = 0;
        while self.carry.len() - consumed >= prefix.len() {
            if !self.carry[consumed..].starts_with(&prefix[..6]) {
                consumed += 1;
                continue;
            }
            if self.carry.len() - consumed < 12 {
                break;
            }
            let size = usize::from(u16::from_le_bytes([
                self.carry[consumed + 10],
                self.carry[consumed + 11],
            ]));
            if size
                > if self.carry[consumed + 6..consumed + 10] == remote_hid::PREFIX[6..] {
                    4096
                } else {
                    MAX_PAYLOAD
                }
            {
                consumed += 6;
                continue;
            }
            let end = consumed + 12 + size;
            if end > self.carry.len() {
                break;
            }
            if self.carry[consumed..].starts_with(prefix) {
                visit(&self.carry[consumed + 12..end]);
            }
            consumed = end;
        }
        self.carry.drain(..consumed);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MotionService {
    pub id: u8,
    pub remote_hid: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MotionSources {
    pub service: Option<MotionService>,
    pub retired_14: bool,
    pub retired_16: bool,
}

impl MotionSources {
    pub fn allows_legacy(self, id: u8) -> bool {
        (id == 14 && !self.retired_14) || (id == 16 && !self.retired_16)
    }
}

#[derive(Default)]
pub struct PendingMotion(std::sync::atomic::AtomicU16);

impl PendingMotion {
    pub fn publish(&self, motion: MotionSources) {
        // A busy control worker can miss an intermediate binding. Keep the
        // socket's fallback exclusions in the same atomic update as its service.
        self.0.store(
            motion.service.map_or(128, |s| {
                u16::from(s.id) | if s.remote_hid { 256 } else { 0 }
            }) | (u16::from(motion.retired_14) << 9)
                | (u16::from(motion.retired_16) << 10),
            std::sync::atomic::Ordering::Release,
        );
    }

    pub fn take(&self) -> Option<MotionSources> {
        let id = self.0.swap(0, std::sync::atomic::Ordering::AcqRel);
        (id != 0).then_some(MotionSources {
            service: (id & 128 == 0).then_some(MotionService {
                id: (id & 127) as u8,
                remote_hid: id & 256 != 0,
            }),
            retired_14: id & (1 << 9) != 0,
            retired_16: id & (1 << 10) != 0,
        })
    }

    pub fn is_pending(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Acquire) != 0
    }
}

// Exact observed layouts gate writes to vendor-defined feature reports.
const MOTION_DESCRIPTOR: &[u8] = &[
    0x06, 0x0c, 0xff, 0x09, 0x11, 0xa1, 0x01, 0x06, 0x00, 0xff, 0x09, 0x23, 0xa1, 0x00, 0x85, 0x01,
    0x06, 0x15, 0xff, 0x09, 0x04, 0x95, 0x01, 0x75, 0x40, 0x81, 0x02, 0x06, 0x0c, 0xff, 0x09, 0x0d,
    0x76, 0xb0, 0x05, 0x81, 0x02, 0x85, 0x02, 0x09, 0x0e, 0x81, 0x02, 0xc0, 0x85, 0x01, 0x05, 0x20,
    0x0a, 0x0e, 0x03, 0x75, 0x20, 0xb1, 0x02, 0x85, 0x02, 0x0a, 0x1b, 0x03, 0xb1, 0x02, 0x06, 0x15,
    0xff, 0x0a, 0x01, 0x00, 0x85, 0x03, 0xb1, 0x02, 0x85, 0x04, 0x05, 0x20, 0x0a, 0x1a, 0x03, 0xb1,
    0x02, 0x85, 0xff, 0x06, 0x15, 0xff, 0x0a, 0x20, 0x00, 0x75, 0x08, 0x95, 0xe0, 0xb1, 0x02, 0xc0,
];
const HR_DESCRIPTOR: &[u8] = &[
    0x05, 0x20, 0x09, 0x16, 0xa1, 0x01, 0x85, 0x01, 0x0a, 0x0e, 0x03, 0x14, 0x27, 0xff, 0xff, 0xff,
    0x7f, 0x75, 0x20, 0x95, 0x01, 0xb1, 0x02, 0x0a, 0xb8, 0x04, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95,
    0x01, 0x81, 0x02, 0x06, 0x15, 0xff, 0x0a, 0x20, 0x01, 0x95, 0x01, 0x75, 0x08, 0x81, 0x02, 0x26,
    0xff, 0x7f, 0x06, 0x15, 0xff, 0x0a, 0x21, 0x01, 0x95, 0x01, 0x75, 0x10, 0x81, 0x02, 0x75, 0x08,
    0x95, 0x01, 0x15, 0x01, 0x25, 0x02, 0x1a, 0x04, 0x01, 0x2a, 0x05, 0x01, 0x81, 0x00, 0x06, 0x00,
    0xff, 0x09, 0x23, 0xa1, 0x00, 0x15, 0x00, 0x24, 0x06, 0x15, 0xff, 0x09, 0x04, 0x95, 0x08, 0x75,
    0x08, 0x81, 0x02, 0x06, 0x0a, 0xff, 0x09, 0x12, 0x95, 0x04, 0x75, 0x08, 0x81, 0x02, 0x85, 0x02,
    0x06, 0x0a, 0xff, 0x09, 0x13, 0x96, 0x58, 0x02, 0x75, 0x08, 0x81, 0x02, 0xc0, 0xc0,
];
const SPL0_DESCRIPTOR: &[u8] = &[
    0x06, 0x00, 0xff, 0x09, 0x60, 0xa1, 0x01, 0x85, 0x01, 0x06, 0x36, 0xff, 0x09, 0x01, 0x76, 0xc0,
    0x01, 0x95, 0x01, 0x81, 0x02, 0x85, 0x01, 0x06, 0x36, 0xff, 0x09, 0x01, 0x75, 0x60, 0xb1, 0x02,
    0xc0,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sensor {
    Motion,
    HeartRate,
    SoundLevel,
    Unsupported,
}

fn description(data: &[u8]) -> Option<Sensor> {
    fn take<'a>(data: &'a [u8], pos: &mut usize, size: usize) -> Option<&'a [u8]> {
        let end = pos.checked_add(size)?;
        let out = data.get(*pos..end)?;
        *pos = end.checked_add(3)? & !3;
        (*pos <= data.len()).then_some(out)
    }
    fn word(data: &[u8], pos: &mut usize) -> Option<u32> {
        Some(u32::from_le_bytes(take(data, pos, 4)?.try_into().ok()?))
    }
    fn item<'a>(data: &'a [u8], pos: &mut usize) -> Option<(u32, &'a [u8], u32)> {
        let header = word(data, pos)?;
        let kind = (header >> 24) & 0x7f;
        let count = header & 0xffffff;
        let size = match kind {
            4 if count <= 64 => 8,
            8..=10 => usize::try_from(count).ok()?,
            11 if count <= 1 => 0,
            _ => return None,
        };
        Some((kind, take(data, pos, size)?, count))
    }
    if data.len() > MAX_PAYLOAD || data.get(..4)? != [0xd3, 0, 0, 0] {
        return None;
    }
    let mut pos = 4;
    let header = word(data, &mut pos)?;
    let count = header & 0xffffff;
    if header & 0x7f000000 != 0x01000000 || count > 96 {
        return None;
    }
    let mut keys = Vec::new();
    let (mut name, mut vendor, mut maximum, mut descriptor) = (None, None, None, None);
    for _ in 0..count {
        let (kind, key, _) = item(data, &mut pos)?;
        if !matches!(kind, 8 | 9) || key.len() > 128 {
            return None;
        }
        let key = key.strip_suffix(&[0]).unwrap_or(key);
        if keys.contains(&key) {
            return None;
        }
        keys.push(key);
        let (kind, value, _) = item(data, &mut pos)?;
        match key {
            b"AccessoryService" | b"HeartRateService" => {
                if name.is_some() || !matches!(kind, 8 | 9) {
                    return None;
                }
                name = Some((key, value.strip_suffix(&[0]).unwrap_or(value)));
            }
            b"VendorID" if kind == 4 => vendor = Some(u64::from_le_bytes(value.try_into().ok()?)),
            b"MaxReportSize" if kind == 4 => {
                maximum = Some(u64::from_le_bytes(value.try_into().ok()?))
            }
            b"ReportDescriptor" if kind == 10 => descriptor = Some(value),
            _ => {}
        }
    }
    if pos != data.len() || vendor != Some(1452) {
        return None;
    }
    let (service_key, name) = name?;
    match (name, maximum, descriptor) {
        (b"devmotion6", Some(191), Some(MOTION_DESCRIPTOR)) => Some(Sensor::Motion),
        (b"HeartRate", Some(601), Some(HR_DESCRIPTOR)) => Some(Sensor::HeartRate),
        (b"SPL0", Some(57), Some(SPL0_DESCRIPTOR)) if service_key == b"AccessoryService" => {
            Some(Sensor::SoundLevel)
        }
        _ => Some(Sensor::Unsupported),
    }
}

#[derive(Default)]
pub struct Discovery {
    pub motion: Option<MotionService>,
    pub motion_changed: bool,
    pub heart_rate: Option<u8>,
    pub heart_rate_seen: bool,
    motion_seen: bool,
    retired: u128,
    pub sound_level: Option<u8>,
    pub generation: u64,
    frames: Frames,
    remote_frames: Frames,
    pub remote_enabled: bool,
    last_sequence: Option<u64>,
    at_sequence_wrap: bool,
}

impl Discovery {
    pub fn motion_sources(&self) -> MotionSources {
        MotionSources {
            service: self.motion,
            retired_14: self.motion_seen || self.retired(14),
            retired_16: self.motion_seen || self.retired(16),
        }
    }

    pub fn retired(&self, id: u8) -> bool {
        id < 128 && self.retired & (1u128 << id) != 0
    }

    /// Returns true when a known mapping changes or announcements restart after a handoff.
    pub fn feed(&mut self, chunk: &[u8]) -> bool {
        let mut changed = false;
        self.motion_changed = false;
        if self.remote_enabled {
            self.remote_frames
                .feed_prefix(chunk, &remote_hid::PREFIX, |body| {
                    let Some(packets) = remote_hid::packets(body) else {
                        return;
                    };
                    for p in packets {
                        if p.device == 0 || p.response || p.status {
                            continue;
                        }
                        if p.kind == 0 {
                            let valid = remote_hid::motion_descriptor(p.payload);
                            if valid
                                || self
                                    .motion
                                    .is_some_and(|m| m.remote_hid && m.id == p.device)
                            {
                                self.motion = valid.then_some(MotionService {
                                    id: p.device,
                                    remote_hid: true,
                                });
                                self.generation = self.generation.wrapping_add(1);
                                changed = true;
                            }
                        } else if p.kind == 1
                            && self
                                .motion
                                .is_some_and(|m| m.remote_hid && m.id == p.device)
                        {
                            self.motion = None;
                            self.generation = self.generation.wrapping_add(1);
                            changed = true;
                        }
                    }
                });
            self.motion_changed = changed;
            return changed;
        }
        self.frames.feed(chunk, |payload| {
            let Some(SensorFields { top, .. }) = sensor_fields(payload) else {
                return;
            };
            let Some(Value::Number(sequence)) = unique(&top, 1) else {
                return;
            };
            // Sequence numbers span data and descriptor envelopes. An ordinary
            // 14-bit rollover may include zero before the next announcement.
            let wrapped = self.at_sequence_wrap;
            self.at_sequence_wrap = sequence == 0x3fff || (sequence == 0 && wrapped);
            if !matches!(unique(&top, 2), Some(Value::Number(1 | 3)))
                || top.iter().any(|(id, _)| matches!(id, 3 | 7))
            {
                return;
            }
            let mut touched = 0u128;
            // Only the observed length-delimited 08 <id> entries identify an address.
            for (_, entry) in top.iter().filter(|(id, _)| *id == 6) {
                let Value::Bytes([8, id @ 1..=127]) = entry else {
                    return;
                };
                touched |= 1u128 << id;
            }
            let mut announcements = Vec::new();
            let mut has_descriptors = false;
            for (id, value) in &top {
                if *id != 5 {
                    continue;
                }
                let Value::Bytes(value) = value else {
                    return;
                };
                let Some(nested) = fields(value) else {
                    return;
                };
                let (Some(Value::Number(service)), Some(Value::Bytes(dictionary))) =
                    (unique(&nested, 1), unique(&nested, 2))
                else {
                    return;
                };
                let Ok(service @ 1..=127) = u8::try_from(service) else {
                    return;
                };
                has_descriptors = true;
                if let Some(sensor) = description(dictionary) {
                    if touched & (1u128 << service) != 0 {
                        return;
                    }
                    touched |= 1u128 << service;
                    if sensor == Sensor::Unsupported {
                        continue;
                    }
                    if announcements.iter().any(|&(_, kind)| kind == sensor) {
                        return;
                    }
                    announcements.push((service, sensor));
                }
            }
            if touched == 0 || sequence == 0 {
                return;
            }
            let continued = wrapped
                && !announcements.is_empty()
                && announcements.iter().all(|&(id, kind)| match kind {
                    Sensor::Motion => self.motion.is_some_and(|s| !s.remote_hid && s.id == id),
                    Sensor::HeartRate => self.heart_rate == Some(id),
                    Sensor::SoundLevel => self.sound_level == Some(id),
                    Sensor::Unsupported => false,
                });
            let restarted = has_descriptors
                && sequence == 1
                && self.last_sequence.is_some_and(|old| old > 1)
                && !continued;
            let keep = |id: &u8| !restarted && touched & (1u128 << id) == 0;
            let mut motion = self.motion.filter(|s| keep(&s.id));
            let mut heart_rate = self.heart_rate.filter(keep);
            let mut sound_level = self.sound_level.filter(keep);
            for (service, sensor) in announcements {
                match sensor {
                    Sensor::Motion => {
                        motion = Some(MotionService {
                            id: service,
                            remote_hid: false,
                        });
                    }
                    Sensor::HeartRate => heart_rate = Some(service),
                    Sensor::SoundLevel => sound_level = Some(service),
                    Sensor::Unsupported => {}
                }
            }
            if restarted {
                self.generation = self.generation.wrapping_add(1);
            }
            // A withdrawal and a new binding at the same ID can share a read.
            let newly_retired = touched & !self.retired;
            self.motion_changed |= self.motion != motion
                || (!self.motion_seen && newly_retired & ((1 << 14) | (1 << 16)) != 0);
            changed |= restarted
                || self.motion_changed
                || self.heart_rate != heart_rate
                || self.sound_level != sound_level
                || newly_retired & ((1 << 19) | (1 << 20) | (1 << 84)) != 0;
            if has_descriptors {
                self.last_sequence = Some(sequence);
            }
            self.motion_seen |= motion.is_some();
            self.heart_rate_seen |= heart_rate.is_some();
            self.retired |= touched;
            self.motion = motion;
            self.heart_rate = heart_rate;
            self.sound_level = sound_level;
        });
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_announcements_require_explicit_model_gate_and_rearm_same_service() {
        let f: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/sensor-wire-v1.json")).unwrap();
        let text = f["announcements"][1]["frame"].as_str().unwrap();
        let frame: Vec<_> = text
            .as_bytes()
            .chunks_exact(2)
            .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
            .collect();
        let mut discovery = Discovery::default();
        assert!(!discovery.feed(&frame));
        assert!(discovery.motion.is_none());
        discovery.remote_enabled = true;
        for part in frame.chunks(7) {
            discovery.feed(part);
        }
        assert_eq!(
            discovery.motion,
            Some(MotionService {
                id: 7,
                remote_hid: true
            })
        );
        let generation = discovery.generation;
        assert!(discovery.feed(&frame));
        assert_eq!(discovery.generation, generation + 1);
        let pending = PendingMotion::default();
        pending.publish(discovery.motion_sources());
        assert_eq!(pending.take(), Some(discovery.motion_sources()));
    }

    fn item(out: &mut Vec<u8>, kind: u32, count: usize, data: &[u8]) {
        out.extend_from_slice(&((kind << 24) | count as u32).to_le_bytes());
        out.extend_from_slice(data);
        while out.len() % 4 != 0 {
            out.push(0);
        }
    }

    fn dictionary(name: &[u8], descriptor: &[u8], maximum: u64) -> Vec<u8> {
        named_dictionary(b"AccessoryService\0", name, descriptor, maximum)
    }

    fn named_dictionary(key: &[u8], name: &[u8], descriptor: &[u8], maximum: u64) -> Vec<u8> {
        let mut out = vec![0xd3, 0, 0, 0, 4, 0, 0, 0x81];
        for (key, kind, count, value) in [
            (&b"VendorID\0"[..], 4, 64, &1452u64.to_le_bytes()[..]),
            (key, 9, name.len(), name),
            (&b"MaxReportSize\0"[..], 4, 64, &maximum.to_le_bytes()[..]),
            (&b"ReportDescriptor\0"[..], 10, descriptor.len(), descriptor),
        ] {
            item(&mut out, 9, key.len(), key);
            item(&mut out, kind, count, value);
        }
        out
    }

    fn bytes(out: &mut Vec<u8>, field: u8, data: &[u8]) {
        out.push(field * 8 + 2);
        let mut size = data.len();
        while size >= 128 {
            out.push(size as u8 | 0x80);
            size >>= 7;
        }
        out.push(size as u8);
        out.extend_from_slice(data);
    }

    fn announcement(sequence: u8, service: u8, dictionary: &[u8]) -> Vec<u8> {
        let mut nested = vec![8, service];
        bytes(&mut nested, 2, dictionary);
        let mut payload = vec![8, sequence, 16, 3];
        bytes(&mut payload, 5, &nested);
        let mut frame = PREFIX.to_vec();
        frame.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        frame.extend_from_slice(&payload);
        frame
    }

    #[test]
    fn captured_layouts_match_only_named_sensors_and_survive_fragmentation() {
        let motion = dictionary(b"devmotion6\0", MOTION_DESCRIPTOR, 191);
        let hr = dictionary(b"HeartRate\0", HR_DESCRIPTOR, 601);
        assert_eq!(description(&motion), Some(Sensor::Motion));
        assert_eq!(description(&hr), Some(Sensor::HeartRate));
        for invalid in [
            dictionary(b"SPL0\0", MOTION_DESCRIPTOR, 191),
            dictionary(b"devmotion6\0", HR_DESCRIPTOR, 191),
            dictionary(b"devmotion6\0", MOTION_DESCRIPTOR, 57),
        ] {
            assert_eq!(description(&invalid), Some(Sensor::Unsupported));
        }
        let frame = announcement(1, 27, &motion);
        for split in 0..frame.len() {
            let mut discovery = Discovery::default();
            assert!(!discovery.feed(&frame[..split]));
            assert!(discovery.feed(&frame[split..]));
            assert_eq!(
                discovery.motion,
                Some(MotionService {
                    id: 27,
                    remote_hid: false
                })
            );
        }
    }

    #[test]
    fn descriptor_generation_restarts_once_and_duplicate_frames_do_not_rearm() {
        let motion = announcement(1, 16, &dictionary(b"devmotion6\0", MOTION_DESCRIPTOR, 191));
        let hr = announcement(3, 20, &dictionary(b"HeartRate\0", HR_DESCRIPTOR, 601));
        let mut discovery = Discovery::default();
        assert!(discovery.feed(&motion));
        assert!(!discovery.feed(&motion));
        assert!(discovery.feed(&hr));
        assert!(!discovery.feed(&hr));
        assert_eq!(discovery.generation, 0);
        assert!(discovery.feed(&motion));
        assert_eq!(discovery.generation, 1);
        assert!(!discovery.feed(&motion));
        assert!(discovery.feed(&hr));
        assert_eq!(discovery.heart_rate, Some(20));
    }

    #[test]
    fn sequence_wrap_keeps_the_same_motion_mapping_but_does_not_mask_a_handoff() {
        let dictionary_motion = dictionary(b"devmotion6\0", MOTION_DESCRIPTOR, 191);
        let motion = announcement(1, 16, &dictionary_motion);
        let hr = announcement(3, 20, &dictionary(b"HeartRate\0", HR_DESCRIPTOR, 601));
        let mut last = PREFIX.to_vec();
        last.extend_from_slice(&[5, 0, 8, 0xff, 0x7f, 16, 3]);
        let mut zero = PREFIX.to_vec();
        zero.extend_from_slice(&[4, 0, 8, 0, 16, 3]);
        for with_zero in [false, true] {
            let mut discovery = Discovery::default();
            assert!(discovery.feed(&motion));
            assert!(discovery.feed(&hr));
            assert!(!discovery.feed(&last));
            if with_zero {
                assert!(!discovery.feed(&zero));
            }
            assert!(!discovery.feed(&motion));
            assert_eq!(discovery.generation, 0);
            assert_eq!(discovery.heart_rate, Some(20));
            assert!(!discovery.feed(&hr));
            assert!(!discovery.feed(&last));
            assert!(discovery.feed(&announcement(1, 27, &dictionary_motion)));
            assert_eq!(discovery.generation, 1);
            assert_eq!(discovery.motion.unwrap().id, 27);
            assert_eq!(discovery.heart_rate, None);
        }
    }

    #[test]
    fn a_mixed_report_cannot_replace_the_motion_service() {
        let motion = dictionary(b"devmotion6\0", MOTION_DESCRIPTOR, 191);
        let mut discovery = Discovery::default();
        assert!(discovery.feed(&announcement(4, 16, &motion)));
        for field in [3, 7] {
            let mut mixed = announcement(1, 27, &motion);
            bytes(&mut mixed, field, &[16, 0, 1]);
            let length = (mixed.len() - 12) as u16;
            mixed[10..12].copy_from_slice(&length.to_le_bytes());
            assert!(!discovery.feed(&mixed));
            assert_eq!(discovery.motion.unwrap().id, 16);
            assert_eq!(discovery.generation, 0);
        }
    }

    #[test]
    fn heart_rate_service_cannot_retain_a_sound_level_mapping() {
        let mut discovery = Discovery::default();
        let spl0 = dictionary(b"SPL0\0", SPL0_DESCRIPTOR, 57);
        assert!(discovery.feed(&announcement(3, 27, &spl0)));
        let wrong_key = named_dictionary(b"HeartRateService\0", b"SPL0\0", SPL0_DESCRIPTOR, 57);
        assert_eq!(description(&wrong_key), Some(Sensor::Unsupported));
        assert!(discovery.feed(&announcement(4, 27, &wrong_key)));
        assert_eq!(discovery.sound_level, None);
        assert_eq!(discovery.heart_rate, None);
        let hr = named_dictionary(b"HeartRateService\0", b"HeartRate\0", HR_DESCRIPTOR, 601);
        assert!(discovery.feed(&announcement(5, 27, &hr)));
        assert_eq!(discovery.heart_rate, Some(27));
    }

    #[test]
    fn sound_level_requires_its_exact_descriptor_and_current_generation() {
        let spl0 = dictionary(b"SPL0\0", SPL0_DESCRIPTOR, 57);
        assert_eq!(description(&spl0), Some(Sensor::SoundLevel));
        let mut changed = SPL0_DESCRIPTOR.to_vec();
        changed[19] ^= 1;
        for invalid in [
            dictionary(b"SPL0\0", SPL0_DESCRIPTOR, 56),
            dictionary(b"HeartRate\0", SPL0_DESCRIPTOR, 57),
            dictionary(b"SPL0\0", &changed, 57),
        ] {
            assert_eq!(description(&invalid), Some(Sensor::Unsupported));
        }
        for split in 0..spl0.len() {
            assert!(description(&spl0[..split]).is_none());
        }
        let frame = announcement(3, 27, &spl0);
        for split in 0..frame.len() {
            let mut discovery = Discovery::default();
            assert!(!discovery.feed(&frame[..split]));
            assert!(discovery.feed(&frame[split..]));
            assert_eq!(discovery.sound_level, Some(27));
            assert!(!discovery.feed(&frame));
            let hr = dictionary(b"HeartRate\0", HR_DESCRIPTOR, 601);
            assert!(discovery.feed(&announcement(4, 27, &hr)));
            assert_eq!(discovery.heart_rate, Some(27));
            assert_eq!(discovery.sound_level, None);
            assert!(discovery.feed(&announcement(1, 20, &hr)));
            assert_eq!(discovery.sound_level, None);
            assert_eq!(discovery.heart_rate, Some(20));
        }
    }

    #[test]
    fn malformed_descriptions_do_not_change_known_mapping() {
        let dictionary = dictionary(b"devmotion6\0", MOTION_DESCRIPTOR, 191);
        let mut discovery = Discovery::default();
        assert!(discovery.feed(&announcement(1, 16, &dictionary)));
        for end in 0..dictionary.len() {
            assert!(description(&dictionary[..end]).is_none());
            assert!(!discovery.feed(&announcement(1, 27, &dictionary[..end])));
            assert_eq!(
                discovery.motion,
                Some(MotionService {
                    id: 16,
                    remote_hid: false
                })
            );
        }
        let mut oversized = dictionary.clone();
        oversized[4..8].copy_from_slice(&0x81000061u32.to_le_bytes());
        assert!(description(&oversized).is_none());
        let mut trailing = dictionary;
        trailing.extend_from_slice(&[0; 4]);
        assert!(description(&trailing).is_none());
        assert!(fields(&[0x80; 10]).is_none());
        assert!(fields(&[8, 0].repeat(97)).is_none());
    }

    #[test]
    fn wx_buffer_trailer_requires_the_exact_short_report_layout() {
        let mut data = vec![16, 7, 0x1a, 58, 27, 0, 1, 1];
        data.resize(62, 0);
        // The trailer can also look like a valid protobuf field.
        data.extend_from_slice(&[0x48, 1]);
        for sequence in [&[][..], &[8, 1], &[8, 0xff, 0x7f]] {
            let payload = [sequence, &data].concat();
            let parsed = sensor_fields(&payload).unwrap();
            assert_eq!(parsed.buffer_ms, Some(328));
            assert!(unique(&parsed.top, 9).is_none());
        }
        let reading = |payload: &[u8]| sensor_fields(payload).and_then(|s| s.buffer_ms);
        for end in 0..data.len() {
            assert_eq!(reading(&data[..end]), None);
        }
        for (index, value) in [(1, 3), (3, 57), (4, 0), (5, 1), (6, 2), (7, 0), (14, 0x80)] {
            let mut bad = data.clone();
            bad[index] = value;
            assert_eq!(reading(&bad), None);
        }
        data.extend_from_slice(&[0x48, 1]);
        assert_eq!(reading(&data), None);
    }

    #[test]
    fn wx_trailer_distinguishes_zero_unavailable_and_absent() {
        let mut data = vec![16, 7, 0x1a, 58, 16, 0, 1, 1];
        data.resize(62, 0);
        assert_eq!(sensor_fields(&data).unwrap().buffer_ms, None);
        for log in [5, 7] {
            data[1] = log;
            for value in [0, u16::MAX] {
                let payload = [&data[..], &value.to_le_bytes()].concat();
                assert_eq!(sensor_fields(&payload).unwrap().buffer_ms, Some(value));
            }
        }
    }

    #[test]
    fn wx_log_five_pair_shares_one_trailer_across_ordered_reports() {
        let mut data = vec![16, 5, 0x1a, 58, 16, 0, 1, 2];
        data.resize(62, 0);
        data.extend_from_within(2..62);
        data[67] = 3;
        data.extend_from_slice(&[0x48, 1]);
        let payload = [&[8, 0x81, 1][..], &data].concat();
        let parsed = sensor_fields(&payload).unwrap();
        assert_eq!(parsed.buffer_ms, Some(328));
        assert_eq!(parsed.top.iter().filter(|(id, _)| *id == 3).count(), 2);
        assert!(unique(&parsed.top, 9).is_none());
        let reading = |payload: &[u8]| sensor_fields(payload).and_then(|s| s.buffer_ms);
        for (index, value) in [
            (1, 7),
            (3, 60),
            (7, 0),
            (62, 0x22),
            (63, 57),
            (64, 17),
            (65, 1),
            (66, 2),
            (67, 1),
            (67, 2),
            (74, 0x80),
        ] {
            let mut bad = data.clone();
            bad[index] = value;
            assert_eq!(reading(&bad), None);
        }
        assert_eq!(reading(&data[..122]), None);
        data[122..].copy_from_slice(&u16::MAX.to_le_bytes());
        assert_eq!(reading(&data), Some(u16::MAX));
        data.splice(122..122, data[62..122].to_vec());
        data[127] = 4;
        assert_eq!(reading(&data), None);
    }

    #[test]
    fn only_captured_log_five_trailer_is_removed() {
        assert!(sensor_fields(&[8, 1, 16, 5, 0xff, 0xff]).is_some());
        assert!(sensor_fields(&[8, 1, 16, 1, 0xff, 0xff]).is_none());
        assert!(sensor_fields(&[8, 1, 16, 5, 0xff]).is_none());
        assert!(sensor_fields(&[8, 1, 16, 5, 0x12, 0xff]).is_none());
    }

    #[test]
    fn reassignment_retires_the_previous_sensor_even_without_a_sequence_restart() {
        let motion = dictionary(b"devmotion6\0", MOTION_DESCRIPTOR, 191);
        let hr = dictionary(b"HeartRate\0", HR_DESCRIPTOR, 601);
        let mut discovery = Discovery::default();
        assert!(discovery.feed(&announcement(1, 16, &motion)));
        assert!(discovery.feed(&announcement(3, 16, &hr)));
        assert_eq!(discovery.motion, None);
        assert_eq!(discovery.heart_rate, Some(16));
        assert!(discovery.feed(&announcement(3, 20, &hr)));
        assert!(discovery.feed(&announcement(4, 20, &motion)));
        assert_eq!(discovery.heart_rate, None);
        assert!(discovery.heart_rate_seen);
        assert_eq!(discovery.motion.unwrap().id, 20);
        assert!(discovery.feed(&announcement(5, 20, &dictionary(b"SPL0\0", &[0], 57))));
        assert_eq!(discovery.motion, None);
        assert_eq!(discovery.sound_level, None);
        assert_eq!(discovery.generation, 0);
        assert!(discovery.feed(&announcement(1, 20, &motion)));
        assert_eq!(
            discovery.motion,
            Some(MotionService {
                id: 20,
                remote_hid: false
            })
        );
        assert_eq!(discovery.heart_rate, None);
        assert!(discovery.feed(&announcement(3, 16, &hr)));
        assert_eq!(discovery.heart_rate, Some(16));
    }

    #[test]
    fn explicit_withdrawals_are_atomic_and_affect_only_the_named_services() {
        let motion = dictionary(b"devmotion6\0", MOTION_DESCRIPTOR, 191);
        let mut discovery = Discovery::default();
        assert!(discovery.feed(&announcement(3, 27, &motion)));
        assert!(discovery.feed(&announcement(
            4,
            20,
            &dictionary(b"HeartRate\0", HR_DESCRIPTOR, 601)
        )));
        assert!(discovery.feed(&announcement(
            5,
            31,
            &dictionary(b"SPL0\0", SPL0_DESCRIPTOR, 57)
        )));
        let withdraw = |log, tail: &[u8]| {
            let mut out = PREFIX.to_vec();
            out.extend_from_slice(&[8 + tail.len() as u8, 0, 8, 6, 16, log, 50, 2, 8, 27]);
            out.extend_from_slice(tail);
            out
        };
        for bad in [
            withdraw(3, &[48, 20]),
            withdraw(1, &[50, 2, 8, 0]),
            withdraw(3, &[50, 1, 8]),
            withdraw(5, &[0xff, 0xff]),
        ] {
            assert!(!discovery.feed(&bad));
            assert_eq!(discovery.motion.unwrap().id, 27);
        }
        let frame = withdraw(1, &[50, 2, 8, 31]);
        assert!(!discovery.feed(&frame[..19]));
        assert!(discovery.feed(&frame[19..]));
        assert_eq!(discovery.motion, None);
        assert_eq!(discovery.sound_level, None);
        assert_eq!(discovery.heart_rate, Some(20));
        assert!(!discovery.motion_sources().allows_legacy(16));
        assert!(discovery.feed(&withdraw(3, &[50, 2, 8, 20])));
        assert!(discovery.heart_rate_seen && discovery.heart_rate.is_none());
        assert!(discovery.feed(&announcement(7, 27, &motion)));
        assert_eq!(discovery.motion.unwrap().id, 27);
        let combined = [withdraw(3, &[]), announcement(8, 27, &motion)].concat();
        assert!(discovery.feed(&combined) && discovery.motion_changed);
        assert_eq!(discovery.motion.unwrap().id, 27);
        assert!(!discovery.feed(&announcement(8, 27, &motion)));
        assert!(!discovery.motion_changed);
    }

    #[test]
    fn unsupported_restart_retires_known_services_without_accepting_the_unknown_layout() {
        let motion = dictionary(b"devmotion6\0", MOTION_DESCRIPTOR, 191);
        let hr = dictionary(b"HeartRate\0", HR_DESCRIPTOR, 601);
        let unknown = dictionary(b"SPL0\0", &[0], 57);
        let mut discovery = Discovery::default();
        assert!(discovery.feed(&announcement(3, 16, &motion)));
        assert!(discovery.feed(&announcement(4, 20, &hr)));
        assert!(!discovery.feed(&announcement(5, 18, &unknown)));
        assert_eq!(
            discovery.motion,
            Some(MotionService {
                id: 16,
                remote_hid: false
            })
        );
        assert_eq!(discovery.heart_rate, Some(20));
        assert!(!discovery.feed(&announcement(1, 0, &unknown)));
        let mut not_a_descriptor = announcement(1, 18, &unknown);
        not_a_descriptor[16] = 0x32;
        assert!(!discovery.feed(&not_a_descriptor));
        assert_eq!(
            discovery.motion,
            Some(MotionService {
                id: 16,
                remote_hid: false
            })
        );
        assert_eq!(discovery.heart_rate, Some(20));

        let restart = announcement(1, 18, &unknown);
        assert!(discovery.feed(&restart));
        assert_eq!(discovery.generation, 1);
        assert_eq!(discovery.motion, None);
        assert_eq!(discovery.heart_rate, None);
        assert!(!discovery.feed(&restart));
        assert_eq!(discovery.generation, 1);

        assert!(discovery.feed(&announcement(2, 27, &motion)));
        assert_eq!(
            discovery.motion,
            Some(MotionService {
                id: 27,
                remote_hid: false
            })
        );
        assert_eq!(discovery.heart_rate, None);

        let mut discovery = Discovery::default();
        assert!(discovery.feed(&announcement(1, 16, &motion)));
        assert!(!discovery.feed(&announcement(2, 18, &unknown)));
        assert!(discovery.feed(&restart));
        assert_eq!(discovery.motion, None);
        assert_eq!(discovery.generation, 1);
    }

    #[test]
    fn a_busy_control_worker_does_not_block_or_lose_the_latest_refresh() {
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;
        let control = Arc::new(Mutex::new(()));
        let held = control.lock().unwrap();
        let pending = Arc::new(PendingMotion::default());
        let (sent, received) = mpsc::channel();
        let queue = pending.clone();
        let producer = std::thread::spawn(move || {
            for id in [16, 27] {
                queue.publish(MotionSources {
                    service: Some(MotionService {
                        id,
                        remote_hid: false,
                    }),
                    retired_14: true,
                    retired_16: true,
                });
            }
            sent.send(()).unwrap();
        });
        received
            .recv_timeout(Duration::from_secs(1))
            .expect("receiver waited on sensor control");
        assert!(pending.is_pending());
        drop(held);
        producer.join().unwrap();
        assert_eq!(
            pending.take(),
            Some(MotionSources {
                service: Some(MotionService {
                    id: 27,
                    remote_hid: false
                }),
                retired_14: true,
                retired_16: true,
            })
        );
        assert_eq!(pending.take(), None);
        pending.publish(MotionSources::default());
        assert_eq!(pending.take(), Some(MotionSources::default()));
    }
}
