//! BLE lid invitations and paired battery reports. Keys come only from the AAP link.
use ntpods_ipc::{Battery, BatteryFreshness, BatteryObservation, Snapshot};
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    ptr,
};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::*;

pub const REQUEST_KEYS: [u8; 8] = [4, 0, 4, 0, 0x30, 0, 5, 0];
const KEYS_HEADER: [u8; 6] = [4, 0, 4, 0, 0x31, 0];
// Closed-case reports on Pro 3 can arrive roughly a minute apart.
pub const FRESH_MS: u64 = 90_000;
const INVITATION_ABSENCE_MS: u64 = 30_000;
const EARBUD_MODELS: [u16; 11] = [
    0x0220, 0x0f20, 0x1320, 0x1920, 0x1b20, 0x0e20, 0x1420, 0x2420, 0x2720, 0x3020, 0x3620,
];

#[derive(Default)]
pub struct Invitations([InvitationVisit; EARBUD_MODELS.len()]);

#[derive(Clone, Copy, Default)]
struct InvitationVisit {
    last_seen_ms: Option<u64>,
    lid_open: bool,
    offered: bool,
}

impl Invitations {
    pub fn observe(
        &mut self,
        manufacturer: &[u8],
        now_ms: u64,
        already_paired: impl FnOnce() -> bool,
    ) -> Option<(u16, bool)> {
        let data = proximity_record(manufacturer)?;
        if data[2] != 1 {
            return None;
        }
        let model = u16::from_be_bytes([data[3], data[4]]);
        let index = EARBUD_MODELS
            .iter()
            .position(|candidate| *candidate == model)?;
        if data[5] & 0x44 == 0 {
            return None;
        }
        // Both buds can advertise with different private addresses.
        let visit = &mut self.0[index];
        if data[8] & 8 != 0 && !visit.lid_open {
            return None;
        }
        // Paired case reports must not change another case's invitation.
        if already_paired() {
            return None;
        }
        if visit
            .last_seen_ms
            .is_none_or(|at| now_ms.saturating_sub(at) >= INVITATION_ABSENCE_MS)
        {
            visit.offered = false;
        }
        visit.last_seen_ms = Some(now_ms);
        if data[8] & 8 != 0 {
            visit.offered = false;
            let was_open = std::mem::replace(&mut visit.lid_open, false);
            return was_open.then_some((model, false));
        }
        visit.lid_open = true;
        if visit.offered {
            return None;
        }
        visit.offered = true;
        Some((model, true))
    }
}

// Queued callbacks must not give an old sample another 90 seconds of life.
pub fn observation_time(stamp: Option<u64>, now_ms: u64) -> Option<u64> {
    let stamp = stamp?;
    (now_ms.checked_sub(stamp)? < FRESH_MS).then_some(stamp)
}

#[derive(Clone, Copy, Default)]
pub struct Cache(Option<(u64, Battery, BatteryFreshness)>);

impl Cache {
    pub fn observe(&mut self, battery: Battery, at_ms: u64) {
        self.observe_report(battery, at_ms, true);
    }

    fn observe_report(&mut self, battery: Battery, at_ms: u64, headphone: bool) {
        if self.0.is_none_or(|(previous, _, _)| at_ms >= previous) {
            let (at, levels, freshness) = self.0.get_or_insert_with(Default::default);
            merge_report(
                levels,
                freshness,
                battery,
                BatteryFreshness {
                    left: observation(battery.left, at_ms),
                    right: observation(battery.right, at_ms),
                    case: observation(battery.case, at_ms),
                    headphone: if headphone {
                        observation(battery.headphone, at_ms)
                    } else {
                        BatteryObservation::default()
                    },
                },
            );
            *at = at_ms;
        }
    }

    pub fn restore(&self, state: &mut Snapshot, now_ms: u64) -> bool {
        self.restore_as(state, now_ms, "ble")
    }

    fn restore_as(&self, state: &mut Snapshot, now_ms: u64, source: &str) -> bool {
        let Some((at, battery, observations)) = self.0 else {
            return false;
        };
        // A control connection can report only the buds. Retain the case sample
        // from this pair's cache without carrying nearby presence or charging forward.
        let mut retained_case = false;
        if let (Some(level), Some(stamp)) = (battery.case, observations.case.timestamp_ms) {
            let age = &mut state
                .battery_freshness
                .get_or_insert_with(Default::default)
                .case;
            let live_aap_case = state.connected
                && !state.link_stale
                && state.battery_source == "aap"
                && state.battery.case.is_some()
                && age.live
                && age.present != Some(false)
                && age
                    .timestamp_ms
                    .is_some_and(|old| old <= now_ms && now_ms - old < FRESH_MS);
            if !live_aap_case
                && stamp <= now_ms
                && (state.battery.case.is_none() || age.timestamp_ms.is_none_or(|old| stamp > old))
            {
                state.battery.case = Some(level);
                state.battery.case_charging = false;
                age.timestamp_ms = Some(stamp);
                age.live = false;
                retained_case = true;
            }
        }
        let invalidated = state.battery_freshness.is_some_and(|freshness| {
            [
                freshness.left,
                freshness.right,
                freshness.case,
                freshness.headphone,
            ]
            .iter()
            .all(|part| part.present.is_none())
        });
        if (state.connected && !state.link_stale)
            || now_ms < at
            || now_ms - at >= FRESH_MS
            || state.battery_timestamp_ms.is_some_and(|current| {
                current > at
                    || (current == at
                        && ((state.battery_source == source && !invalidated)
                            || (source == "ble_case" && state.battery_source != source)))
            })
        {
            return retained_case;
        }
        merge_report(
            &mut state.battery,
            state.battery_freshness.get_or_insert_with(Default::default),
            battery,
            observations,
        );
        state.battery_source = source.into();
        state.battery_timestamp_ms = Some(at);
        refresh_live(state, now_ms);
        true
    }
}

/// Associated by the selected pair's advertising key and layout, never by its IRK.
#[derive(PartialEq, Eq)]
pub struct CaseReport {
    pub battery: Battery,
    block: [u8; 16],
}

#[derive(Default)]
pub struct CaseCache {
    mac: u64,
    last_block: Option<[u8; 16]>,
    cache: Cache,
}

impl CaseCache {
    pub fn observe(&mut self, mac: u64, report: CaseReport, at_ms: u64) -> bool {
        if self.mac != mac {
            *self = Self {
                mac,
                ..Self::default()
            };
        }
        // Repeated platform callbacks are not new samples, even after expiry or address rotation.
        if self.last_block == Some(report.block) {
            return false;
        }
        if self
            .cache
            .0
            .is_some_and(|(previous, _, _)| at_ms < previous)
        {
            return false;
        }
        self.last_block = Some(report.block);
        self.cache.observe_report(report.battery, at_ms, false);
        true
    }

    pub fn restore(&self, mac: u64, state: &mut Snapshot, now_ms: u64) -> bool {
        self.mac == mac
            && case_model(&state.model)
            && self.cache.restore_as(state, now_ms, "ble_case")
    }
}

fn case_model(model: &str) -> bool {
    ["A3063", "A3064", "A3065"]
        .iter()
        .any(|m| model.trim().eq_ignore_ascii_case(m))
}

pub fn is_case_advertisement(mut data: &[u8]) -> bool {
    while data.len() >= 2 {
        if data[..2] == [7, 17] {
            return true;
        }
        let Some(rest) = data.get(data[1] as usize + 2..) else {
            break;
        };
        data = rest;
    }
    false
}

fn case_record(mut data: &[u8]) -> Option<&[u8]> {
    if data.len() > 254 {
        return None;
    }
    let mut found = None;
    while !data.is_empty() {
        let size = *data.get(1)? as usize + 2;
        let record = data.get(..size)?;
        if record[0] == 7 {
            if found.is_some() || record.len() != 19 || record[2] != 6 {
                return None;
            }
            found = Some(record);
        }
        data = &data[size..];
    }
    found
}

/// Call while holding the same key lock used through case decode and acceptance.
pub fn replace_keys(current: &mut Option<Keys>, next: Option<Keys>, cache: &mut CaseCache) -> bool {
    if *current == next {
        return false;
    }
    *cache = CaseCache::default();
    *current = next;
    true
}

fn merge_report(
    battery: &mut Battery,
    freshness: &mut BatteryFreshness,
    report: Battery,
    observations: BatteryFreshness,
) {
    for (value, charging, observation, dest, dest_charging, age) in [
        (
            report.left,
            report.left_charging,
            observations.left,
            &mut battery.left,
            &mut battery.left_charging,
            &mut freshness.left,
        ),
        (
            report.right,
            report.right_charging,
            observations.right,
            &mut battery.right,
            &mut battery.right_charging,
            &mut freshness.right,
        ),
        (
            report.case,
            report.case_charging,
            observations.case,
            &mut battery.case,
            &mut battery.case_charging,
            &mut freshness.case,
        ),
        (
            report.headphone,
            report.headphone_charging,
            observations.headphone,
            &mut battery.headphone,
            &mut battery.headphone_charging,
            &mut freshness.headphone,
        ),
    ] {
        if observation.present.is_none() {
            continue;
        }
        let newer = value.is_some() && observation.timestamp_ms >= age.timestamp_ms;
        if newer {
            *dest = value;
            age.timestamp_ms = observation.timestamp_ms;
        }
        // A newer complete BLE report may mark a part absent while its cached
        // percentage still belongs to an earlier report.
        age.present = observation.present;
        age.connected_bud = false;
        age.live = newer && observation.live;
        *dest_charging = age.live && charging;
    }
}

pub fn invalidate(state: &mut Snapshot) {
    state.battery_live = false;
    let freshness = state.battery_freshness.get_or_insert_with(Default::default);
    for (age, charging) in [
        (&mut freshness.left, &mut state.battery.left_charging),
        (&mut freshness.right, &mut state.battery.right_charging),
        (&mut freshness.case, &mut state.battery.case_charging),
        (
            &mut freshness.headphone,
            &mut state.battery.headphone_charging,
        ),
    ] {
        age.live = false;
        age.connected_bud = false;
        age.present = None;
        *charging = false;
    }
}

