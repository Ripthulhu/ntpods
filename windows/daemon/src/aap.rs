//! AAP protocol: outgoing commands + parsers for the packets the AirPods push.

#[path = "aap/accessory.rs"]
pub mod accessory;
#[path = "aap/microphone.rs"]
mod microphone;
pub use microphone::{for_each_au, is_audio_packet, is_microphone_message};

pub const PSM_AACP: u16 = 0x1001;

pub const SERVICE_CLOSE_REPLY: [u8; 6] = [3, 0, 4, 0, 0, 0];

pub fn service_accepted(data: &[u8]) -> bool {
    data.len() == 18 && matches!(data, [1, 0, 4, 0, 0, 0, 1, 0, 2 | 3, 0, ..])
}

pub fn is_service_close(data: &[u8]) -> bool {
    // The last word is opaque. This is an outer type, not a control opcode.
    matches!(data, [2, 0, 4, 0, _, _])
}

pub const HANDSHAKE: [u8; 16] = [
    0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
pub const SET_FEATURES: [u8; 14] = [
    0x04, 0x00, 0x04, 0x00, 0x4D, 0x00, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
pub const REQUEST_NOTIFS: [u8; 10] = [0x04, 0x00, 0x04, 0x00, 0x0F, 0x00, 0xFF, 0xFF, 0xFF, 0xFF];
pub const REQUEST_SOURCE: [u8; 6] = [4, 0, 4, 0, 0x0d, 0];
// 9B47 dispatches 0x2d using only the requesting link and replies with 0x2e.
pub const REQUEST_HOSTS: [u8; 6] = [4, 0, 4, 0, 0x2d, 0];
// Tahoe identifies the source as Mac separately from the Bluetooth DID record.
pub const SOURCE_TYPE_MAC: [u8; 11] = [4, 0, 4, 0, 0x24, 0, 2, 0, 1, 0, 0x10];

/// Enable the hi-res (AAC-ELD) microphone stream — the AirPods start pushing
/// 0x58 uplink audio packets. Taken from LibrePods PR #655.
pub const START_AUDIO: [u8; 19] = [
    0x04, 0x00, 0x04, 0x00, 0x58, 0x00, 0x00, 0x00, 0x09, 0x00, 0x00, 0x01, 0x82, 0x00, 0x00, 0x00,
    0x04, 0x96, 0x00,
];
/// Stop the hi-res microphone stream.
pub const STOP_AUDIO: [u8; 12] = [
    0x04, 0x00, 0x04, 0x00, 0x58, 0x00, 0x00, 0x00, 0x02, 0x00, 0x03, 0x01,
];

// ---- AirPods Pro 3 RTBuddy heart-rate (PR #702) ----
//
// Start with the four raw CONNECT/CAPABILITIES packets from Android's AACP 1.3
// handshake, then enable the sensor stream. Each packet includes its header.
// The available iOS captures start after session setup and do not verify this handshake.

/// AACP 1.3 init, service 0 — CONNECT (raw `sendPacket`).
pub const HR_CONNECT_SERVICE_0: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
/// AACP 1.3 init, service 0 — CAPABILITIES (raw `sendPacket`).
pub const HR_CAPABILITIES_SERVICE_0: [u8; 7] = [0x04, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00];
/// AACP 1.3 init, service 4 — CONNECT (raw `sendPacket`).
pub const HR_CONNECT_SERVICE_4: [u8; 16] = [
    0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
/// AACP 1.3 init, service 4 — CAPABILITIES (raw `sendPacket`).
pub const HR_CAPABILITIES_SERVICE_4: [u8; 7] = [0x04, 0x00, 0x04, 0x00, 0x01, 0x00, 0x00];

/// Enable the PPG engine: HRM_STATE (0x30), value 0x01. Android PR #702 sends this
/// after AACP setup and before stream start. Available iOS captures omit this command.
/// The A3063 test unit acknowledged service 19 without data after this command alone;
/// see `hr_retry_campaign` for the rest of the enable sequence.
pub const HR_ENABLE: [u8; 11] = [
    0x04, 0x00, 0x04, 0x00, 0x09, 0x00, 0x30, 0x01, 0x00, 0x00, 0x00,
];

// ---- Sensor stream control ----
//
// Report intervals are microseconds; zero stops reporting. `sensor_stream`
// retains the captured form without a top-level log type. Runtime heart-rate
// activation uses `hr_stream`, which includes log type 2 and services 84/19.
// See docs/WINDOWS-AIRPODS-CONTROL-PROTOCOL.md for descriptor-based service mapping.

/// Heart-rate command service on newer firmware; the legacy report service is 19.
pub const STREAM_HEART_RATE: u8 = 0x54; // HEARTRATE_COMMAND — newer firmware (version3 first digit >= 8)
pub const STREAM_HEART_RATE_LEGACY: u8 = 0x13; // HEARTRATE — older firmware
/// RTBuddy 6-axis motion (DEVMOTION6), separate from heart rate (HEARTRATE=19).
/// LibrePods uses it for head tracking on firmware 8 and newer;
/// `head_tracking.rs` decodes it.
pub const STREAM_DEVMOTION6: u8 = 0x10;
/// Stream id 14 is the ACTIVITY classifier on current firmware. LibrePods also
/// uses this service for 58-byte head-tracking records on firmware older than 8;
/// its 23-byte activity records must never be decoded as movement.
pub const STREAM_ACTIVITY: u8 = 0x0E;

/// One-second sampling period, in microseconds — the cadence iOS uses for heart rate.
pub const PERIOD_HEART_RATE_US: u32 = 1_000_000;
/// 50 Hz sampling period, in microseconds — the cadence iOS uses for raw PPG.
pub const PERIOD_PPG_US: u32 = 20_000;

/// Build a sensor stream control frame, ready to send via the driver.
///
/// `seq` increments per frame and uses a two-byte varint, giving a 16-byte payload.
/// Keep it within 14 bits. Whether the AirPods validate the sequence is untested.
///
/// Pass `period_us = 0` to stop the stream.
///
/// Reproduces the captured heart-rate start frame byte-for-byte (`seq = 152`
/// there, encoding as `98 01`):
/// `04 00 04 00 17 00 00 00 10 00 10 00 08 98 01 42 0b 08 13 10 02 1a 05 01 40 42 0f 00`
pub fn sensor_stream(seq: u16, stream_id: u8, period_us: u32) -> [u8; 28] {
    // Two-byte varint: low 7 bits with the continuation bit, then the next 7.
    let s0 = 0x80 | (seq & 0x7F) as u8;
    let s1 = ((seq >> 7) & 0x7F) as u8;
    let p = period_us.to_le_bytes();
    [
        0x04, 0x00, 0x04, 0x00, // header
        0x17, 0x00, 0x00, 0x00, // opcode
        0x10, 0x00, // service
        0x10, 0x00, // payload length = 16
        0x08, s0, s1, // sequence, two-byte varint
        0x42, 0x0B, // field 8, 11 bytes
        0x08, stream_id, //   stream id
        0x10, 0x02, //   field 2 = 2
        0x1A, 0x05, //   field 3, 5 bytes
        0x01, p[0], p[1], p[2], p[3], // mode 1 + period µs, little-endian
    ]
}

/// `setSensorServiceReportInterval` from LibrePods maintainer Kavish's working
/// frame (Discord, 2026-08-13). Newer Pro 3 firmware uses HEARTRATE_COMMAND (84);
/// older firmware uses HEARTRATE (19). It adds top-level field 2=2 to `sensor_stream`.
/// `seq` is a 7-bit request counter. A period of 1,000,000 µs starts 1 Hz
/// reporting; zero stops it. The period is a little-endian UINT32 in:
/// `SensorDataWX{ ServiceSettings{ service, setting=2, config=0x01+interval_µs_LE } }`.
pub fn hr_stream(seq: u8, service: u8, period_us: u32) -> [u8; 29] {
    let p = period_us.to_le_bytes();
    [
        0x04,
        0x00,
        0x04,
        0x00, // header
        0x17,
        0x00,
        0x00,
        0x00, // opcode (BuddyCommand)
        0x10,
        0x00, // descriptor (SensorDataWX)
        0x11,
        0x00, // payload length = 17
        0x08,
        seq & 0x7F, // sequence, single-byte varint
        0x10,
        0x02, // top-level field 2 = 2
        0x42,
        0x0B, // field 8 (ServiceSettings), 11 bytes
        0x08,
        service, //   service (84 = HEARTRATE_COMMAND / 19 = HEARTRATE)
        0x10,
        0x02, //   setting = 2
        0x1A,
        0x05, //   config, 5 bytes
        0x01,
        p[0],
        p[1],
        p[2],
        p[3], // 0x01 + interval µs, little-endian
    ]
}

/// SensorDataWX `request_all_descriptors` (protobuf field 4, `22 00` = empty
/// message) on the Sensor Data WX service, from pabloaul/apple-wireshark's schema.
/// iOS sends it twice before streaming: without `log_type`, then with `log_type=2`.
/// A two-byte sequence varint gives a payload length of 5 or 7, respectively.
pub fn request_all_descriptors(seq: u16, log_type: bool) -> Vec<u8> {
    let s0 = 0x80 | (seq & 0x7F) as u8;
    let s1 = ((seq >> 7) & 0x7F) as u8;
    let mut payload = vec![0x08, s0, s1];
    if log_type {
        payload.extend_from_slice(&[0x10, 0x02]); // log_type = 2
    }
    payload.extend_from_slice(&[0x22, 0x00]); // field 4 (request_all_descriptors), empty
    let len = (payload.len() as u16).to_le_bytes();
    let mut f = vec![
        0x04, 0x00, 0x04, 0x00, 0x17, 0x00, 0x00, 0x00, 0x10, 0x00, len[0], len[1],
    ];
    f.extend_from_slice(&payload);
    f
}

/// Parse the `0x2E` Connected Devices packet: the list of hosts the AirPods
/// are currently connected to. Returns each device's 48-bit address.
///
/// Host reports can reveal a handoff before Windows detects the connection change.
///
/// Layout, from two captures (one device, then two):
///
/// ```text
/// 04 00 04 00 2e 00 | 01 00 01 | 20 bd 1d 72 90 9c 02 06
/// 04 00 04 00 2e 00 | 01 22 02 | 68 44 65 83 8a 74 01 00 | 20 bd 1d 72 90 9c 02 06
///                      |  |  `- count                        `- this PC's radio
///                      |  `- flags
///                      `- constant 0x01
/// ```
///
/// Each entry is 8 bytes: a 6-byte address then 2 bytes of per-device flags
/// (this host showed `02 06`, the phone `01 00`). The flags remain uninterpreted;
/// two samples do not establish their meaning.
///
/// Addresses are big-endian and compare directly with `BLUETOOTH_ADDRESS.ullLong`.
pub fn parse_connected_devices(data: &[u8]) -> Option<Vec<(u64, [u8; 2])>> {
    if data.len() < 9 || data[..6] != [0x04, 0x00, 0x04, 0x00, 0x2E, 0x00] {
        return None;
    }
    let count = data[8] as usize;
    if data.len() != 9 + count * 8 {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = 9 + i * 8;
        let mut addr = 0u64;
        for b in &data[base..base + 6] {
            addr = (addr << 8) | *b as u64; // big-endian, matching BLUETOOTH_ADDRESS
        }
        if matches!(addr, 0 | 0xffff_ffff_ffff) || out.iter().any(|(seen, _)| *seen == addr) {
            return None;
        }
        out.push((addr, [data[base + 6], data[base + 7]]));
    }
    Some(out)
}

/// 09/06 belongs to this control peer. A connected-host list alone cannot
/// establish which host currently owns media.
pub fn parse_audio_ownership(data: &[u8]) -> Option<bool> {
    match parse_control_value(data, 0x06)? {
        1 => Some(true),
        0 | 2 => Some(false),
        _ => None,
    }
}

/// Source addresses are little-endian, unlike the addresses in 0x2E.
/// Preserve all six activity bits so mixed states cannot look like music.
pub fn parse_audio_source(data: &[u8]) -> Option<(u64, u8)> {
    if data.len() != 13 || data[..6] != [4, 0, 4, 0, 0x0E, 0] || data[12] > 0x3f {
        return None;
    }
    let mut address = [0; 8];
    address[..6].copy_from_slice(&data[6..12]);
    let address = u64::from_le_bytes(address);
    if data[12] != 0 && matches!(address, 0 | 0xffff_ffff_ffff) {
        return None;
    }
    Some((address, data[12]))
}

/// Only name exact 9B47 Smart Routing shapes. These are control tags, never
/// evidence of a notification or authority to play. Keep all values private.
fn routing_tag(body: &[u8]) -> Option<u8> {
    let &[len, 0, tag, 0, ..] = body else { return None };
    let expected = match tag {
        1 | 4 | 5 => 3,
        2 => 4,
        3 => 14,
        _ => return None,
    };
    (len == expected && body.len() == usize::from(len) + 2).then_some(tag)
}

/// Return only details safe for routine logs. Route payloads can contain identities.
pub fn route_diag(data: &[u8]) -> Option<(u8, String)> {
    if data.len() < 6 || data[..4] != HEADER || data[5] != 0 {
        return None;
    }
    let op = data[4];
    let detail = match op {
        0x2E => parse_connected_devices(data)
            .map(|hosts| format!("hosts={}", hosts.len()))
            .unwrap_or_else(|| "invalid host list".into()),
        0x44 => routing_tag(&data[6..])
            .map(|tag| format!("tag={tag}"))
            .unwrap_or_else(|| "payload redacted".into()),
        0x2B | 0x52 => "payload redacted".into(),
        _ => return None,
    };
    Some((op, detail))
}

/// Human-readable name for the opcodes `route_diag` reports.
pub fn route_opcode_name(op: u8) -> &'static str {
    match op {
        0x2B => "Bluetooth Event History",
        0x2E => "Connected Devices",
        0x44 => "Smart Routing 2.0 Info",
        0x52 => "Multimodal Context",
        _ => "?",
    }
}

/// Listening-mode (ANC) control command. value = mode (1 off, 2 anc, 3 transparency, 4 adaptive).
pub fn anc_command(mode: u8) -> [u8; 11] {
    control_command(0x0D, mode)
}

/// Generic AAP control command (opcode 0x09): `[HEADER, 0x09, 0x00, id, value, 0,0,0]`.
/// ANC and the boolean feature toggles are all this shape.
pub fn control_command(id: u8, value: u8) -> [u8; 11] {
    device_control_command(id, value.into())
}

pub fn device_control_command(id: u8, value: u32) -> [u8; 11] {
    let value = value.to_le_bytes();
    [
        0x04, 0x00, 0x04, 0x00, 0x09, 0x00, id, value[0], value[1], value[2], value[3],
    ]
}

pub fn parse_device_control(data: &[u8]) -> Option<(u8, u32)> {
    if data.len() != 11 || data[..6] != [0x04, 0x00, 0x04, 0x00, 0x09, 0x00] {
        return None;
    }
    let value = u32::from_le_bytes(data[7..11].try_into().ok()?);
    super::device_settings::known_control(data[6]).then_some((data[6], value))
}

pub fn eq_command(eq: ntpods_ipc::Equalizer) -> [u8; 13] {
    [
        0x04, 0x00, 0x04, 0x00, 0x63, 0x00, 0x05, 0x00, 0x01, eq.mode, eq.low, eq.mid, eq.high,
    ]
}

pub fn parse_eq(data: &[u8]) -> Option<ntpods_ipc::Equalizer> {
    if data.len() != 13 || data[..9] != [0x04, 0x00, 0x04, 0x00, 0x63, 0x00, 0x05, 0x00, 0x01] {
        return None;
    }
    let eq = ntpods_ipc::Equalizer {
        mode: data[9],
        low: data[10],
        mid: data[11],
        high: data[12],
    };
    super::device_settings::valid_equalizer(eq).then_some(eq)
}

/// Boolean feature toggle; Ear Detection reverses the usual 1=on, 2=off encoding.
pub fn feature_command(id: u8, on: bool) -> [u8; 11] {
    device_control_command(id, super::device_settings::toggle_value(id, on))
}

/// Single-byte control reports must not truncate wider values. Ownership
/// and other read-only statuses are outside the writable setting catalog.
pub fn parse_control_value(data: &[u8], id: u8) -> Option<u8> {
    let &[4, 0, 4, 0, 9, 0, reported, value, 0, 0, 0] = data else {
        return None;
    };
    (reported == id).then_some(value)
}

/// Boolean status is confirmed only by a complete control record with value 1/2.
pub fn parse_feature_status(data: &[u8], id: u8) -> Option<bool> {
    let (reported_id, value) = parse_device_control(data)?;
    (reported_id == id
        && super::device_settings::is_toggle(id)
        && super::device_settings::valid_control(id, value))
    .then(|| value == super::device_settings::toggle_value(id, true))
}

/// Parse a rename packet the app sends over the proxy: `[HEADER, 0x1A, 0x00,
/// 0x01, size, 0x00, ...name]`. Returns the new device name.
pub fn parse_rename(data: &[u8]) -> Option<String> {
    if data.len() >= 9 && data[..4] == HEADER && data[4] == 0x1A {
        let size = data[7] as usize;
        if data.len() >= 9 + size {
            return String::from_utf8(data[9..9 + size].to_vec()).ok();
        }
    }
    None
}

/// Build a rename command for the AirPods (the inverse of `parse_rename`):
/// `[HEADER, 0x1A, 0x00, 0x01, size, 0x00, ...name]`.
pub fn build_rename(name: &str) -> Vec<u8> {
    let bytes = name.as_bytes();
    let mut f = vec![
        0x04,
        0x00,
        0x04,
        0x00,
        0x1A,
        0x00,
        0x01,
        bytes.len() as u8,
        0x00,
    ];
    f.extend_from_slice(bytes);
    f
}

/// Pro 3 9B47 can precede stage 2 with 12. The route guard decides whether
/// the pair belongs to the same speech interval.
pub fn parse_conversational_awareness(data: &[u8]) -> Option<u8> {
    if data.len() == 10
        && data[..4] == HEADER
        && data[4..9] == [0x4B, 0, 2, 0, 1]
        && matches!(data[9], 1..=4 | 6..=10 | 12)
    {
        Some(data[9])
    } else {
        None
    }
}

pub fn anc_name(mode: u8) -> &'static str {
    match mode {
        1 => "Off",
        2 => "Noise Cancellation",
        3 => "Transparency",
        4 => "Adaptive",
        _ => "?",
    }
}

#[derive(Default, Clone, Copy)]
pub struct Battery {
    reported: u8,
    pub headphone: Option<u8>,
    pub left: Option<u8>,
    pub right: Option<u8>,
    pub case: Option<u8>,
    pub headphone_charging: bool,
    pub left_charging: bool,
    pub right_charging: bool,
    pub case_charging: bool,
}

impl Battery {
    pub fn apply_to_state(self, state: &mut ntpods_ipc::Snapshot, now_ms: u64) {
        if self.reported == 0 {
            return;
        }
        self.apply_to(&mut state.battery);
        let freshness = state.battery_freshness.get_or_insert_with(Default::default);
        for (bit, value, age) in [
            (1, self.headphone, &mut freshness.headphone),
            (2, self.right, &mut freshness.right),
            (4, self.left, &mut freshness.left),
            (8, self.case, &mut freshness.case),
        ] {
            if self.reported & bit != 0 {
                age.present = Some(value.is_some());
                if value.is_some() {
                    age.timestamp_ms = Some(now_ms);
                }
                age.live = value.is_some();
                age.connected_bud = matches!(bit, 2 | 4) && value.is_some()
                    && state.connected && !state.link_stale;
            }
        }
        state.battery_source = "aap".into();
        state.battery_timestamp_ms = Some(now_ms);
    }

    pub fn apply_to(self, battery: &mut ntpods_ipc::Battery) {
        for (bit, level, charging, dest, dest_charging) in [
            (
                1,
                self.headphone,
                self.headphone_charging,
                &mut battery.headphone,
                &mut battery.headphone_charging,
            ),
            (
                2,
                self.right,
                self.right_charging,
                &mut battery.right,
                &mut battery.right_charging,
            ),
            (
                4,
                self.left,
                self.left_charging,
                &mut battery.left,
                &mut battery.left_charging,
            ),
            (
                8,
                self.case,
                self.case_charging,
                &mut battery.case,
                &mut battery.case_charging,
            ),
        ] {
            if self.reported & bit != 0 {
                if level.is_some() {
                    *dest = level;
                }
                *dest_charging = level.is_some() && charging;
            }
        }
    }
}

const HEADER: [u8; 4] = [0x04, 0x00, 0x04, 0x00];

/// If `data` is a battery packet (opcode 0x04), return the parsed levels.
pub fn parse_battery(data: &[u8]) -> Option<Battery> {
    if data.len() < 7 || data[..4] != HEADER || data[4..6] != [0x04, 0] {
        return None;
    }
    let count = data[6] as usize;
    if count == 0 || data.len() != 7 + count * 5 {
        return None;
    }
    let mut b = Battery::default();
    for &[component, _, raw, status, _] in data[7..].as_chunks::<5>().0 {
        if raw > 100 && raw != 0xFF {
            return None;
        }
        let (level, charging) = match component {
            1 => (&mut b.headphone, &mut b.headphone_charging),
            2 => (&mut b.right, &mut b.right_charging),
            4 => (&mut b.left, &mut b.left_charging),
            8 => (&mut b.case, &mut b.case_charging),
            _ => continue,
        };
        if b.reported & component != 0 {
            return None;
        }
        b.reported |= component;
        *level = (status != 4 && raw != 0xFF).then_some(raw);
        // Optimized Charge Limit (5) and Optimized Battery Charging (6) only identify policies.
        *charging = level.is_some() && status == 1;
    }
    Some(b)
}

/// In-ear state of one earbud, as reported by the AAP ear-detection packet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EarStatus {
    InEar,
    OutOfEar,
    InCase,
    Disconnected,
    /// 0x04 appeared during movement between resting states in iOS captures.
    /// Hold the previous state to avoid false auto-pauses.
    Transitional,
}

impl EarStatus {
    fn from_byte(b: u8) -> EarStatus {
        match b {
            0x00 => EarStatus::InEar,
            0x01 => EarStatus::OutOfEar,
            0x02 => EarStatus::InCase,
            0x03 => EarStatus::Disconnected,
            0x04 => EarStatus::Transitional,
            _ => EarStatus::OutOfEar, // anything unexpected
        }
    }
    pub fn in_ear(self) -> bool {
        self == EarStatus::InEar
    }
    /// True for the 0x04 in-motion value — callers should keep the prior state.
    pub fn is_transitional(self) -> bool {
        self == EarStatus::Transitional
    }
}

/// If `data` is an ear-detection packet (opcode 0x06), return the (primary,
/// secondary) earbud statuses. Which physical bud is "primary" varies, so
/// callers should treat them symmetrically (e.g. "is any bud in ear").
pub fn parse_ear_detection(data: &[u8]) -> Option<(EarStatus, EarStatus)> {
    if data.len() >= 8
        && data[..4] == HEADER
        && data[4..6] == [0x06, 0]
        && data[6] <= 4
        && data[7] <= 4
    {
        Some((EarStatus::from_byte(data[6]), EarStatus::from_byte(data[7])))
    } else {
        None
    }
}

/// In-motion reports retain the last worn state for microphone decoding.
pub fn in_ear_state(previous: [bool; 2], current: [EarStatus; 2]) -> [bool; 2] {
    std::array::from_fn(|i| {
        if current[i].is_transitional() {
            previous[i]
        } else {
            current[i].in_ear()
        }
    })
}