fn observation(value: Option<u8>, at_ms: u64) -> BatteryObservation {
    BatteryObservation {
        timestamp_ms: value.map(|_| at_ms),
        connected_bud: false,
        live: value.is_some(),
        present: Some(value.is_some()),
    }
}

pub fn scan_allowed(opt_in: bool, connected: bool, capture: bool, uplink: bool) -> bool {
    !capture && !uplink && (opt_in || !connected)
}

// Deliberately no Debug/Serialize: these keys never belong in logs or IPC.
#[derive(Clone, PartialEq, Eq)]
pub struct Keys {
    pub mac: u64,
    irk: [u8; 16],
    encryption: [u8; 16],
}

#[derive(Debug, PartialEq, Eq)]
pub struct Report {
    pub battery: Battery,
    pub both_in_case: bool,
    pub lid_closed: Option<bool>,
    pub(crate) headset: bool,
    position: Option<BudPosition>,
    connection: u8,
    // Two unnamed host slots in the Pro 3 proximity block. Diagnostic only.
    pub(crate) routing_slots: Option<[u8; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BudPosition {
    Docked,
    Removed,
    Worn,
}

impl Report {
    pub fn removed(&self) -> Option<bool> {
        self.position.map(|p| p != BudPosition::Docked)
    }

    pub fn worn(&self) -> bool {
        self.position == Some(BudPosition::Worn)
    }

    pub fn audio_idle(&self) -> bool {
        // LibrePods ConnectionState: disconnected or idle. Unknown states may be busy.
        matches!(self.connection, 0x00 | 0x04)
    }
}

#[derive(Default)]
pub struct PairedLidTransitions {
    mac: u64,
    lid_open: Option<bool>,
    last_seen_ms: Option<u64>,
    sequence: u64,
}

impl PairedLidTransitions {
    pub fn observe(
        &mut self,
        mac: u64,
        lid_closed: Option<bool>,
        bonded: bool,
        at_ms: u64,
    ) -> Option<(bool, u64)> {
        let lid_open = !lid_closed?;
        if self.mac != mac {
            self.mac = mac;
            self.lid_open = None;
            self.last_seen_ms = None;
        }
        if self.last_seen_ms.is_some_and(|last| at_ms <= last) {
            return None;
        }
        self.last_seen_ms = Some(at_ms);
        if !bonded {
            self.lid_open = None;
            return None;
        }
        if self.lid_open == Some(lid_open) {
            return None;
        }
        self.lid_open = Some(lid_open);
        self.sequence += 1;
        Some((lid_open, self.sequence))
    }
}

pub fn is_key_response(data: &[u8]) -> bool {
    data.starts_with(&KEYS_HEADER)
}

pub fn parse_keys(mac: u64, data: &[u8]) -> Option<Keys> {
    if mac == 0
        || mac > 0xffff_ffff_ffff
        || !is_key_response(data)
        || data.len() != 47
        || data[6] != 2
    {
        return None;
    }
    let mut irk = None;
    let mut encryption = None;
    for record in data[7..].chunks_exact(20) {
        if record[1..4] != [0, 16, 0] {
            return None;
        }
        let value: [u8; 16] = record[4..].try_into().ok()?;
        if value == [0; 16] {
            return None;
        }
        match record[0] {
            1 if irk.is_none() => irk = Some(value),
            4 if encryption.is_none() => encryption = Some(value),
            _ => return None,
        }
    }
    Some(Keys {
        mac,
        irk: irk?,
        encryption: encryption?,
    })
}

fn aes_block(key: &[u8; 16], input: &[u8; 16], decrypt: bool) -> Option<[u8; 16]> {
    unsafe {
        let mut algorithm = ptr::null_mut();
        if BCryptOpenAlgorithmProvider(&mut algorithm, BCRYPT_AES_ALGORITHM, ptr::null(), 0) < 0 {
            return None;
        }
        let mode: Vec<u16> = "ChainingModeECB\0".encode_utf16().collect();
        let mut handle = ptr::null_mut();
        let result = (|| {
            if BCryptSetProperty(
                algorithm,
                BCRYPT_CHAINING_MODE,
                mode.as_ptr().cast(),
                (mode.len() * 2) as u32,
                0,
            ) < 0
            {
                return None;
            }
            if BCryptGenerateSymmetricKey(
                algorithm,
                &mut handle,
                ptr::null_mut(),
                0,
                key.as_ptr(),
                16,
                0,
            ) < 0
            {
                return None;
            }
            let mut output = [0; 16];
            let mut written = 0;
            let operation = if decrypt {
                BCryptDecrypt
            } else {
                BCryptEncrypt
            };
            let status = operation(
                handle,
                input.as_ptr(),
                16,
                ptr::null(),
                ptr::null_mut(),
                0,
                output.as_mut_ptr(),
                16,
                &mut written,
                0,
            );
            (status >= 0 && written == 16).then_some(output)
        })();
        if !handle.is_null() {
            BCryptDestroyKey(handle);
        }
        BCryptCloseAlgorithmProvider(algorithm, 0);
        result
    }
}

impl Keys {
    // A replacement of either key invalidates the PC's previous case search.
    pub(crate) fn case_binding(&self) -> Option<[u8; 32]> {
        let mut data = b"NTPods case search v1".to_vec();
        data.extend_from_slice(&self.mac.to_le_bytes());
        data.extend_from_slice(&self.encryption);
        let mut binding = [0; 32];
        let status = unsafe {
            BCryptHash(
                BCRYPT_HMAC_SHA256_ALG_HANDLE,
                self.irk.as_ptr(),
                self.irk.len() as u32,
                data.as_ptr(),
                data.len() as u32,
                binding.as_mut_ptr(),
                binding.len() as u32,
            )
        };
        wipe(&mut data);
        (status >= 0).then_some(binding)
    }

    pub fn decode_case(&self, mac: u64, model: &str, manufacturer: &[u8]) -> Option<CaseReport> {
        if mac != self.mac || !case_model(model) {
            return None;
        }
        let record = case_record(manufacturer)?;
        let block = aes_block(&self.encryption, record[3..].try_into().ok()?, true)?;
        if block[..2] != [0x29, 0x20]
            || block[2] & 0xf0 != 0
            || [block[8], block[10], block[11]] != [0, 0, 0]
        {
            return None;
        }
        let component = |raw: u8| {
            if raw == 0xff {
                Some((None, false))
            } else {
                let level = raw & 0x7f;
                (level <= 100).then_some((Some(level), raw & 0x80 != 0))
            }
        };
        let (case, case_charging) = component(block[3])?;
        let (left, left_charging) = component(block[4])?;
        let (right, right_charging) = component(block[5])?;
        Some(CaseReport {
            battery: Battery {
                left,
                right,
                case,
                left_charging,
                right_charging,
                case_charging,
                ..Default::default()
            },
            block,
        })
    }

    pub fn matches_address(&self, address: u64) -> bool {
        if address > 0xffff_ffff_ffff || (address >> 46) != 1 {
            return false;
        }
        let address = address.to_be_bytes();
        let mut key = self.irk;
        key.reverse();
        let mut input = [0; 16];
        input[13..].copy_from_slice(&address[2..5]);
        aes_block(&key, &input, false).is_some_and(|output| output[13..] == address[5..])
    }

    pub fn decode(&self, mac: u64, address: u64, manufacturer: &[u8]) -> Option<Report> {
        let data = proximity_record(manufacturer)?;
        if data[2] != 1 || mac != self.mac || !self.matches_address(address) {
            return None;
        }
        let model = u16::from_be_bytes([data[3], data[4]]);
        let headset = matches!(model, 0x0a20 | 0x1f20);
        if !headset && !EARBUD_MODELS.contains(&model) {
            return None;
        }
        let encrypted = data[11..].try_into().ok()?;
        let plain = aes_block(&self.encryption, &encrypted, true)?;
        let primary_left = data[5] & 0x20 != 0;
        if headset {
            // LibrePods 34076c85 linux/battery.hpp: Max uses the first available slot.
            let slots = [
                component(plain[if primary_left { 1 } else { 2 }])?,
                component(plain[if primary_left { 2 } else { 1 }])?,
                component(plain[3])?,
            ];
            let (headphone, headphone_charging) = slots
                .into_iter()
                .find(|(level, _)| level.is_some())
                .unwrap_or((None, false));
            return Some(Report {
                battery: Battery {
                    headphone,
                    headphone_charging,
                    ..Default::default()
                },
                both_in_case: false,
                lid_closed: None,
                headset: true,
                position: None,
                connection: data[10],
                routing_slots: None,
            });
        }
        let (left, left_charging) = component(plain[if primary_left { 1 } else { 2 }])?;
        let (right, right_charging) = component(plain[if primary_left { 2 } else { 1 }])?;
        let (case, case_charging) = component(plain[3])?;
        let both_in_case = data[5] & 4 != 0;
        let lid_closed = (data[5] & 0x44 != 0).then_some(data[8] & 8 != 0);
        let position = if both_in_case {
            (left.is_some() || right.is_some()).then_some(BudPosition::Docked)
        } else if lid_closed == Some(true) {
            None
        } else {
            // Work in advertising order. Only a live, noncharging slot can confirm
            // removal. The remaining bud may still advertise after its partner vanishes.
            let primary_docked = data[5] & 0x40 != 0;
            let one_docked = data[5] & 0x10 != 0;
            let other_docked = primary_docked ^ one_docked;
            let primary_out = !primary_docked && matches!(plain[1], 1..=100);
            let other_out = !other_docked && matches!(plain[2], 1..=100);
            // LibrePods Linux swaps the in-ear bits when the advertiser is in the case.
            let other_ear = if primary_docked { 0x02 } else { 0x08 };
            if (primary_out && data[5] & 0x02 != 0) || (other_out && data[5] & other_ear != 0) {
                Some(BudPosition::Worn)
            } else {
                (primary_out || other_out).then_some(BudPosition::Removed)
            }
        };
        Some(Report {
            battery: Battery {
                left,
                right,
                case,
                left_charging,
                right_charging,
                case_charging,
                ..Default::default()
            },
            both_in_case,
            lid_closed,
            headset: false,
            position,
            connection: data[10],
            routing_slots: (model == 0x2720).then_some([plain[10] & 15, plain[10] >> 4]),
        })
    }

    pub fn load(mac: u64) -> Option<Self> {
        Self::load_at(&key_directory()?, mac)
    }

    fn load_at(directory: &Path, mac: u64) -> Option<Self> {
        if mac == 0 || mac > 0xffff_ffff_ffff {
            return None;
        }
        let path = key_path(directory, mac);
        if path.try_exists().ok()? {
            return Self::load_file(&path, mac);
        }
        let keys = Self::load_file(&directory.join("ble-battery-keys.dat"), mac)?;
        // Retain the legacy file so switching pairs or a failed migration loses no keys.
        let _ = keys.save_at(directory);
        Some(keys)
    }

    fn load_file(path: &Path, mac: u64) -> Option<Self> {
        let mut data = Vec::new();
        std::fs::File::open(path)
            .ok()?
            .take(4097)
            .read_to_end(&mut data)
            .ok()?;
        let mut plain = dpapi(&data, false).ok()?;
        let result = (|| {
            if plain.len() != 44
                || &plain[..4] != b"NBK1"
                || u64::from_le_bytes(plain[4..12].try_into().ok()?) != mac
            {
                return None;
            }
            let keys = Self {
                mac,
                irk: plain[12..28].try_into().ok()?,
                encryption: plain[28..44].try_into().ok()?,
            };
            (mac != 0
                && mac <= 0xffff_ffff_ffff
                && keys.irk != [0; 16]
                && keys.encryption != [0; 16])
                .then_some(keys)
        })();
        wipe(&mut plain);
        result
    }

    pub fn save(&self) -> io::Result<()> {
        let directory = key_directory()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "local profile unavailable"))?;
        self.save_at(&directory)
    }

    fn save_at(&self, directory: &Path) -> io::Result<()> {
        let mut plain = Vec::with_capacity(44);
        plain.extend_from_slice(b"NBK1");
        plain.extend_from_slice(&self.mac.to_le_bytes());
        plain.extend_from_slice(&self.irk);
        plain.extend_from_slice(&self.encryption);
        let protected = dpapi(&plain, true);
        wipe(&mut plain);
        let protected = protected?;
        std::fs::create_dir_all(directory)?;
        let path = key_path(directory, self.mac);
        let temporary = path.with_extension("tmp");
        std::fs::write(&temporary, protected)?;
        let result = std::fs::rename(&temporary, path);
        if result.is_err() {
            let _ = std::fs::remove_file(temporary);
        }
        result
    }
}

fn key_directory() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("NTPods"))
}

fn key_path(directory: &Path, mac: u64) -> PathBuf {
    directory.join(format!("ble-battery-keys-{mac:012x}.dat"))
}

fn wipe(bytes: &mut [u8]) {
    for byte in bytes {
        unsafe {
            ptr::write_volatile(byte, 0);
        }
    }
}

pub(crate) fn dpapi(data: &[u8], protect: bool) -> io::Result<Vec<u8>> {
    if data.is_empty() || data.len() > 4096 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid protected-key length",
        ));
    }
    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        let ok = if protect {
            CryptProtectData(
                &input,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let bytes = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let result = if bytes.len() <= 4096 {
            Ok(bytes.to_vec())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid unprotected-key length",
            ))
        };
        wipe(bytes);
        LocalFree(output.pbData.cast());
        result
    }
}

fn component(raw: u8) -> Option<(Option<u8>, bool)> {
    match raw & 0x7f {
        127 => Some((None, false)),
        level @ 0..=100 => Some((Some(level), raw & 0x80 != 0)),
        _ => None,
    }
}

fn proximity_record(mut data: &[u8]) -> Option<&[u8]> {
    if data.len() > 254 {
        return None;
    }
    let mut found = None;
    while !data.is_empty() {
        if data.len() < 2 {
            return None;
        }
        let length = data[1] as usize + 2;
        if length > data.len() {
            return None;
        }
        if data[0] == 7 {
            if length != 27 || found.is_some() {
                return None;
            }
            found = Some(&data[..length]);
        }
        data = &data[length..];
    }
    found
}