pub fn ear_status_state(previous: [EarStatus; 2], current: [EarStatus; 2]) -> [EarStatus; 2] {
    std::array::from_fn(|i| {
        if current[i].is_transitional() {
            previous[i]
        } else {
            current[i]
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EarAction {
    Pause,
    Resume,
}

pub fn ear_media_action(previous: [EarStatus; 2], current: [EarStatus; 2]) -> Option<EarAction> {
    use EarStatus::*;
    let ready =
        |state: [EarStatus; 2]| matches!(state, [InEar, InEar] | [InEar, InCase] | [InCase, InEar]);
    if ready(current) {
        (!ready(previous)).then_some(EarAction::Resume)
    } else if previous.into_iter().any(EarStatus::in_ear)
        && (ready(previous) || previous.map(EarStatus::in_ear) != current.map(EarStatus::in_ear))
    {
        Some(EarAction::Pause)
    } else {
        None
    }
}

fn metadata_fields(data: &[u8]) -> Option<[&str; 11]> {
    if data.len() < 11 || data[..4] != HEADER || data[4..6] != [0x1D, 0] {
        return None;
    }
    // The five-byte information header precedes UTF-8 fields; UUIDs follow field 10.
    let mut remaining = &data[11..];
    let mut strings = [""; 11];
    for field in &mut strings {
        let end = remaining.iter().position(|&b| b == 0)?;
        let value = std::str::from_utf8(&remaining[..end]).ok()?;
        if value.chars().any(char::is_control) {
            return None;
        }
        *field = value;
        remaining = &remaining[end + 1..];
    }
    Some(strings)
}

/// Locally match the case, left and right device-group rows. Missing or
/// ambiguous component identifiers must not suppress ordinary model updates.
pub fn parse_component_serials(data: &[u8]) -> Option<[&str; 3]> {
    let fields = metadata_fields(data)?;
    let serials = [fields[3], fields[8], fields[9]];
    for (i, serial) in serials.iter().enumerate() {
        if !(1..=20).contains(&serial.len())
            || !serial
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            || serial.bytes().all(|b| b == b'0')
            || serials[..i].contains(serial)
        {
            return None;
        }
    }
    Some(serials)
}

/// Model, public firmware version and serial from the information packet.
pub fn parse_metadata(data: &[u8]) -> Option<(String, String, String)> {
    let strings = metadata_fields(data)?;
    let model = strings[1].to_owned();
    let serial = strings[3].to_owned();
    let firmware = [strings[10], strings[4]]
        .into_iter()
        .find(|value| crate::device_models::firmware_major(value) > 0)
        .map(str::to_owned)
        .or_else(|| packed_release_firmware(strings[10]))
        .unwrap_or_default();
    if model.is_empty() && firmware.is_empty() {
        return None;
    }
    Some((model, firmware, serial))
}

fn packed_release_firmware(value: &str) -> Option<String> {
    // A noncanonical decimal must not qualify for an exact-build feature.
    if value.starts_with('0') || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let packed: u32 = value.parse().ok()?;
    let major = packed >> 20;
    if !(1..=99).contains(&major) || packed & 0xF != 0 {
        return None;
    }
    // Inferred from release reports 6357536=6B34, 6619472=6F21 and 9442752=9A348.
    // Unknown prerelease low-nibble values are deliberately not decoded.
    let branch = char::from(b'A' + ((packed >> 16) & 0xF) as u8);
    let build = (packed >> 4) & 0xFFF;
    Some(format!("{major}{branch}{build}"))
}

/// If `data` reports the listening mode (control command 0x09, id 0x0D),
/// return the mode value.
pub fn parse_anc_mode(data: &[u8]) -> Option<u8> {
    parse_control_value(data, 0x0D).filter(|mode| (1..=4).contains(mode))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_acceptance_requires_success_and_a_supported_version() {
        let mut reply = [1, 0, 4, 0, 0, 0, 1, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert!(service_accepted(&reply));
        assert!(!service_accepted(&reply[..17]));
        reply[8] = 3;
        assert!(service_accepted(&reply));
        for i in 0..10 {
            let mut invalid = reply;
            invalid[i] ^= 0x80;
            assert!(!service_accepted(&invalid));
        }
    }

    #[test]
    fn only_a_complete_peer_close_for_service_four_is_terminal() {
        assert!(is_service_close(&[2, 0, 4, 0, 0, 0]));
        assert!(is_service_close(&[2, 0, 4, 0, 0xab, 0xcd]));
        for data in [
            &[2, 0, 4, 0, 0][..],
            &[2, 0, 4, 0, 0, 0, 0],
            &[2, 1, 4, 0, 0, 0],
            &[2, 0, 0, 0, 0, 0],
            &[2, 0, 4, 1, 0, 0],
            &[4, 0, 4, 0, 0, 0],
            &SERVICE_CLOSE_REPLY,
        ] {
            assert!(!is_service_close(data));
        }
    }

    #[test]
    fn connected_hosts_require_a_complete_unique_list_before_replacing_state() {
        let report = [
            4, 0, 4, 0, 0x2e, 0, 1, 0, 2, 1, 2, 3, 4, 5, 6, 1, 0, 7, 8, 9, 10, 11, 12, 2, 0,
        ];
        let expected = vec![(0x010203040506, [1, 0]), (0x0708090a0b0c, [2, 0])];
        let mut previous = parse_connected_devices(&report).unwrap();
        assert_eq!(previous, expected);

        let mut malformed = Vec::new();
        malformed.extend((0..report.len()).map(|len| report[..len].to_vec()));
        for offset in 0..6 {
            let mut wrong_header = report;
            wrong_header[offset] ^= 0x80;
            malformed.push(wrong_header.to_vec());
        }
        for count in [0x80, 0xff] {
            let mut oversized = report;
            oversized[8] = count;
            malformed.push(oversized.to_vec());
        }
        for count in [0, 1] {
            let mut underreported = report;
            underreported[8] = count;
            malformed.push(underreported.to_vec());
        }
        let mut trailing = report.to_vec();
        trailing.push(0);
        malformed.push(trailing);
        let mut duplicate = report;
        duplicate[17..23].copy_from_slice(&report[9..15]);
        malformed.push(duplicate.to_vec());
        for value in [0, 0xff] {
            let mut placeholder = report;
            placeholder[9..15].fill(value);
            malformed.push(placeholder.to_vec());
        }

        for packet in malformed {
            if let Some(hosts) = parse_connected_devices(&packet) {
                previous = hosts;
            }
            assert_eq!(previous, expected, "packet={packet:02x?}");
        }

        let empty = [4, 0, 4, 0, 0x2e, 0, 1, 0, 0];
        previous = parse_connected_devices(&empty).unwrap();
        assert!(previous.is_empty());
    }

    #[test]
    fn ownership_requires_a_complete_single_byte_report() {
        let mut report = [4, 0, 4, 0, 9, 0, 6, 1, 0, 0, 0];
        assert_eq!(parse_audio_ownership(&report), Some(true));
        for size in 0..report.len() {
            assert_eq!(parse_audio_ownership(&report[..size]), None);
        }
        assert_eq!(parse_audio_ownership(&[&report[..], &[0]].concat()), None);
        for offset in 0..report.len() {
            let mut corrupt = report;
            corrupt[offset] ^= 0x80;
            assert_eq!(parse_audio_ownership(&corrupt), None);
        }
        for value in [0, 2] {
            report[7] = value;
            assert_eq!(parse_audio_ownership(&report), Some(false));
        }
    }

    #[test]
    fn incomplete_or_wide_reports_cannot_confirm_adaptive_mode() {
        let report = [4, 0, 4, 0, 9, 0, 0x0D, 4, 0, 0, 0];
        assert_eq!(parse_anc_mode(&report), Some(4));
        assert_eq!(parse_anc_mode(&report[..8]), None);
        for offset in [5, 6, 7, 8, 9, 10] {
            let mut corrupt = report;
            corrupt[offset] += 1;
            assert_eq!(parse_anc_mode(&corrupt), None);
        }
    }

    #[test]
    fn audio_source_reverses_the_address_and_preserves_mixed_activity() {
        let mut report = [4, 0, 4, 0, 0x0e, 0, 6, 5, 4, 3, 2, 1, 2];
        for activity in [0, 2, 3, 0x3f] {
            report[12] = activity;
            assert_eq!(
                parse_audio_source(&report),
                Some((0x010203040506, activity))
            );
        }
        for size in 0..report.len() {
            assert_eq!(parse_audio_source(&report[..size]), None);
        }
        assert_eq!(parse_audio_source(&[&report[..], &[0]].concat()), None);
        for offset in [0, 1, 2, 3, 4, 5, 12] {
            let mut corrupt = report;
            corrupt[offset] ^= 0x40;
            assert_eq!(parse_audio_source(&corrupt), None);
        }
        for value in [0xff, 0] {
            report[6..12].fill(value);
            assert_eq!(parse_audio_source(&report), None);
        }
        report[12] = 0;
        assert_eq!(parse_audio_source(&report), Some((0, 0)));
    }

    #[test]
    fn conversation_requires_exact_envelope_and_known_stage() {
        let mut report = [4, 0, 4, 0, 0x4b, 0, 2, 0, 1, 2];
        for size in 0..report.len() {
            assert_eq!(parse_conversational_awareness(&report[..size]), None);
        }
        let trailing = [&report[..], &[0]].concat();
        assert_eq!(parse_conversational_awareness(&trailing), None);
        for offset in 0..9 {
            let mut corrupt = report;
            corrupt[offset] ^= 1;
            assert_eq!(parse_conversational_awareness(&corrupt), None);
        }
        for stage in [1, 2, 3, 4, 6, 7, 8, 9, 10, 12] {
            report[9] = stage;
            assert_eq!(parse_conversational_awareness(&report), Some(stage));
        }
        for stage in [0, 5, 11, 13, 255] {
            report[9] = stage;
            assert_eq!(parse_conversational_awareness(&report), None);
        }
    }

    #[test]
    fn mac_source_identity_matches_tahoe_capture() {
        assert_eq!(&SOURCE_TYPE_MAC[..6], &[4, 0, 4, 0, 0x24, 0]);
        assert_eq!(
            u16::from_le_bytes(SOURCE_TYPE_MAC[6..8].try_into().unwrap()),
            2
        );
        assert_eq!(
            u16::from_le_bytes(SOURCE_TYPE_MAC[8..10].try_into().unwrap()) as usize,
            SOURCE_TYPE_MAC.len() - 10
        );
        assert_eq!(SOURCE_TYPE_MAC[10], 0x10);
    }

    // Pro 3/9A348 capture, before primary-bud handoff; no device identifiers.
    const CAPTURED_BATTERY: &[u8] = &[
        4, 0, 4, 0, 4, 0, 3, 4, 1, 93, 2, 1, 2, 1, 95, 1, 1, 8, 1, 99, 1, 1,
    ];

    #[test]
    fn captured_handoff_reorders_components_and_keeps_unavailable_case_history() {
        use ntpods_ipc::{BatteryObservation, Snapshot};
        for absent_level in [0, 255] {
            let mut state = Snapshot {
                connected: true,
                ..Snapshot::default()
            };
            parse_battery(CAPTURED_BATTERY)
                .unwrap()
                .apply_to_state(&mut state, 1000);
            assert!(state.battery.case_charging && state.battery.right_charging);
            let reordered = [
                4,
                0,
                4,
                0,
                4,
                0,
                3,
                2,
                1,
                95,
                2,
                1,
                4,
                1,
                93,
                2,
                1,
                8,
                1,
                absent_level,
                4,
                1,
            ];
            parse_battery(&reordered)
                .unwrap()
                .apply_to_state(&mut state, 2000);
            assert_eq!(
                (state.battery.left, state.battery.right, state.battery.case),
                (Some(93), Some(95), Some(99))
            );
            assert!(
                !state.battery.left_charging
                    && !state.battery.right_charging
                    && !state.battery.case_charging
            );
            let freshness = state.battery_freshness.unwrap();
            assert_eq!(
                freshness.case,
                BatteryObservation {
                    timestamp_ms: Some(1000),
                    connected_bud: false,
                    live: false,
                    present: Some(false),
                }
            );
            for ear in [freshness.left, freshness.right] {
                assert_eq!(
                    ear,
                    BatteryObservation {
                        timestamp_ms: Some(2000),
                        connected_bud: true,
                        live: true,
                        present: Some(true),
                    }
                );
            }
            assert_eq!(state.battery_timestamp_ms, Some(2000));
        }
    }

    #[test]
    fn reconnect_with_partial_report_does_not_refresh_omitted_components() {
        let mut state = ntpods_ipc::Snapshot {
            connected: true,
            ..Default::default()
        };
        parse_battery(CAPTURED_BATTERY)
            .unwrap()
            .apply_to_state(&mut state, 1000);
        crate::battery_ble::refresh_live(&mut state, 1000);
        state.connected = false;
        crate::battery_ble::refresh_live(&mut state, 1100);
        let before = state.battery_freshness.unwrap();
        assert!(!before.left.live && !before.right.live && !before.case.live);
        state.connected = true;
        crate::battery_ble::refresh_live(&mut state, 2000);
        assert_eq!(state.battery_freshness.unwrap(), before);

        parse_battery(&[4, 0, 4, 0, 4, 0, 1, 2, 1, 94, 2, 1])
            .unwrap()
            .apply_to_state(&mut state, 2100);
        crate::battery_ble::refresh_live(&mut state, 2100);
        let after = state.battery_freshness.unwrap();
        assert_eq!(after.left, before.left);
        assert_eq!(after.case, before.case);
        assert!(after.right.live && state.battery_live);
        assert_eq!(after.right.timestamp_ms, Some(2100));
        assert_eq!(
            (state.battery.left, state.battery.right, state.battery.case),
            (Some(93), Some(94), Some(99))
        );
    }

    #[test]
    fn battery_reports_require_exact_length_and_unique_known_components() {
        let mut packet = CAPTURED_BATTERY.to_vec();
        packet.push(0);
        assert!(parse_battery(&packet).is_none());
        for id in [1, 2, 4, 8] {
            let duplicate = [4, 0, 4, 0, 4, 0, 2, id, 1, 80, 2, 1, id, 1, 0, 4, 1];
            assert!(parse_battery(&duplicate).is_none());
        }
        let mixed = [4, 0, 4, 0, 4, 0, 2, 3, 1, 64, 1, 1, 2, 1, 80, 2, 1];
        assert_eq!(parse_battery(&mixed).unwrap().right, Some(80));
    }

    #[test]
    fn charge_policies_keep_the_level_and_clear_the_charging_indicator() {
        for policy in [5, 6] {
            let mut state = ntpods_ipc::Battery::default();
            for status in [1, policy] {
                parse_battery(&[4, 0, 4, 0, 4, 0, 1, 8, 1, 80, status, 1])
                    .unwrap()
                    .apply_to(&mut state);
                assert_eq!(state.case, Some(80));
                assert_eq!(state.case_charging, status == 1);
            }
        }
    }

    #[test]
    fn battery_reports_keep_absent_components_without_erasing_omitted_ones() {
        let mut state = ntpods_ipc::Battery {
            left: Some(60),
            right: Some(61),
            case: Some(90),
            case_charging: true,
            ..Default::default()
        };
        let packet = [4, 0, 4, 0, 4, 0, 2, 4, 1, 55, 2, 0, 8, 1, 255, 4, 0];
        parse_battery(&packet).unwrap().apply_to(&mut state);
        assert_eq!(state.left, Some(55));
        assert_eq!(state.right, Some(61));
        assert_eq!(state.case, Some(90));
        assert!(!state.case_charging);
        for length in 0..packet.len() {
            assert!(parse_battery(&packet[..length]).is_none());
        }
        for invalid in 101..255 {
            let mut bad = packet;
            bad[9] = invalid;
            assert!(parse_battery(&bad).is_none());
        }
        let mut bad_opcode = packet;
        bad_opcode[5] = 1;
        assert!(parse_battery(&bad_opcode).is_none());
        let unknown = [4, 0, 4, 0, 4, 0, 1, 1, 1, 255, 1, 0];
        let battery = parse_battery(&unknown).unwrap();
        assert_eq!(battery.headphone, None);
        assert!(!battery.headphone_charging);
    }

    #[test]
    fn metadata_uses_public_firmware_and_preserves_utf8_short_and_empty_fields() {
        let fields = [
            "Écouteurs",
            "A3063",
            "Apple Inc.",
            "EXAMPLE",
            "90.3431.6807",
            "",
            "1",
            "com.apple.accessory.updater",
            "LEFT",
            "RIGHT",
            "9A348",
        ];
        let mut packet = vec![4, 0, 4, 0, 0x1D, 0, 2, 0, 0, 4, 0];
        for field in fields {
            packet.extend_from_slice(field.as_bytes());
            packet.push(0);
        }
        let length = (packet.len() - 9) as u16;
        packet[7..9].copy_from_slice(&length.to_le_bytes());
        assert_eq!(
            parse_metadata(&packet),
            Some(("A3063".into(), "9A348".into(), "EXAMPLE".into()))
        );
        assert_eq!(
            parse_component_serials(&packet),
            Some(["EXAMPLE", "LEFT", "RIGHT"])
        );
        for length in 0..packet.len() {
            assert!(parse_metadata(&packet[..length]).is_none());
            assert!(parse_component_serials(&packet[..length]).is_none());
        }
        packet[5] = 1;
        assert!(parse_metadata(&packet).is_none());
        assert!(parse_component_serials(&packet).is_none());
    }

    #[test]
    fn invalid_component_serials_leave_model_and_version_available() {
        for left in [
            "",
            "000",
            "CASE",
            "RIGHT",
            "lower",
            "É",
            "123456789012345678901",
        ] {
            let fields = [
                "Pods", "A3063", "", "CASE", "", "", "", "", left, "RIGHT", "9B47",
            ];
            let mut packet = vec![4, 0, 4, 0, 0x1D, 0, 2, 0, 0, 4, 0];
            for field in fields {
                packet.extend_from_slice(field.as_bytes());
                packet.push(0);
            }
            assert!(parse_component_serials(&packet).is_none());
            assert_eq!(
                parse_metadata(&packet),
                Some(("A3063".into(), "9B47".into(), "CASE".into()))
            );
        }
    }

    #[test]
    fn metadata_normalizes_release_builds_without_using_internal_versions_as_a_major() {
        for (model, version1, version3, expected) in [
            ("A2084", "90.3431.6807", "6619472", "6F21"),
            ("A2084", "6F21", "6619472", "6F21"),
            ("A3063", "90.3431.6807", "9442752", "9A348"),
            ("A3063", "90.3431.6807", "9503472", "9B47"),
            ("A3063", "9A348", "9503472", "9A348"),
            ("A3063", "90.3431.6807", "09503472", ""),
            ("A3063", "90.3431.6807", "9503473", ""),
            ("A2084", "", "6357536", "6B34"),
            ("A3063", "9A348", "", "9A348"),
            ("A3063", "9A348", "9A5347a", "9A5347a"),
            ("A1523", "6.8.8", "", "6.8.8"),
            ("A3063", "90.3431.6807", "", ""),
            ("A3063", "6619472", "unknown", ""),
            ("A3063", "90.3431.6807", "6619473", ""),
            ("A3063", "90.3431.6807", "4294967296", ""),
            ("A3063", "90.3431.6807", "0", ""),
        ] {
            let fields = [
                "AirPods",
                model,
                "Apple Inc.",
                "EXAMPLE",
                version1,
                "",
                "1",
                "com.apple.accessory.updater",
                "LEFT",
                "RIGHT",
                version3,
            ];
            let mut packet = vec![4, 0, 4, 0, 0x1D, 0, 2, 0, 0, 4, 0];
            for field in fields {
                packet.extend_from_slice(field.as_bytes());
                packet.push(0);
            }
            assert_eq!(
                parse_metadata(&packet),
                Some((model.into(), expected.into(), "EXAMPLE".into()))
            );
        }
    }

    #[test]
    fn malformed_ear_reports_cannot_pause_playback_or_restart_the_microphone() {
        let mut packet = [4, 0, 4, 0, 6, 0, 0, 1];
        assert_eq!(
            parse_ear_detection(&packet),
            Some((EarStatus::InEar, EarStatus::OutOfEar))
        );
        for position in [6, 7] {
            for value in 5..=255 {
                let mut invalid = packet;
                invalid[position] = value;
                assert_eq!(parse_ear_detection(&invalid), None);
            }
        }
        packet[5] = 1;
        assert_eq!(parse_ear_detection(&packet), None);
    }

    #[test]
    fn adaptive_controls_match_android_rewrite_wire_format() {
        for strength in [0, 25, 50, 100] {
            let packet = device_control_command(0x2E, strength);
            assert_eq!(packet, [4, 0, 4, 0, 9, 0, 0x2E, strength as u8, 0, 0, 0]);
            assert_eq!(parse_device_control(&packet), Some((0x2E, strength)));
        }
    }

    #[test]
    fn ear_handoffs_reset_only_on_stable_state_changes() {
        use EarStatus::*;
        let mut previous = [true, true];
        for (reported, expected, changed) in [
            ([Transitional, InEar], [true, true], false),
            ([OutOfEar, InEar], [false, true], true),
            ([OutOfEar, InEar], [false, true], false),
            ([Transitional, InEar], [false, true], false),
            ([InEar, InEar], [true, true], true),
            ([InEar, OutOfEar], [true, false], true),
            ([OutOfEar, OutOfEar], [false, false], true),
            ([InCase, Disconnected], [false, false], false),
            ([Transitional, Transitional], [false, false], false),
            ([InEar, InEar], [true, true], true),
        ] {
            let current = in_ear_state(previous, reported);
            assert_eq!(current, expected);
            assert_eq!(current != previous, changed);
            previous = current;
        }
    }

    #[test]
    fn playback_accepts_either_worn_bud_only_with_an_explicitly_cased_partner() {
        use EarStatus::*;
        for first in [InEar, OutOfEar, InCase, Disconnected] {
            for second in [InEar, OutOfEar, InCase, Disconnected] {
                let current = [first, second];
                let expected =
                    matches!(current, [InEar, InEar] | [InEar, InCase] | [InCase, InEar])
                        .then_some(EarAction::Resume);
                assert_eq!(ear_media_action([Disconnected; 2], current), expected);
            }
        }
        for solo in [[InEar, InCase], [InCase, InEar]] {
            let removed = solo.map(|status| if status == InCase { OutOfEar } else { status });
            assert_eq!(ear_media_action([InEar; 2], solo), None);
            assert_eq!(ear_media_action(solo, [InEar; 2]), None);
            assert_eq!(
                ear_media_action([InEar; 2], removed),
                Some(EarAction::Pause)
            );
            assert_eq!(ear_media_action(removed, solo), Some(EarAction::Resume));
            assert_eq!(ear_media_action(solo, [InCase; 2]), Some(EarAction::Pause));
            assert_eq!(ear_media_action([InCase; 2], solo), Some(EarAction::Resume));
            let disconnected = removed.map(|status| {
                if status == OutOfEar {
                    Disconnected
                } else {
                    status
                }
            });
            assert_eq!(ear_media_action(removed, disconnected), None);
            assert_eq!(ear_media_action(solo, disconnected), Some(EarAction::Pause));
        }
    }

    #[test]
    fn transitional_reports_retain_case_identity_only_from_the_same_stable_history() {
        use EarStatus::*;
        for solo in [[InEar, InCase], [InCase, InEar]] {
            assert_eq!(ear_status_state(solo, [Transitional; 2]), solo);
            assert_eq!(
                ear_media_action(solo, ear_status_state(solo, [Transitional; 2])),
                None
            );
        }
        let unknown_partner = ear_status_state([Disconnected; 2], [InEar, Transitional]);
        assert_eq!(unknown_partner, [InEar, Disconnected]);
        assert_eq!(ear_media_action([Disconnected; 2], unknown_partner), None);
    }
    #[test]
    fn feature_status_requires_a_complete_known_reply() {
        let enabled = [4, 0, 4, 0, 9, 0, 0x28, 1, 0, 0, 0];
        let mut reply = enabled;
        assert_eq!(parse_feature_status(&reply, 0x28), Some(true));
        reply[7] = 2;
        assert_eq!(parse_feature_status(&reply, 0x28), Some(false));
        for value in [0, 3, 0xff] {
            reply[7] = value;
            assert_eq!(parse_feature_status(&reply, 0x28), None);
        }
        assert_eq!(parse_feature_status(&enabled, 0x26), None);
        for len in 0..enabled.len() {
            assert_eq!(parse_feature_status(&enabled[..len], 0x28), None);
        }
        reply = enabled;
        reply[5] = 1;
        assert_eq!(parse_feature_status(&reply, 0x28), None);
        reply = enabled;
        reply[4] = 0x58;
        assert_eq!(parse_feature_status(&reply, 0x28), None);
        for offset in 8..11 {
            reply = enabled;
            reply[offset] = 1;
            assert_eq!(parse_feature_status(&reply, 0x28), None);
        }
        let mut extra = enabled.to_vec();
        extra.push(0);
        assert_eq!(parse_feature_status(&extra, 0x28), None);
        assert_eq!(
            parse_feature_status(&device_control_command(0x2E, 1), 0x2E),
            None
        );
    }

    #[test]
    fn feature_helpers_preserve_the_ear_detection_encoding() {
        for (id, on, value) in [
            (0x0A, true, 2),
            (0x0A, false, 1),
            (0x1B, true, 1),
            (0x1B, false, 2),
            (0x28, true, 1),
            (0x28, false, 2),
            (0x2F, true, 1),
            (0x2F, false, 2),
        ] {
            let record = feature_command(id, on);
            assert_eq!(record, [4, 0, 4, 0, 9, 0, id, value, 0, 0, 0]);
            assert_eq!(parse_feature_status(&record, id), Some(on));
        }
    }

    #[test]
    fn device_controls_require_complete_known_records_and_keep_all_value_bytes() {
        let record = device_control_command(0x24, 0x0200);
        assert_eq!(record, [4, 0, 4, 0, 9, 0, 0x24, 0, 2, 0, 0]);
        assert_eq!(parse_device_control(&record), Some((0x24, 0x0200)));
        for length in 0..record.len() {
            assert_eq!(parse_device_control(&record[..length]), None);
        }
        let mut extra = record.to_vec();
        extra.push(0);
        assert_eq!(parse_device_control(&extra), None);
        for offset in 0..6 {
            let mut wrong_header = record;
            wrong_header[offset] ^= 0xFF;
            assert_eq!(parse_device_control(&wrong_header), None);
        }
        assert_eq!(parse_device_control(&device_control_command(0x03, 1)), None);
        assert_eq!(
            parse_device_control(&device_control_command(0x23, 0)),
            Some((0x23, 0))
        );
        for (id, raw) in [(0x23, 3), (0x28, 0x0101), (0x24, 0x00022301)] {
            assert_eq!(
                parse_device_control(&device_control_command(id, raw)),
                Some((id, raw))
            );
            assert!(!crate::device_settings::valid_control(id, raw));
        }
    }

    #[test]
    fn hold_reports_preserve_previous_actions_but_commands_use_only_current_actions() {
        let report = [4, 0, 4, 0, 9, 0, 0x16, 1, 5, 5, 1];
        assert_eq!(parse_device_control(&report), Some((0x16, 0x01050501)));
        assert!(!crate::device_settings::valid_control(0x16, 0x01050501));
        let current = crate::device_settings::current_control_value(
            0x16,
            parse_device_control(&report).unwrap().1,
        )
        .unwrap();
        assert_eq!(
            device_control_command(0x16, current),
            [4, 0, 4, 0, 9, 0, 0x16, 1, 5, 0, 0]
        );
        let mut opaque_previous = report;
        opaque_previous[9..].copy_from_slice(&[0, 255]);
        assert_eq!(
            parse_device_control(&opaque_previous),
            Some((0x16, 0xFF000501))
        );
        assert_eq!(
            crate::device_settings::current_control_value(0x16, 0xFF000501),
            Some(0x0501)
        );
        for (right, left) in [(0, 5), (1, 0), (2, 5), (1, 6), (255, 255)] {
            let mut malformed = report;
            malformed[7..9].copy_from_slice(&[right, left]);
            let (_, raw) = parse_device_control(&malformed).unwrap();
            assert!(crate::device_settings::current_control_value(0x16, raw).is_none());
        }
        for length in 0..report.len() {
            assert!(parse_device_control(&report[..length]).is_none());
        }
        let mut trailing = report.to_vec();
        trailing.push(0);
        assert!(parse_device_control(&trailing).is_none());
    }

    #[test]
    fn native_eq_matches_librepods_and_rejects_truncated_or_unknown_forms() {
        let eq = ntpods_ipc::Equalizer {
            mode: 2,
            low: 0,
            mid: 50,
            high: 100,
        };
        let packet = eq_command(eq);
        assert_eq!(packet, [4, 0, 4, 0, 0x63, 0, 5, 0, 1, 2, 0, 50, 100]);
        assert_eq!(parse_eq(&packet), Some(eq));
        for length in 0..packet.len() {
            assert_eq!(parse_eq(&packet[..length]), None);
        }
        for offset in 0..packet.len() {
            let mut malformed = packet;
            malformed[offset] = 0xFF;
            assert_eq!(parse_eq(&malformed), None, "offset={offset}");
        }
        let mut extra = packet.to_vec();
        extra.push(0);
        assert_eq!(parse_eq(&extra), None);
    }

    fn audio() -> Vec<u8> {
        let mut p = vec![0u8; 22];
        p[..8].copy_from_slice(&[4, 0, 4, 0, 0x58, 0, 1, 0]);
        p.extend_from_slice(&[180, 0, 0, 0, 3, 10, 11, 12]);
        p
    }
    #[test]
    fn microphone_payload_never_becomes_route_diagnostics() {
        let p = audio();
        assert!(is_microphone_message(&p));
        assert!(route_diag(&p).is_none());
        for n in 0..6 {
            assert!(!is_microphone_message(&p[..n]));
        }
    }
    #[test]
    fn routing_diagnostics_only_name_exact_smart_routing_shapes() {
        for (tag, len) in [(1, 3), (2, 4), (3, 14), (4, 3), (5, 3)] {
            let mut packet = vec![4, 0, 4, 0, 0x44, 0, len, 0, tag, 0];
            packet.resize(8 + len as usize, 0xff);
            assert_eq!(route_diag(&packet), Some((0x44, format!("tag={tag}"))));
            for index in [4, 6, 7, 8, 9] {
                let mut bad = packet.clone();
                bad[index] = if index == 4 { 0x52 } else { 0xff };
                assert_eq!(route_diag(&bad).unwrap().1, "payload redacted");
            }
            packet.pop();
            assert_eq!(route_diag(&packet).unwrap().1, "payload redacted");
        }
        assert_eq!(REQUEST_HOSTS, [4, 0, 4, 0, 0x2d, 0]);
    }

    #[test]
    fn routine_route_diagnostics_never_include_host_identity_or_payload() {
        let host = [
            4, 0, 4, 0, 0x2e, 0, 1, 0, 1, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 2, 6,
        ];
        assert_eq!(route_diag(&host), Some((0x2e, "hosts=1".into())));
        for opcode in [0x2b, 0x44, 0x52] {
            let mut packet = vec![4, 0, 4, 0, opcode, 0];
            packet.extend_from_slice(b"Private Phone 11:22:33:44:55:66");
            assert_eq!(
                route_diag(&packet),
                Some((opcode, "payload redacted".into()))
            );
        }
        for opcode in [0x2b, 0x2e, 0x44, 0x52] {
            for high_byte in [1, 0xff] {
                assert!(route_diag(&[4, 0, 4, 0, opcode, high_byte]).is_none());
            }
        }
    }
    #[test]
    fn rejects_every_truncated_audio_record_without_partial_delivery() {
        let p = audio();
        for n in 0..p.len() {
            assert_eq!(is_audio_packet(&p[..n]), n >= 8);
            let mut calls = 0;
            assert!(!for_each_au(&p[..n], |_, _| calls += 1));
            assert_eq!(calls, 0);
        }
        let mut received = Vec::new();
        assert!(is_audio_packet(&p));
        assert!(!is_audio_packet(&STOP_AUDIO));
        assert!(!is_audio_packet(&START_AUDIO));
        assert!(for_each_au(&p, |stamp, au| received.push((stamp, au.to_vec()))));
        assert_eq!(received, vec![(180, vec![10, 11, 12])]);
        let mut bad = p.clone();
        bad.extend_from_slice(&[0, 0, 0, 0, 255, 1]);
        assert!(!for_each_au(&bad, |_, _| panic!(
            "partially validated packet"
        )));
    }
    #[test]
    fn arbitrary_packet_lengths_do_not_panic() {
        let mut seed = 7u32;
        for n in 0..8193 {
            let p: Vec<u8> = (0..n)
                .map(|_| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    (seed >> 24) as u8
                })
                .collect();
            let _ = for_each_au(&p, |_, _| {});
            let _ = parse_battery(&p);
            let _ = parse_ear_detection(&p);
            let _ = parse_anc_mode(&p);
            let _ = parse_component_serials(&p);
            let _ = parse_conversational_awareness(&p);
            let _ = parse_audio_source(&p);
            let _ = parse_audio_ownership(&p);
        }
    }
}