pub fn refresh_live(state: &mut Snapshot, now: u64) -> bool {
    let source_live = match state.battery_source.as_str() {
        "aap" => state.connected && !state.link_stale && state.battery_timestamp_ms.is_some(),
        "ble" | "ble_case" => state
            .battery_timestamp_ms
            .is_some_and(|at| now >= at && now - at < FRESH_MS),
        _ => false,
    };
    let mut changed = false;
    let live = if let Some(freshness) = &mut state.battery_freshness {
        let mut any_live = false;
        for (value, age) in [
            (state.battery.left, &mut freshness.left),
            (state.battery.right, &mut freshness.right),
            (state.battery.case, &mut freshness.case),
            (state.battery.headphone, &mut freshness.headphone),
        ] {
            let live = age.live
                && source_live
                && value.is_some()
                && age
                    .timestamp_ms
                    .is_some_and(|at| now >= at && now - at < FRESH_MS);
            changed |= age.live != live;
            age.live = live;
            // Only a new report from the current AAP link can reestablish presence.
            if age.connected_bud && (!state.connected || state.link_stale
                || value.is_none() || age.present != Some(true)
                || age.timestamp_ms.is_none_or(|at| at > now))
            {
                age.connected_bud = false;
                changed = true;
            }
            any_live |= live;
        }
        any_live
    } else {
        source_live
    };
    changed |= state.battery_live != live;
    state.battery_live = live;
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    const CASE_PLAIN: [u8; 16] = [
        0x29, 0x20, 0x0a, 0x3d, 0xde, 0xdd, 0x51, 0x0b, 0, 0, 0, 0, 0xf7, 0x82, 0x16, 0,
    ];

    fn case_keys() -> Keys {
        Keys {
            encryption: std::array::from_fn(|i| i as u8),
            ..keys()
        }
    }

    fn case_advertisement(plain: [u8; 16]) -> Vec<u8> {
        let mut data = vec![7, 17, 6];
        data.extend(aes_block(&case_keys().encryption, &plain, false).unwrap());
        data
    }

    fn case_report(plain: [u8; 16]) -> CaseReport {
        case_keys()
            .decode_case(keys().mac, "A3063", &case_advertisement(plain))
            .unwrap()
    }

    #[test]
    fn case_layout_decodes_independent_cipher_fixture_without_bud_identity_or_lid_authority() {
        // stuffz/airpods 8bd0354: public test key 00..0f and redacted Pro 3 plaintext;
        // ciphertext independently produced by .NET AES-ECB, not this helper.
        let data = [
            7, 17, 6, 0xae, 0xa2, 0x48, 0x93, 0x3e, 0x21, 0x59, 0x87, 0x2f, 0x2c, 0x5a, 0xe5, 0xc8,
            0xbf, 0x0f, 0x31,
        ];
        let k = case_keys();
        for model in ["A3063", "A3064", "A3065"] {
            let report = k.decode_case(k.mac, model, &data).unwrap();
            assert_eq!(
                report.battery,
                Battery {
                    left: Some(94),
                    right: Some(93),
                    case: Some(61),
                    left_charging: true,
                    right_charging: true,
                    ..Default::default()
                }
            );
            assert_eq!(report.block, CASE_PLAIN);
        }
        assert!(k.decode(k.mac, 0x5a162b91d1cd, &data).is_none());
        assert!(k.decode_case(k.mac + 1, "A3063", &data).is_none());
        for model in ["", "AirPods Pro 3", "A2084", "A3047", "unknown"] {
            assert!(k.decode_case(k.mac, model, &data).is_none());
        }
        let foreign = Keys {
            encryption: [0x42; 16],
            ..k.clone()
        };
        assert!(foreign.decode_case(k.mac, "A3063", &data).is_none());
    }

    #[test]
    fn case_layout_rejects_malformed_records_and_percentages_but_keeps_opaque_bytes() {
        let k = case_keys();
        let data = case_advertisement(CASE_PLAIN);
        for size in 0..data.len() {
            assert!(k.decode_case(k.mac, "A3063", &data[..size]).is_none());
        }
        for (at, value) in [(0, 8), (1, 16), (1, 18), (2, 1), (2, 7)] {
            let mut bad = data.clone();
            bad[at] = value;
            assert!(k.decode_case(k.mac, "A3063", &bad).is_none());
        }
        for (at, value) in [(0, 0x28), (1, 0x21), (2, 0x10), (8, 1), (10, 1), (11, 1)] {
            let mut bad = CASE_PLAIN;
            bad[at] = value;
            assert!(k
                .decode_case(k.mac, "A3063", &case_advertisement(bad))
                .is_none());
        }
        for at in 3..=5 {
            for level in 0..=255u8 {
                let mut plain = CASE_PLAIN;
                plain[at] = level;
                assert_eq!(
                    k.decode_case(k.mac, "A3063", &case_advertisement(plain))
                        .is_some(),
                    level == 255 || level & 127 <= 100
                );
            }
        }
        for at in [6, 7, 9, 12, 13, 14, 15] {
            for value in [0, 1, 0x7f, 0x80, 0xff] {
                let mut changed = CASE_PLAIN;
                changed[at] = value;
                assert!(k
                    .decode_case(k.mac, "A3063", &case_advertisement(changed))
                    .is_some());
            }
        }
        for compound in [
            [vec![0x10, 1, 0x42], data.clone()].concat(),
            [data.clone(), vec![0x15, 0]].concat(),
        ] {
            assert!(is_case_advertisement(&compound));
            assert!(k.decode_case(k.mac, "A3063", &compound).is_some());
        }
        for malformed in [
            [data.clone(), data.clone()].concat(),
            [data.clone(), advertisement(0x24, [50, 50, 50])].concat(),
            [data.clone(), vec![0x15, 1]].concat(),
            [data.clone(), vec![0x15]].concat(),
            [data.clone(), vec![0x15, 235], vec![0; 235]].concat(),
        ] {
            assert!(is_case_advertisement(&malformed));
            assert!(k.decode_case(k.mac, "A3063", &malformed).is_none());
        }
    }

    #[test]
    fn replacement_and_malformed_keys_clear_case_history_and_duplicate_suppression() {
        let first = case_keys();
        let mut current = Some(first.clone());
        let mut cache = CaseCache::default();
        let mut state = Snapshot {
            model: "A3063".into(),
            ..Default::default()
        };
        cache.observe(first.mac, case_report(CASE_PLAIN), 1000);
        assert!(!replace_keys(&mut current, Some(first.clone()), &mut cache));
        assert!(!cache.observe(first.mac, case_report(CASE_PLAIN), 1100));
        let mut second = first.clone();
        second.encryption[0] ^= 1;
        assert!(replace_keys(&mut current, Some(second.clone()), &mut cache));
        assert!(!cache.restore(first.mac, &mut state, 1100));
        assert!(current
            .as_ref()
            .unwrap()
            .decode_case(first.mac, "A3063", &case_advertisement(CASE_PLAIN))
            .is_none());
        assert!(replace_keys(&mut current, None, &mut cache));
        assert!(!cache.restore(first.mac, &mut state, 1100));
        assert!(replace_keys(&mut current, Some(first.clone()), &mut cache));
        assert!(cache.observe(first.mac, case_report(CASE_PLAIN), 1200));
        assert!(cache.restore(first.mac, &mut state, 1200));
    }

    #[test]
    fn case_cache_deduplicates_across_reception_and_expires_without_rejuvenating_absent_parts() {
        let mac = keys().mac;
        let mut cache = CaseCache::default();
        let mut state = Snapshot {
            model: "A3063".into(),
            ..Default::default()
        };
        assert!(cache.observe(mac, case_report(CASE_PLAIN), 1000));
        assert!(cache.restore(mac, &mut state, 1000));
        assert_eq!(state.battery_source, "ble_case");
        assert!(state.battery.left_charging && state.battery_live);
        assert!(!cache.observe(mac, case_report(CASE_PLAIN), 1000 + FRESH_MS));
        refresh_live(&mut state, 1000 + FRESH_MS);
        assert!(!state.battery_live && !state.battery_freshness.unwrap().left.live);
        assert!(!cache.restore(mac, &mut state, 1000 + FRESH_MS));
        assert_eq!(
            state.battery_freshness.unwrap().left.timestamp_ms,
            Some(1000)
        );
        let mut absent = CASE_PLAIN;
        absent[4] = 0xff;
        absent[12] = 0;
        assert!(cache.observe(mac, case_report(absent), 1001 + FRESH_MS)); // A reset counter is opaque.
        assert!(cache.restore(mac, &mut state, 1001 + FRESH_MS));
        assert_eq!(state.battery.left, Some(94));
        assert!(!state.battery.left_charging);
        let age = state.battery_freshness.unwrap().left;
        assert_eq!(
            (age.timestamp_ms, age.present, age.live),
            (Some(1000), Some(false), false)
        );
        assert!(!cache.observe(mac, case_report(CASE_PLAIN), 999));
        assert!(!cache.restore(mac + 1, &mut state, 1002 + FRESH_MS));
        state.model = "A2084".into();
        assert!(!cache.restore(mac, &mut state, 1002 + FRESH_MS));
    }

    #[test]
    fn case_cache_preserves_healthy_or_newer_control_and_verified_ble_readings() {
        let mac = keys().mac;
        let mut cache = CaseCache::default();
        cache.observe(mac, case_report(CASE_PLAIN), 2000);
        let mut state = Snapshot {
            model: "A3063".into(),
            connected: true,
            battery_source: "aap".into(),
            battery_timestamp_ms: Some(1000),
            ..Default::default()
        };
        assert!(cache.restore(mac, &mut state, 3000));
        assert_eq!(state.battery_source, "aap");
        assert_eq!(state.battery_timestamp_ms, Some(1000));
        state.link_stale = true;
        state.battery_timestamp_ms = Some(3000);
        assert!(!cache.restore(mac, &mut state, 3000));
        state.connected = false;
        state.battery_source = "ble".into();
        state.battery_timestamp_ms = Some(2000);
        assert!(!cache.restore(mac, &mut state, 3000));
        state.battery_timestamp_ms = Some(1999);
        assert!(cache.restore(mac, &mut state, 3000));
        invalidate(&mut state);
        assert!(cache.restore(mac, &mut state, 3001));
        assert_eq!(state.battery_timestamp_ms, Some(2000));
    }

    fn keys() -> Keys {
        Keys {
            mac: 0x112233445566,
            irk: [
                0x79, 0x04, 0x65, 0x1e, 0xe2, 0xcc, 0xd9, 0x26, 0xf2, 0x6e, 0x20, 0xee, 0x3e, 0xcc,
                0xde, 0x79,
            ],
            encryption: [0x18; 16],
        }
    }

    #[test]
    fn case_binding_changes_with_either_key_and_selected_pair() {
        let mut current = keys();
        let bound = current.case_binding().unwrap();
        current.irk[0] ^= 1;
        assert_ne!(current.case_binding().unwrap(), bound);
        current = keys();
        current.encryption[0] ^= 1;
        assert_ne!(current.case_binding().unwrap(), bound);
        current = keys();
        current.mac += 1;
        assert_ne!(current.case_binding().unwrap(), bound);
    }

    #[test]
    fn connected_live_control_case_wins_over_a_newer_cached_case_until_it_expires() {
        let mac = keys().mac;
        let mut cache = CaseCache::default();
        cache.observe(mac, case_report(CASE_PLAIN), 2000);
        let mut state = Snapshot {
            model: "A3063".into(),
            connected: true,
            battery_source: "aap".into(),
            battery_timestamp_ms: Some(1000),
            battery: Battery {
                case: Some(81),
                case_charging: true,
                ..Default::default()
            },
            battery_freshness: Some(BatteryFreshness {
                case: BatteryObservation {
                    timestamp_ms: Some(1000),
                    connected_bud: false,
                    live: true,
                    present: Some(true),
                },
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(!cache.restore(mac, &mut state, 3000));
        assert_eq!(state.battery.case, Some(81));
        assert!(state.battery.case_charging);
        assert!(state.battery_freshness.unwrap().case.live);
        assert_eq!(state.battery_freshness.unwrap().case.timestamp_ms, Some(1000));

        assert!(cache.restore(mac, &mut state, 1000 + FRESH_MS));
        assert_eq!(state.battery.case, case_report(CASE_PLAIN).battery.case);
        assert_eq!(state.battery_freshness.unwrap().case.timestamp_ms, Some(2000));
        assert!(!state.battery_freshness.unwrap().case.live);
        assert!(!state.battery.case_charging);
        assert_eq!(state.battery_source, "aap");
        assert_eq!(state.battery_timestamp_ms, Some(1000));
    }

    #[test]
    fn connected_buds_keep_the_selected_pairs_cached_case_with_its_original_age() {
        let mac = 0x112233445566;
        let mut cache = CaseCache::default();
        cache.observe(mac, case_report(CASE_PLAIN), 2000);
        let mut state = Snapshot {
            model: "A3063".into(),
            connected: true,
            battery_source: "aap".into(),
            battery_timestamp_ms: Some(3000),
            ..Default::default()
        };
        let late = 3000 + FRESH_MS;
        assert!(!cache.restore(mac + 1, &mut state, late));
        assert!(state.battery.case.is_none());
        assert!(cache.restore(mac, &mut state, late));
        assert_eq!(state.battery.case, case_report(CASE_PLAIN).battery.case);
        assert_eq!(
            state.battery_freshness.unwrap().case.timestamp_ms,
            Some(2000)
        );
        assert!(!state.battery_freshness.unwrap().case.live);
        assert!(!state.battery.case_charging);
        assert_eq!(state.battery_timestamp_ms, Some(3000));
        assert_eq!(state.battery_source, "aap");
        assert!(!cache.restore(mac, &mut state, late + 1));
        state.battery.case = Some(81);
        let age = &mut state.battery_freshness.as_mut().unwrap().case;
        age.timestamp_ms = Some(late);
        age.live = true;
        state.battery.case_charging = true;
        assert!(!cache.restore(mac, &mut state, late + 2));
        assert_eq!(state.battery.case, Some(81));
        assert!(state.battery.case_charging);
    }

    #[test]
    fn cached_ble_restores_only_a_newer_real_sample_after_disconnect() {
        let mut cache = Cache::default();
        let battery = Battery {
            left: Some(77),
            right: None,
            right_charging: false,
            ..Default::default()
        };
        cache.observe(battery, 2_000);
        let mut state = Snapshot {
            connected: true,
            battery_source: "aap".into(),
            battery_timestamp_ms: Some(1_000),
            battery: Battery {
                left: Some(76),
                right: Some(76),
                right_charging: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(!cache.restore(&mut state, 3_000));
        state.connected = false;
        assert!(cache.restore(&mut state, 3_000));
        assert_eq!(state.battery_timestamp_ms, Some(2_000));
        assert_eq!(state.battery.left, battery.left);
        assert_eq!(state.battery.right, Some(76));
        assert!(!state.battery.right_charging);
        assert!(!state.battery_freshness.unwrap().right.live);
        assert!(!cache.restore(&mut state, 4_000));
        assert_eq!(state.battery_timestamp_ms, Some(2_000));
        assert!(refresh_live(&mut state, 2_000 + FRESH_MS));
        assert!(!state.battery_live);
        assert!(!cache.restore(&mut state, 2_000 + FRESH_MS));
        state.battery_source = "aap".into();
        state.battery_timestamp_ms = Some(5_000);
        assert!(!cache.restore(&mut state, 6_000));
        assert_eq!(state.battery_source, "aap");
        cache.observe(Battery::default(), 1_000);
        state.battery_timestamp_ms = None;
        assert!(cache.restore(&mut state, 6_000));
        assert_eq!(state.battery_timestamp_ms, Some(2_000));
    }

    #[test]
    fn short_reconnect_does_not_discard_a_fresh_ble_report() {
        let mut cache = Cache::default();
        cache.observe(
            Battery {
                left: Some(77),
                left_charging: true,
                case: Some(50),
                ..Default::default()
            },
            2_000,
        );
        let mut state = Snapshot::default();
        assert!(cache.restore(&mut state, 3_000));
        state.connected = true;
        invalidate(&mut state);
        assert!(!cache.restore(&mut state, 4_000));
        assert!(!state.battery_live);
        state.connected = false;
        assert!(cache.restore(&mut state, 5_000));
        assert!(state.battery_live && state.battery.left_charging);
        assert_eq!(state.battery.left, Some(77));
        assert_eq!(state.battery_timestamp_ms, Some(2_000));
        assert_eq!(
            state.battery_freshness.unwrap().left.timestamp_ms,
            Some(2_000)
        );
        assert!(!cache.restore(&mut state, 6_000));
        assert!(refresh_live(&mut state, 2_000 + FRESH_MS));
        assert!(!state.battery_live);
        assert!(!cache.restore(&mut state, 2_000 + FRESH_MS));
    }

    #[test]
    fn cached_ble_updates_stale_aap_without_changing_connection_state() {
        let mut cache = Cache::default();
        cache.observe(
            Battery {
                left: Some(77),
                ..Default::default()
            },
            2_000,
        );
        let mut state = Snapshot {
            connected: true,
            link_stale: true,
            battery_source: "aap".into(),
            battery_timestamp_ms: Some(1_000),
            ..Default::default()
        };
        assert!(cache.restore(&mut state, 3_000));
        assert!(state.connected && state.link_stale);
        assert_eq!(state.battery_timestamp_ms, Some(2_000));
        assert_eq!(state.battery.left, Some(77));
        state.link_stale = false;
        cache.observe(Battery::default(), 4_000);
        assert!(!cache.restore(&mut state, 5_000));
        assert_eq!(state.battery_timestamp_ms, Some(2_000));
    }

    #[test]
    fn paired_lid_edges_require_current_bond_and_keep_session_order_across_pairs() {
        let mut lid = PairedLidTransitions::default();
        assert_eq!(lid.observe(1, Some(false), false, 1), None);
        assert_eq!(lid.observe(1, None, true, 2), None);
        assert_eq!(lid.observe(1, Some(false), true, 3), Some((true, 1)));
        assert_eq!(lid.observe(1, Some(false), true, 4), None);
        assert_eq!(lid.observe(1, None, true, 5), None);
        assert_eq!(lid.observe(1, Some(true), true, 6), Some((false, 2)));
        assert_eq!(lid.observe(1, Some(true), false, 7), None);
        assert_eq!(lid.observe(1, Some(true), true, 8), Some((false, 3)));
        assert_eq!(lid.observe(2, Some(false), true, 1), Some((true, 4)));
        assert_eq!(lid.observe(1, Some(false), true, 9), Some((true, 5)));
    }

    #[test]
    fn missing_future_or_expired_ble_samples_cannot_refresh_battery_or_lid() {
        let now = 100_000;
        for stamp in [
            None,
            Some(now + 1),
            Some(now - FRESH_MS),
            Some(now - FRESH_MS - 1),
        ] {
            assert_eq!(observation_time(stamp, now), None);
        }
        let valid = now - FRESH_MS + 1;
        assert_eq!(observation_time(Some(valid), now), Some(valid));
    }

    #[test]
    fn delayed_open_cannot_reverse_a_newer_close_or_replace_either_battery_cache() {
        let mac = keys().mac;
        let mut lid = PairedLidTransitions::default();
        let mut buds = Cache::default();
        let mut case = CaseCache::default();
        for (stamp, received, level, closed, event) in [
            (2_000, 2_100, 60, true, Some((false, 1))),
            (1_000, 2_200, 55, false, None),
        ] {
            let at = observation_time(Some(stamp), received).unwrap();
            assert_eq!(lid.observe(mac, Some(closed), true, at), event);
            let mut plain = CASE_PLAIN;
            plain[3] = level;
            let report = case_report(plain);
            buds.observe(report.battery, at);
            case.observe(mac, report, at);
        }
        let mut bud_state = Snapshot::default();
        let mut case_state = Snapshot {
            model: "A3063".into(),
            ..Default::default()
        };
        assert!(buds.restore(&mut bud_state, 2_300));
        assert!(case.restore(mac, &mut case_state, 2_300));
        for mut state in [bud_state, case_state] {
            assert_eq!(state.battery.case, Some(60));
            assert_eq!(state.battery_timestamp_ms, Some(2_000));
            assert!(state.battery_live);
            refresh_live(&mut state, 2_000 + FRESH_MS);
            assert!(!state.battery_live);
        }
        assert_eq!(lid.observe(mac, Some(true), true, 3_000), None);
        assert_eq!(lid.observe(mac, Some(false), true, 2_900), None);
        assert_eq!(lid.observe(mac, Some(false), true, 3_000), None);
        assert_eq!(lid.observe(mac, Some(false), true, 3_100), Some((true, 2)));
    }

    #[test]
    fn scan_opt_in_never_overrides_active_capture_or_uplink() {
        assert!(scan_allowed(false, false, false, false));
        assert!(!scan_allowed(false, true, false, false));
        assert!(scan_allowed(true, true, false, false));
        for opt_in in [false, true] {
            for connected in [false, true] {
                assert!(!scan_allowed(opt_in, connected, true, false));
                assert!(!scan_allowed(opt_in, connected, false, true));
            }
        }
    }

    #[test]
    fn lid_invitations_require_a_complete_known_earbud_report_with_an_open_lid() {
        let mut data = [0u8; 27];
        data[..11].copy_from_slice(&[7, 25, 1, 0x27, 0x20, 0x35, 0x88, 0xb3, 0x31, 0, 4]);
        for model in EARBUD_MODELS {
            data[3..5].copy_from_slice(&model.to_be_bytes());
            assert_eq!(
                Invitations::default().observe(&data, 0, || false),
                Some((model, true))
            );
        }
        for model in [0x0a20u16, 0x1f20, 0, 0xffff] {
            data[3..5].copy_from_slice(&model.to_be_bytes());
            assert_eq!(
                Invitations::default().observe(&data, 0, || panic!("unknown model")),
                None
            );
        }
        data[3..5].copy_from_slice(&0x2720u16.to_be_bytes());
        for (offset, value) in [(1, 24), (1, 26), (2, 0), (2, 7), (5, 0x20), (8, 0x38)] {
            let mut invalid = data;
            invalid[offset] = value;
            assert_eq!(
                Invitations::default().observe(&invalid, 0, || panic!("invalid report")),
                None
            );
        }
        for length in 0..data.len() {
            assert_eq!(
                Invitations::default().observe(&data[..length], 0, || panic!("truncated report")),
                None
            );
        }
        let mut compound = vec![0x10, 1, 0x42];
        compound.extend(data);
        compound.extend([0x15, 0]);
        assert_eq!(
            Invitations::default().observe(&compound, 0, || false),
            Some((0x2720, true))
        );
        compound.push(0);
        assert_eq!(
            Invitations::default().observe(&compound, 0, || panic!("malformed suffix")),
            None
        );
        let mut duplicate = data.to_vec();
        duplicate.extend(data);
        assert_eq!(
            Invitations::default().observe(&duplicate, 0, || panic!("duplicate record")),
            None
        );
    }

    #[test]
    fn lid_invitations_rearm_only_after_closing_or_absence_and_coalesce_siblings() {
        let mut data = [0u8; 27];
        data[..11].copy_from_slice(&[7, 25, 1, 0x27, 0x20, 0x35, 0x88, 0xb3, 0x31, 0, 4]);
        let mut invitations = Invitations::default();
        assert_eq!(
            invitations.observe(&data, 100, || false),
            Some((0x2720, true))
        );
        data[5] = 0x55;
        for now in (101..120_101).step_by(1_000) {
            assert_eq!(invitations.observe(&data, now, || false), None);
        }
        data[5] = 0x20;
        assert_eq!(invitations.observe(&data, 120_101, || false), None);
        data[5] = 0x35;
        assert_eq!(invitations.observe(&data, 120_102, || false), None);
        data[8] = 0x38;
        assert_eq!(
            invitations.observe(&data, 121_000, || false),
            Some((0x2720, false))
        );
        assert_eq!(invitations.observe(&data, 121_000, || false), None);
        data[8] = 0x31;
        assert_eq!(
            invitations.observe(&data, 121_001, || false),
            Some((0x2720, true))
        );
        data[8] = 0x38;
        assert_eq!(
            invitations.observe(&data, 121_002, || false),
            Some((0x2720, false))
        );
        data[8] = 0x31;
        assert_eq!(
            invitations.observe(&data, 121_003, || false),
            Some((0x2720, true))
        );
        assert_eq!(invitations.observe(&data, 126_001, || false), None);
        data[3..5].copy_from_slice(&0x0e20u16.to_be_bytes());
        assert_eq!(
            invitations.observe(&data, 126_002, || false),
            Some((0x0e20, true))
        );
        data[3..5].copy_from_slice(&0x2720u16.to_be_bytes());
        assert_eq!(invitations.observe(&data, 126_003, || false), None);
        assert_eq!(
            invitations.observe(&data, 126_003 + INVITATION_ABSENCE_MS, || false),
            Some((0x2720, true))
        );
        assert_eq!(
            invitations
                .0
                .iter()
                .filter(|visit| visit.last_seen_ms.is_some())
                .count(),
            2
        );
    }

    #[test]
    fn cached_keys_suppress_invitations_only_while_the_windows_pair_exists() {
        let mut data = [0u8; 27];
        data[..11].copy_from_slice(&[7, 25, 1, 0x27, 0x20, 0x35, 0x88, 0xb3, 0x31, 0, 4]);
        let owned = keys().matches_address(0x5a162b91d1cd);
        assert!(owned);
        for paired in [false, true] {
            let mut invitations = Invitations::default();
            assert_eq!(
                invitations.observe(&data, 0, || owned && paired),
                (!paired).then_some((0x2720, true))
            );
            assert_eq!(invitations.observe(&data, 1000, || owned && paired), None);
            data[8] = 0x38;
            assert_eq!(
                invitations.observe(&data, 1001, || owned && paired),
                (!paired).then_some((0x2720, false))
            );
            data[8] = 0x31;
        }
        let mut invitations = Invitations::default();
        let mut paired = true;
        assert_eq!(invitations.observe(&data, 0, || owned && paired), None);
        paired = false;
        assert_eq!(
            invitations.observe(&data, 1, || owned && paired),
            Some((0x2720, true))
        );
    }

    #[test]
    fn lid_close_is_reported_after_silence_but_unknown_and_other_subtypes_are_ignored() {
        let mut data = [0u8; 27];
        data[..11].copy_from_slice(&[7, 25, 1, 0x27, 0x20, 0x35, 0x88, 0xb3, 0x38, 0, 4]);
        let mut invitations = Invitations::default();
        assert_eq!(invitations.observe(&data, 0, || false), None);
        data[8] = 0x31;
        assert_eq!(
            invitations.observe(&data, 1, || false),
            Some((0x2720, true))
        );
        data[8] = 0x38;
        data[5] = 0x20;
        assert_eq!(invitations.observe(&data, 2, || false), None);
        data[5] = 0x35;
        data[2] = 7;
        assert_eq!(
            invitations.observe(&data, 3, || panic!("other subtype")),
            None
        );
        data[2] = 1;
        assert_eq!(
            invitations.observe(&data, 2 + INVITATION_ABSENCE_MS, || false),
            Some((0x2720, false))
        );
        assert_eq!(
            invitations.observe(&data, 3 + INVITATION_ABSENCE_MS, || false),
            None
        );
    }

    #[test]
    fn paired_case_reports_cannot_change_an_unpaired_same_model_visit() {
        let mut open = [0u8; 27];
        open[..11].copy_from_slice(&[7, 25, 1, 0x27, 0x20, 0x35, 0x88, 0xb3, 0x31, 0, 4]);
        let mut closed = open;
        closed[8] = 0x38;
        let mut invitations = Invitations::default();

        // A paired case opening first must not suppress the other case's invitation.
        assert_eq!(invitations.observe(&open, 1, || true), None);
        assert_eq!(
            invitations.observe(&open, 2, || false),
            Some((0x2720, true))
        );
        let index = EARBUD_MODELS
            .iter()
            .position(|model| *model == 0x2720)
            .unwrap();
        let visit = invitations.0[index];
        for report in [&closed, &open] {
            assert_eq!(invitations.observe(report, 3, || true), None);
            let after = invitations.0[index];
            assert_eq!(
                (after.last_seen_ms, after.lid_open, after.offered),
                (visit.last_seen_ms, visit.lid_open, visit.offered)
            );
        }
        assert_eq!(invitations.observe(&open, 4, || false), None);
        assert_eq!(
            invitations.observe(&closed, 5, || false),
            Some((0x2720, false))
        );
        assert_eq!(
            invitations.observe(&open, 6, || false),
            Some((0x2720, true))
        );
        // The paired case cannot keep a different case's old visit alive.
        assert_eq!(
            invitations.observe(&open, 6 + INVITATION_ABSENCE_MS - 1, || true),
            None
        );
        assert_eq!(
            invitations.observe(&open, 6 + INVITATION_ABSENCE_MS, || false),
            Some((0x2720, true))
        );
    }

    fn advertisement(status: u8, levels: [u8; 3]) -> Vec<u8> {
        let mut data = vec![7, 25, 1, 0x27, 0x20, status, 0x99, 0x8f, 8, 0, 5];
        let mut plain = [0; 16];
        plain[1..4].copy_from_slice(&levels);
        data.extend(aes_block(&keys().encryption, &plain, false).unwrap());
        data
    }

    #[test]
    fn aes_matches_nist_vector_and_rpa_matches_independent_capod_fixture() {
        let key = [
            0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf,
            0x4f, 0x3c,
        ];
        let plain = [
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93,
            0x17, 0x2a,
        ];
        let cipher = [
            0x3a, 0xd7, 0x7b, 0xb4, 0x0d, 0x7a, 0x36, 0x60, 0xa8, 0x9e, 0xca, 0xf3, 0x24, 0x66,
            0xef, 0x97,
        ];
        assert_eq!(aes_block(&key, &plain, false), Some(cipher));
        assert_eq!(aes_block(&key, &cipher, true), Some(plain));
        let mut k = keys();
        assert!(k.matches_address(0x5a162b91d1cd));
        assert!(!k.matches_address(0x5a162b91d1cc));
        k.irk[15] = 0xaa;
        assert!(!k.matches_address(0x5a162b91d1cd));
    }

    #[test]
    fn routing_slots_are_pro_three_only_and_never_determine_audio_or_wear() {
        let k = keys();
        let mut data = advertisement(0x20, [70, 71, 72]);
        let mut plain = [0; 16];
        plain[1..4].copy_from_slice(&[70, 71, 72]);
        for value in [0x00, 0x9a, 0x37, 0xff] {
            plain[10] = value;
            data[11..].copy_from_slice(&aes_block(&k.encryption, &plain, false).unwrap());
            let report = k.decode(k.mac, 0x5a162b91d1cd, &data).unwrap();
            assert_eq!(report.routing_slots, Some([value & 15, value >> 4]));
            assert!(!report.audio_idle());
            assert_eq!(report.removed(), Some(true));
            assert!(!report.worn());
        }
        data[3] = 0x24;
        assert!(k.decode(k.mac, 0x5a162b91d1cd, &data).unwrap().routing_slots.is_none());
    }

    #[test]
    fn encrypted_report_requires_owned_address_and_preserves_exact_levels_and_unknowns() {
        let k = keys();
        let data = advertisement(0x64, [0x80 | 73, 0x80 | 62, 0x80 | 51]);
        let report = k.decode(k.mac, 0x5a162b91d1cd, &data).unwrap();
        assert_eq!(
            (
                report.battery.left,
                report.battery.right,
                report.battery.case
            ),
            (Some(73), Some(62), Some(51))
        );
        assert!(
            report.battery.left_charging
                && report.battery.right_charging
                && report.battery.case_charging
        );
        assert!(report.both_in_case);
        assert_eq!(report.lid_closed, Some(true));
        assert!(k.decode(k.mac + 1, 0x5a162b91d1cd, &data).is_none());
        assert!(k.decode(k.mac, 0x5a162b91d1cc, &data).is_none());
        for model in [0x0000u16, 0xffff] {
            let mut wrong_format = data.clone();
            wrong_format[3..5].copy_from_slice(&model.to_be_bytes());
            assert!(k.decode(k.mac, 0x5a162b91d1cd, &wrong_format).is_none());
        }
        for (index, value) in [(1, 24), (1, 26), (2, 0)] {
            let mut malformed = data.clone();
            malformed[index] = value;
            assert!(k.decode(k.mac, 0x5a162b91d1cd, &malformed).is_none());
        }
        let mut compound = vec![0x10, 1, 0x42];
        compound.extend(&data);
        compound.extend([0x15, 0]);
        assert_eq!(k.decode(k.mac, 0x5a162b91d1cd, &compound), Some(report));
        let report = k
            .decode(k.mac, 0x5a162b91d1cd, &advertisement(0x10, [100, 0, 0xff]))
            .unwrap();
        assert_eq!(
            (
                report.battery.left,
                report.battery.right,
                report.battery.case
            ),
            (Some(0), Some(100), None)
        );
        assert!(!report.battery.case_charging);
        assert_eq!(report.lid_closed, None);
        assert!(k
            .decode(k.mac, 0x5a162b91d1cd, &advertisement(0x64, [101, 42, 42]))
            .is_none());
        for n in 0..data.len() {
            assert!(k.decode(k.mac, 0x5a162b91d1cd, &data[..n]).is_none());
        }
        let mut duplicate = data.clone();
        duplicate.extend(&data);
        assert!(k.decode(k.mac, 0x5a162b91d1cd, &duplicate).is_none());
    }

    #[test]
    fn removal_and_wear_require_the_corresponding_bud_in_this_report() {
        let k = keys();
        let charging = 0x80 | 70;
        for primary in [0x00, 0x20] {
            for (status, first, second, removed, worn) in [
                (0x44, 100, 100, Some(false), false),
                (0x4e, 80, 70, Some(false), false),
                (0x44, 0xff, 0xff, None, false),
                (0x00, 80, 70, Some(true), false),
                (0x10, 80, charging, Some(true), false),
                (0x12, 80, charging, Some(true), true),
                (0x18, 80, charging, Some(true), false),
                (0x50, charging, 70, Some(true), false),
                (0x52, charging, 70, Some(true), true),
                (0x58, charging, 70, Some(true), false),
                (0x08, 0xff, 70, Some(true), true),
                (0x02, 0xff, 70, Some(true), false),
                (0x0a, charging, charging, None, false),
                (0x0a, 0xff, 0x7f, None, false),
                (0x12, 0, charging, None, false),
                (0x50, 100, 0xff, None, false),
                (0x52, charging, 0xff, None, false),
            ] {
                let mut data = advertisement(primary | status, [first, second, 60]);
                data[8] = 0;
                let report = k.decode(k.mac, 0x5a162b91d1cd, &data).unwrap();
                assert_eq!(
                    (report.removed(), report.worn()),
                    (removed, worn),
                    "status={:#04x}, levels={first}, {second}",
                    primary | status
                );
            }
        }
        let closed = advertisement(0x52, [charging, 70, 60]);
        let report = k.decode(k.mac, 0x5a162b91d1cd, &closed).unwrap();
        assert_eq!((report.removed(), report.worn()), (None, false));
    }

    #[test]
    fn only_disconnected_and_idle_proximity_states_allow_audio() {
        let k = keys();
        let mut data = advertisement(0x22, [80, 70, 0xff]);
        for connection in 0..=u8::MAX {
            data[10] = connection;
            let mut compound = vec![0x10, 1, 0x42];
            compound.extend(&data);
            let report = k.decode(k.mac, 0x5a162b91d1cd, &compound).unwrap();
            assert_eq!(report.audio_idle(), matches!(connection, 0x00 | 0x04));
        }
    }

    #[test]
    fn airpods_five_encrypted_reports_preserve_primary_side_charging_and_absence() {
        // Product IDs follow AirPodsDesktop 71fbb5e9; ciphertext uses synthetic
        // keys and independently generated AES-ECB blocks, never accessory keys.
        let fixtures = [
            (
                [
                    7, 25, 1, 0x30, 0x20, 0x64, 0x99, 0x8f, 8, 0, 5, 0xfd, 0x32, 0xcb, 0xbc, 0x8f,
                    0xae, 0xe4, 0x09, 0x84, 0x88, 0xbb, 0x5b, 0xf4, 0xb8, 0x53, 0x91,
                ],
                Battery {
                    left: Some(65),
                    right: Some(31),
                    case: Some(88),
                    left_charging: true,
                    case_charging: true,
                    ..Default::default()
                },
            ),
            (
                [
                    7, 25, 1, 0x36, 0x20, 0x44, 0x99, 0x8f, 8, 0, 5, 0x73, 0x70, 0xa8, 0x17, 0x48,
                    0x79, 0x8f, 0x5f, 0xae, 0xba, 0xfa, 0x46, 0x6f, 0x0d, 0xfc, 0xf7,
                ],
                Battery {
                    left: Some(39),
                    right: None,
                    case: Some(62),
                    left_charging: true,
                    ..Default::default()
                },
            ),
        ];
        let k = keys();
        for (data, expected) in fixtures {
            let report = k.decode(k.mac, 0x5a162b91d1cd, &data).unwrap();
            assert_eq!(report.battery, expected);
            assert!(!report.headset && report.both_in_case);
            assert_eq!(report.lid_closed, Some(true));
            assert!(k.decode(k.mac + 1, 0x5a162b91d1cd, &data).is_none());
            assert!(k.decode(k.mac, 0x5a162b91d1cc, &data).is_none());
            for length in 0..data.len() {
                assert!(k.decode(k.mac, 0x5a162b91d1cd, &data[..length]).is_none());
            }
            for unverified_model in [0x2d20u16, 0x1d20] {
                let mut unverified = data;
                unverified[3..5].copy_from_slice(&unverified_model.to_be_bytes());
                assert!(k.decode(k.mac, 0x5a162b91d1cd, &unverified).is_none());
            }
        }
    }

    #[test]
    fn max_reports_use_one_headset_battery_without_lid_hints() {
        let k = keys();
        for model in [0x0a20u16, 0x1f20] {
            for status in [0, 0x20, 0x64] {
                for (levels, expected, charging) in [
                    ([0xff, 0x80 | 73, 0xff], Some(73), true),
                    ([0xff, 0xff, 22], Some(22), false),
                    ([0, 0xff, 0xff], Some(0), false),
                    ([0xff; 3], None, false),
                    (
                        [25, 55, 80],
                        Some(if status & 0x20 != 0 { 25 } else { 55 }),
                        false,
                    ),
                ] {
                    let mut data = advertisement(status, levels);
                    data[3..5].copy_from_slice(&model.to_be_bytes());
                    let report = k.decode(k.mac, 0x5a162b91d1cd, &data).unwrap();
                    assert_eq!(
                        report.battery,
                        Battery {
                            headphone: expected,
                            headphone_charging: charging,
                            ..Default::default()
                        }
                    );
                    assert!(report.headset);
                    assert_eq!(report.lid_closed, None);
                    assert_eq!((report.removed(), report.worn()), (None, false));
                    assert!(k.decode(k.mac + 1, 0x5a162b91d1cd, &data).is_none());
                }
            }
            let mut invalid = advertisement(0x20, [101, 0xff, 0xff]);
            invalid[3..5].copy_from_slice(&model.to_be_bytes());
            assert!(k.decode(k.mac, 0x5a162b91d1cd, &invalid).is_none());
        }
    }

    #[test]
    fn key_responses_reject_truncation_duplicates_reserved_bits_and_wrong_lengths() {
        let mut packet = KEYS_HEADER.to_vec();
        packet.push(2);
        packet.extend([1, 0, 16, 0]);
        packet.extend(keys().irk);
        packet.extend([4, 0, 16, 0]);
        packet.extend(keys().encryption);
        assert!(parse_keys(keys().mac, &packet) == Some(keys()));
        for n in 0..packet.len() {
            assert!(parse_keys(keys().mac, &packet[..n]).is_none());
        }
        for (at, value) in [(6, 3), (8, 1), (9, 15), (10, 1), (27, 1)] {
            let mut bad = packet.clone();
            bad[at] = value;
            assert!(parse_keys(keys().mac, &bad).is_none());
        }
        assert!(parse_keys(0, &packet).is_none());
    }

    #[test]
    fn dpapi_roundtrip_and_tampering_are_checked() {
        let plain = b"synthetic battery keys for test";
        let mut encrypted = dpapi(plain, true).unwrap();
        assert_ne!(encrypted, plain);
        assert_eq!(dpapi(&encrypted, false).unwrap(), plain);
        let n = encrypted.len();
        encrypted[n - 1] ^= 1;
        assert!(dpapi(&encrypted, false).is_err());
    }

    #[test]
    fn keys_are_kept_per_pair_and_legacy_migration_preserves_the_original() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "ntpods-battery-key-test-{}-{nonce}",
            std::process::id()
        ));
        let mut first = keys();
        let mut second = keys();
        second.mac += 1;
        second.encryption = [0x42; 16];
        let first_path = key_path(&directory, first.mac);
        let second_path = key_path(&directory, second.mac);
        let legacy_path = directory.join("ble-battery-keys.dat");
        first.save_at(&directory).unwrap();
        std::fs::rename(&first_path, &legacy_path).unwrap();
        let legacy = std::fs::read(&legacy_path).unwrap();

        second.save_at(&directory).unwrap();
        assert!(Keys::load_at(&directory, second.mac) == Some(second.clone()));
        assert_eq!(std::fs::read(&legacy_path).unwrap(), legacy);

        // A blocked destination must leave the legacy pair usable and intact.
        let blocked_temporary = first_path.with_extension("tmp");
        std::fs::create_dir(&blocked_temporary).unwrap();
        assert!(Keys::load_at(&directory, first.mac) == Some(first.clone()));
        assert!(!first_path.exists());
        std::fs::remove_dir(&blocked_temporary).unwrap();
        assert!(Keys::load_at(&directory, first.mac) == Some(first.clone()));
        assert!(first_path.is_file());
        assert_eq!(std::fs::read(&legacy_path).unwrap(), legacy);

        first.encryption = [0x53; 16];
        first.save_at(&directory).unwrap();
        assert!(Keys::load_at(&directory, first.mac) == Some(first.clone()));
        assert!(Keys::load_at(&directory, second.mac) == Some(second.clone()));
        assert!(Keys::load_at(&directory, second.mac + 1).is_none());
        assert!(Keys::load_at(&directory, 0).is_none());
        assert!(Keys::load_at(&directory, 0x1_0000_0000_0000).is_none());

        std::fs::copy(&second_path, &first_path).unwrap();
        assert!(Keys::load_at(&directory, first.mac).is_none());
        std::fs::write(&second_path, vec![0; 4097]).unwrap();
        assert!(Keys::load_at(&directory, second.mac).is_none());
        for path in [first_path, second_path, legacy_path] {
            std::fs::remove_file(path).unwrap();
        }
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn sleeping_case_expires_without_claiming_audio_connected_or_changing_sample_time() {
        let mut state = Snapshot {
            battery_source: "ble".into(),
            battery_timestamp_ms: Some(1000),
            battery_freshness: Some(BatteryFreshness {
                left: observation(Some(73), 1000),
                ..Default::default()
            }),
            battery: Battery {
                left: Some(73),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(refresh_live(&mut state, 1000));
        assert!(state.battery_live && !state.connected);
        assert!(!refresh_live(&mut state, 1000 + 60_000));
        assert!(state.battery_live);
        assert!(!refresh_live(&mut state, 1000 + FRESH_MS - 1));
        assert!(refresh_live(&mut state, 1000 + FRESH_MS));
        assert!(!state.battery_live);
        assert_eq!(state.battery_timestamp_ms, Some(1000));
        assert_eq!(state.battery.left, Some(73));
        state.battery_source = "aap".into();
        state.connected = true;
        assert!(!refresh_live(&mut state, 900_000));
        assert!(
            !state.battery_live,
            "A connected link must not rejuvenate an old report"
        );
        crate::aap::parse_battery(&[4, 0, 4, 0, 4, 0, 1, 4, 1, 73, 1, 1])
            .unwrap()
            .apply_to_state(&mut state, 900_000);
        assert!(refresh_live(&mut state, 900_000));
        state.link_stale = true;
        assert!(refresh_live(&mut state, 900_001));
        assert!(!state.battery_live);
    }

    #[test]
    fn buds_only_reports_do_not_refresh_an_old_case_or_its_charging_flag() {
        let mut state = Snapshot {
            connected: true,
            ..Default::default()
        };
        crate::aap::parse_battery(&[4, 0, 4, 0, 4, 0, 1, 8, 1, 90, 1, 1])
            .unwrap()
            .apply_to_state(&mut state, 1000);
        refresh_live(&mut state, 1000);
        assert!(state.battery_freshness.unwrap().case.live);
        crate::aap::parse_battery(&[4, 0, 4, 0, 4, 0, 2, 4, 1, 70, 2, 1, 2, 1, 72, 2, 1])
            .unwrap()
            .apply_to_state(&mut state, 90_000);
        refresh_live(&mut state, 90_000);
        assert!(
            refresh_live(&mut state, 1000 + FRESH_MS),
            "Case expiry must publish even while buds stay live"
        );
        let ages = state.battery_freshness.unwrap();
        assert!(state.battery_live && ages.left.live && ages.right.live);
        assert!(!ages.case.live);
        assert_eq!(ages.case.timestamp_ms, Some(1000));
        assert_eq!(
            state.battery.case,
            Some(90),
            "Retain the last known percentage"
        );
        assert!(
            state.battery.case_charging,
            "Preserve the report; the UI gates charging on its own freshness"
        );
        assert!(!refresh_live(&mut state, 1000 + FRESH_MS + 1));
        crate::aap::parse_battery(&[4, 0, 4, 0, 4, 0, 1, 8, 1, 255, 4, 1])
            .unwrap()
            .apply_to_state(&mut state, 92_000);
        refresh_live(&mut state, 92_000);
        assert_eq!(state.battery.case, Some(90));
        assert!(!state.battery.case_charging);
        assert_eq!(
            state.battery_freshness.unwrap().case,
            BatteryObservation {
                timestamp_ms: Some(1000),
                connected_bud: false,
                live: false,
                present: Some(false),
            }
        );
    }

    #[test]
    fn explicit_absence_keeps_last_known_levels_and_cannot_revive_them() {
        for part in [1, 2, 4, 8] {
            for (raw, status) in [(255, 1), (55, 4)] {
                let mut state = Snapshot {
                    connected: true,
                    ..Default::default()
                };
                crate::aap::parse_battery(&[4, 0, 4, 0, 4, 0, 1, part, 1, 80, 1, 1])
                    .unwrap()
                    .apply_to_state(&mut state, 1000);
                refresh_live(&mut state, 1000);
                let previous_battery = state.battery;
                let mut previous_ages = state.battery_freshness.unwrap();
                for (bit, age) in [
                    (4, &mut previous_ages.left),
                    (2, &mut previous_ages.right),
                    (8, &mut previous_ages.case),
                    (1, &mut previous_ages.headphone),
                ] {
                    age.live = false;
                    if bit == part {
                        age.connected_bud = false;
                        age.present = Some(false);
                    }
                }
                crate::aap::parse_battery(&[4, 0, 4, 0, 4, 0, 1, part, 1, raw, status, 1])
                    .unwrap()
                    .apply_to_state(&mut state, 2000);
                refresh_live(&mut state, 2000);
                assert_eq!(state.battery.left, previous_battery.left);
                assert_eq!(state.battery.right, previous_battery.right);
                assert_eq!(state.battery.case, previous_battery.case);
                assert_eq!(state.battery.headphone, previous_battery.headphone);
                assert!(
                    !state.battery.left_charging
                        && !state.battery.right_charging
                        && !state.battery.case_charging
                        && !state.battery.headphone_charging
                );
                assert_eq!(state.battery_freshness.unwrap(), previous_ages);
                assert!(!state.battery_live);
                assert!(!refresh_live(&mut state, 2001));
                crate::aap::parse_battery(&[4, 0, 4, 0, 4, 0, 1, part, 1, 81, 1, 1])
                    .unwrap()
                    .apply_to_state(&mut state, 3000);
                assert!(refresh_live(&mut state, 3000));
                assert!(state.battery_live);
            }
        }
        let mut unseen = Snapshot {
            connected: true,
            ..Default::default()
        };
        crate::aap::parse_battery(&[4, 0, 4, 0, 4, 0, 1, 8, 1, 255, 4, 1])
            .unwrap()
            .apply_to_state(&mut unseen, 2000);
        refresh_live(&mut unseen, 2000);
        assert!(unseen.battery.case.is_none());
        assert_eq!(
            unseen.battery_freshness.unwrap().case,
            BatteryObservation {
                present: Some(false),
                ..Default::default()
            }
        );
    }

    #[test]
    fn component_presence_survives_age_and_omission_without_reusing_cached_levels() {
        let mut state = Snapshot {
            connected: true,
            ..Default::default()
        };
        for (at, packet) in [
            (
                1000,
                &[4, 0, 4, 0, 4, 0, 2, 4, 1, 80, 2, 1, 2, 1, 81, 2, 1][..],
            ),
            (2000, &[4, 0, 4, 0, 4, 0, 1, 2, 1, 255, 4, 1][..]),
            (3000, &[4, 0, 4, 0, 4, 0, 1, 4, 1, 79, 2, 1][..]),
        ] {
            crate::aap::parse_battery(packet)
                .unwrap()
                .apply_to_state(&mut state, at);
            refresh_live(&mut state, at);
        }
        let ages = state.battery_freshness.unwrap();
        assert_eq!(ages.left.present, Some(true));
        assert_eq!(ages.right.present, Some(false));
        assert_eq!(state.battery.right, Some(81));
        assert_eq!(ages.right.timestamp_ms, Some(1000));
        assert!(!ages.right.live);

        refresh_live(&mut state, 3000 + FRESH_MS);
        let expired = state.battery_freshness.unwrap();
        assert!(!expired.left.live && !expired.right.live);
        assert!(expired.left.connected_bud && !expired.right.connected_bud);
        assert_eq!(expired.left.present, Some(true));
        assert_eq!(expired.right.present, Some(false));

        invalidate(&mut state);
        assert!(!state.battery_freshness.unwrap().left.connected_bud);
        assert_eq!(state.battery_freshness.unwrap().left.present, None);
        assert_eq!(state.battery_freshness.unwrap().right.present, None);
        crate::aap::parse_battery(&[4, 0, 4, 0, 4, 0, 1, 2, 1, 82, 5, 1])
            .unwrap()
            .apply_to_state(&mut state, 200_000);
        assert_eq!(state.battery_freshness.unwrap().right.present, Some(true));
        assert_eq!(state.battery.right, Some(82));
        assert!(!state.battery.right_charging);
    }

    #[test]
    fn reconnect_keeps_levels_stale_until_each_component_reports_again() {
        let mut state = Snapshot {
            connected: true,
            ..Default::default()
        };
        crate::aap::parse_battery(&[4, 0, 4, 0, 4, 0, 2, 4, 1, 70, 1, 1, 8, 1, 90, 1, 1])
            .unwrap()
            .apply_to_state(&mut state, 1000);
        refresh_live(&mut state, 1000);
        invalidate(&mut state);
        assert_eq!(state.battery.left, Some(70));
        assert_eq!(state.battery.case, Some(90));
        assert_eq!(state.battery_timestamp_ms, Some(1000));
        assert!(!state.battery.left_charging && !state.battery.case_charging);
        assert!(!refresh_live(&mut state, 2000));
        crate::aap::parse_battery(&[4, 0, 4, 0, 4, 0, 1, 4, 1, 69, 2, 1])
            .unwrap()
            .apply_to_state(&mut state, 3000);
        refresh_live(&mut state, 3000);
        let ages = state.battery_freshness.unwrap();
        assert!(ages.left.live && !ages.case.live);
        assert_eq!(ages.case.timestamp_ms, Some(1000));
        assert_eq!(state.battery.case, Some(90));
    }

    #[test]
    fn ble_absence_retains_cached_case_without_replacing_newer_aap_history() {
        let mut cache = Cache::default();
        cache.observe(
            Battery {
                case: Some(80),
                case_charging: true,
                ..Default::default()
            },
            1000,
        );
        cache.observe(
            Battery {
                left: Some(50),
                ..Default::default()
            },
            3000,
        );
        let mut state = Snapshot::default();
        assert!(cache.restore(&mut state, 3000));
        assert_eq!(state.battery.case, Some(80));
        assert!(!state.battery.case_charging);
        assert_eq!(
            state.battery_freshness.unwrap().case,
            BatteryObservation {
                timestamp_ms: Some(1000),
                connected_bud: false,
                live: false,
                present: Some(false),
            }
        );
        assert!(state.battery_freshness.unwrap().left.live);
        assert!(!refresh_live(&mut state, 3001));

        crate::aap::parse_battery(&[4, 0, 4, 0, 4, 0, 1, 8, 1, 85, 1, 1])
            .unwrap()
            .apply_to_state(&mut state, 4000);
        cache.observe(
            Battery {
                left: Some(49),
                ..Default::default()
            },
            5000,
        );
        assert!(cache.restore(&mut state, 5000));
        assert_eq!(state.battery.case, Some(85));
        assert_eq!(
            state.battery_freshness.unwrap().case,
            BatteryObservation {
                timestamp_ms: Some(4000),
                connected_bud: false,
                live: false,
                present: Some(false),
            }
        );
        assert!(!state.battery.case_charging);
        cache.observe(
            Battery {
                case: Some(86),
                case_charging: true,
                ..Default::default()
            },
            6000,
        );
        assert!(cache.restore(&mut state, 6000));
        assert_eq!(state.battery.case, Some(86));
        assert!(state.battery.case_charging && state.battery_freshness.unwrap().case.live);
        assert_eq!(state.battery.left, Some(49));
        assert_eq!(
            state.battery_freshness.unwrap().left,
            BatteryObservation {
                timestamp_ms: Some(5000),
                connected_bud: false,
                live: false,
                present: Some(false),
            }
        );
    }

    #[test]
    fn restoring_ble_keeps_each_present_parts_original_report_time() {
        let mut cache = Cache::default();
        cache.observe(
            Battery {
                left: Some(80),
                case: Some(50),
                case_charging: true,
                ..Default::default()
            },
            1000,
        );
        let mut state = Snapshot::default();
        assert!(cache.restore(&mut state, 60_000));
        let ages = state.battery_freshness.unwrap();
        assert_eq!(ages.left.timestamp_ms, Some(1000));
        assert_eq!(ages.case.timestamp_ms, Some(1000));
        assert!(ages.case.live && !ages.right.live && ages.right.timestamp_ms.is_none());
        assert!(refresh_live(&mut state, 1000 + FRESH_MS));
        assert!(!state.battery_freshness.unwrap().case.live);
        assert_eq!(
            state.battery_freshness.unwrap().case.timestamp_ms,
            Some(1000)
        );
    }
}
