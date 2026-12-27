//! Production USB and health workers with an in-memory HID endpoint and media player.
#![allow(dead_code)]

use ntpods_ipc::{Event, Snapshot};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[path = "../src/aap.rs"]
mod aap;
#[path = "../src/accommodations.rs"]
mod accommodations;
#[path = "../src/accommodations_control.rs"]
mod accommodations_control;
#[path = "../src/atomic_file.rs"]
mod atomic_file;
#[path = "../src/att_settings.rs"]
mod att_settings;
#[path = "../src/battery_ble.rs"]
mod battery_ble;
#[path = "../src/case_return.rs"]
mod case_return;
#[path = "../src/connection_request.rs"]
mod connection_request;
#[path = "../src/device_models.rs"]
mod device_models;
#[path = "../src/device_settings.rs"]
mod device_settings;
#[path = "../src/dongle.rs"]
mod dongle;
#[path = "../src/dongle_features.rs"]
mod dongle_features;
#[path = "../src/dongle_reports.rs"]
mod dongle_reports;
#[path = "../src/dongle_health.rs"]
mod dongle_health;
#[path = "../src/dongle_protocol.rs"]
mod dongle_protocol;
#[path = "../src/dongle_rpc.rs"]
mod dongle_rpc;
#[path = "../src/hardware_check.rs"]
mod hardware_check;
#[path = "../src/hardware_diagnostics.rs"]
mod hardware_diagnostics;
#[path = "../src/hearing.rs"]
mod hearing;
#[path = "../src/hearing_diagnostics.rs"]
mod hearing_diagnostics;
#[path = "../src/hearing_metadata.rs"]
mod hearing_metadata;
#[path = "../src/transparency.rs"]
mod transparency;

fn log(_: &str) {}
fn unix_millis() -> u64 { 1_750_000_000_200 }

#[derive(Clone)]
struct Ctx {
    companion_preferences: Arc<Mutex<companion_prefs::Store>>,
    dongle: Arc<dongle::Controller>,
    dongle_health: Arc<dongle_health::Controller>,
    local_actions: Arc<Mutex<()>>,
    case_return: Arc<Mutex<case_return::CaseReturn>>,
    connect_requested: Arc<connection_request::ConnectionRequest>,
    mac: Arc<AtomicU64>,
    state: Arc<Mutex<Snapshot>>,
    auto_pause: Arc<Mutex<media::AutoPausePolicy>>,
    shutting_down: Arc<AtomicBool>,
}

impl Ctx {
    fn for_test() -> Self {
        Self {
            companion_preferences: Arc::default(),
            dongle: Arc::default(),
            dongle_health: Arc::default(),
            local_actions: Arc::default(),
            case_return: Arc::default(),
            connect_requested: Arc::new(connection_request::ConnectionRequest::new(false)),
            mac: Arc::default(),
            state: Arc::new(Mutex::new(Snapshot::default())),
            auto_pause: Arc::new(Mutex::new(media::AutoPausePolicy)),
            shutting_down: Arc::default(),
        }
    }
    fn mac(&self) -> u64 {
        self.mac.load(Ordering::Acquire)
    }
    fn push_state(&self) {}
    fn send_event(&self, _: &Event) {}
}

mod companion_prefs {
    pub fn lock_for_dongle_update<'a>(
        ctx: &'a super::Ctx,
        _: &ntpods_ipc::DongleState,
    ) -> (super::MutexGuard<'a, super::Snapshot>, bool) {
        (ctx.state.lock().unwrap(), false)
    }
    pub fn publish(_: &super::Ctx) {}

    #[derive(Default)]
    pub struct Store {
        selected: Option<String>,
        pub stems: Option<(u64, ntpods_ipc::CompanionPreference)>,
        pub case_search: Option<(u64, ntpods_ipc::CompanionPreference)>,
        pub case_deadline: Option<[u64; 2]>,
    }
    impl Store {
        pub fn get(&self, address: u64, key: &str) -> Option<&ntpods_ipc::CompanionPreference> {
            let record = if key == "case_keep_awake" { &self.case_search } else { &self.stems };
            record.as_ref().filter(|(peer, pref)| *peer == address && pref.key == key)
                .map(|(_, pref)| pref)
        }
        pub fn case_deadline(&self, _: u64) -> Option<[u64; 2]> { self.case_deadline }
        pub fn save_case_deadline(&mut self, address: u64, revision: &str, deadline: [u64; 2]) -> bool {
            if !self.get(address, "case_keep_awake").is_some_and(|p| p.rev == revision && p.value == true) {
                return false;
            }
            self.case_deadline = Some(deadline);
            true
        }
        pub fn selected_dongle(&self) -> Option<&str> { self.selected.as_deref() }
        pub fn set_selected_dongle(&mut self, serial: &str) -> std::io::Result<()> {
            self.selected = Some(serial.into()); Ok(())
        }
    }
}

mod driver {
    pub struct Driver;
    impl Driver {
        pub fn att_send(&self, _: &[u8]) -> std::io::Result<()> {
            unreachable!()
        }
        pub fn att_recv(&self, _: u32, _: &mut [u8]) -> std::io::Result<usize> {
            unreachable!()
        }
        pub fn send(&self, _: &[u8]) -> std::io::Result<()> {
            unreachable!()
        }
    }
}

mod diagnostic_controls {
    pub fn in_case(_: [crate::aap::EarStatus; 2]) -> Option<bool> {
        None
    }
}

mod media {
    use super::*;
    pub struct AutoPausePolicy;
    impl AutoPausePolicy {
        pub fn permission(&self, route: bool) -> Option<u64> {
            route.then_some(1)
        }
    }
    pub fn init() {}
    #[derive(Clone, Copy)]
    pub enum PauseReceipt {
        Paused,
        Quiet,
        Failed,
        Resumed(bool),
    }
    pub struct SelectedPause {
        cancelled: Arc<AtomicBool>,
    }
    impl SelectedPause {
        pub fn start_dongle(serial: String) -> Self {
            assert_eq!(serial, "test-board");
            PLAYER.lock().unwrap().pauses += 1;
            Self {
                cancelled: Arc::default(),
            }
        }
        pub fn resume(&mut self, permitted: impl FnOnce() -> bool + Send + 'static) -> bool {
            PLAYER
                .lock()
                .unwrap()
                .resumes
                .push((self.cancelled.clone(), Box::new(permitted)));
            true
        }
        pub fn poll(&self) -> Option<PauseReceipt> {
            None
        }
    }
    impl Drop for SelectedPause {
        fn drop(&mut self) {
            self.cancelled.store(true, Ordering::Release);
        }
    }
}

#[derive(Default)]
struct Player {
    pauses: usize,
    resumes: Vec<(Arc<AtomicBool>, Box<dyn FnOnce() -> bool + Send>)>,
}
static PLAYER: Mutex<Player> = Mutex::new(Player {
    pauses: 0,
    resumes: Vec::new(),
});
static TEST_GATE: Mutex<()> = Mutex::new(());
static USB: Mutex<Option<Arc<Mutex<Hardware>>>> = Mutex::new(None);

struct Hardware {
    path: u16,
    discovery_errors: std::collections::VecDeque<std::io::ErrorKind>,
    retry_block: Option<Arc<CommitBlock>>,
    basic_peer: [u8; 6],
    basic_receipt: (u32, u8),
    basic_writes: Vec<(u32, u8)>,
    usb_audio_available: bool,
    connected: bool,
    microphone_active: bool,
    generation: u32,
    capabilities: u16,
    stream: bool,
    ownership_flags: u8,
    ownership_session: u8,
    usb_playback: bool,
    input: u8,
    game_requested: bool,
    lose_game_reply: bool,
    firmware_patch: Option<u8>,
    audio_error: bool,
    stop_status_error: bool,
    ears: [u8; 2],
    revision: u32,
    ear_reads: usize,
    ear_age_ms: u32,
    features: Vec<u8>,
    reconnect_automatically: bool,
    finder: bool,
    finder_session: u32,
    heart_rate: Option<u32>,
    case: Option<CaseHardware>,
    reply: [u8; 64],
    legacy_replies: std::collections::VecDeque<[u8; 64]>,
    request: Vec<u8>,
    response: Vec<u8>,
    metadata: Option<Vec<u8>>,
    loud_sound: Option<bool>,
    transparency: Option<Vec<u8>>,
    clinical: Option<Vec<u8>>,
    fitting_write: Option<fn(&mut [u8])>,
    primary_revision: u32,
    after_request: Option<(u8, Vec<u8>, fn(&mut Hardware))>,
    stems: Option<StemHardware>,
    cached: std::collections::BTreeMap<u8, Vec<u8>>,
    op: u8,
    commit_block: Option<Arc<CommitBlock>>,
    stage_block: Option<Arc<CommitBlock>>,
    att_write_block: Option<Arc<CommitBlock>>,
    block_feature: Option<u8>,
    sequences: Vec<u32>,
    commits: Vec<(u8, Vec<u8>)>,
    lease: Option<u32>,
    lease_calls: Vec<(u8, u32)>,
    lease_error_action: Option<u8>,
    lease_bad_reply: bool,
    raw_requests: Vec<(u8, Vec<u8>)>,
    raw_error: bool,
    failure: u8,
    cancel_delay: u8,
    cancel_pending: bool,
}

#[derive(Default)]
struct CaseHardware {
    missing_bud_identity: bool,
    session: u32,
    held: bool,
    matched: bool,
    age: Option<u32>,
    queries: usize,
    renewals: usize,
    stops: usize,
}

#[derive(Default)]
struct StemHardware {
    owner: u32,
    local_call: bool,
    press: Option<(u32, u8)>,
    age_ms: u16,
    acknowledged: u32,
    discovery_block: Option<Arc<CommitBlock>>,
    gate_stage_block: Option<Arc<CommitBlock>>,
    lose_gate_reply: bool,
    lose_hearing_reply: bool,
    ignore_ack: bool,
    ca_writes: Vec<u8>,
    gain_swipe: Option<(u32, u32)>,
    legacy_snapshot: bool,
    previous: Vec<u32>,
    lose_previous_reply: bool,
    no_ca_report: bool,
    silent_hearing: bool,
    invalidate_modes_on_send: bool,
    fail_transparency: bool,
    handoff_after_hearing: bool,
}

#[derive(Default)]
struct CommitBlock {
    entered: AtomicBool,
    release: AtomicBool,
}

impl Hardware {
    fn new() -> Self {
        let mut reply = [0; 64];
        reply[..7].copy_from_slice(&[3, b'A', b'P', b'D', b'G', 1, 64]);
        reply[8..12].copy_from_slice(&1u32.to_le_bytes());
        Self {
            path: 1,
            discovery_errors: Default::default(),
            retry_block: None,
            basic_peer: [1, 2, 3, 4, 5, 6],
            basic_receipt: (0, 0),
            basic_writes: Vec::new(),
            usb_audio_available: true,
            connected: true,
            microphone_active: false,
            generation: 1,
            capabilities: 56,
            stream: false,
            ownership_flags: 0x63,
            ownership_session: 1,
            usb_playback: true,
            input: 1,
            game_requested: false,
            lose_game_reply: false,
            firmware_patch: None,
            audio_error: false,
            stop_status_error: false,
            ears: [0, 0],
            revision: 1,
            ear_reads: 0,
            ear_age_ms: 0,
            features: Vec::new(),
            reconnect_automatically: false,
            finder: false,
            finder_session: 1,
            heart_rate: None,
            case: None,
            reply,
            legacy_replies: Default::default(),
            request: Vec::new(),
            response: Vec::new(),
            metadata: None,
            loud_sound: None,
            transparency: None,
            clinical: None,
            fitting_write: None,
            primary_revision: 0,
            after_request: None,
            stems: None,
            cached: Default::default(),
            op: 0,
            commit_block: None,
            stage_block: None,
            att_write_block: None,
            block_feature: None,
            sequences: Vec::new(),
            commits: Vec::new(),
            lease: None,
            lease_calls: Vec::new(),
            lease_error_action: None,
            lease_bad_reply: false,
            raw_requests: Vec::new(),
            raw_error: false,
            failure: 0,
            cancel_delay: 0,
            cancel_pending: false,
        }
    }
    fn response(&mut self) -> Vec<u8> {
        if matches!(self.op, 1 | 2) {
            assert!(
                self.lease.is_some(),
                "Raw requests require the settings lease"
            );
            self.raw_requests.push((self.op, self.request.clone()));
            if self.stems.is_some() && self.op == 2 && self.request[4] == 9 {
                match self.request[6] {
                    // A client losing the commit receipt can still see the old
                    // cached gate revision. It cannot infer whether it applied.
                    0x33 if self.stems.as_ref().unwrap().lose_gate_reply => return Vec::new(),
                    id @ (0x2c | 0x33) if self.stems.as_ref().unwrap().invalidate_modes_on_send => {
                        self.cached.remove(&if id == 0x2c { 2 } else { 3 });
                        return Vec::new();
                    }
                    0x2c => {
                        let stems = self.stems.as_ref().unwrap();
                        if stems.handoff_after_hearing {
                            self.ownership_flags = 0x61;
                        }
                        if stems.silent_hearing {
                            return Vec::new();
                        }
                        self.cached.insert(2, self.request.clone());
                    }
                    0x33 => { self.cached.insert(3, self.request.clone()); }
                    0x0d => {
                        assert_eq!(self.request[7], 3);
                        if std::mem::take(&mut self.stems.as_mut().unwrap().fail_transparency) {
                            self.failure = 6;
                            return Vec::new();
                        }
                    }
                    _ => panic!("Unexpected control during a Hearing Aid toggle"),
                }
                self.revision += 1;
            }
            if self.raw_error {
                self.raw_error = false;
                self.failure = 6;
                return Vec::new();
            }
            if self.op == 2 && aap::parse_eq(&self.request).is_some() {
                self.cached.insert(7, self.request.clone());
                self.revision += 1;
            }
            if self.op == 1 {
                if let Some(case) = self.case.as_mut() {
                    match self.request.as_slice() {
                        [6, 1, 0, 0xff, 0xff, 0, 0x28, 0x44, 0xfd] => return vec![7, 0x10, 0, 0x1a, 0],
                        [8, 0x10, 0, 0x1a, 0, 3, 0x28] => {
                            let mut page = vec![9, 21];
                            for id in 1..=5 {
                                let value = 0x10 + 2 * id;
                                page.extend([value - 1, 0, 0x28, value, 0, 0x7a, 0x42, 4, 3, 0x73,
                                    0x2f, 0xd4, 0xbe, 0xef, 0x49, 0x3b, 0x94, id, 0, 0x86, 0x4f]);
                            }
                            return page;
                        }
                        [0x12, 0x12, 0, 1, 0x0b, 1] => {
                            assert!(case.held);
                            case.queries += 1;
                            return vec![0x13];
                        }
                        _ => {}
                    }
                }
                if let Some(value) = self.loud_sound {
                    return match self.request.as_slice() {
                        [6, 1, 0, 0xff, 0xff, 0, 0x28, ..] => vec![7, 0x30, 0, 0x40, 0],
                        [8, 0x30, 0, 0x40, 0, 3, 0x28] => vec![9, 21, 0x34, 0, 6, 0x35, 0,
                            0xfb, 0xb4, 0xeb, 0xe8, 0xbc, 0xaf, 0xaa, 0x82,
                            0xdb, 0x43, 0x21, 0x39, 8, 0xec, 0x8f, 0xa4],
                        [8, 0x35, 0, 0x40, 0, 3, 0x28] => vec![1, 8, 0x35, 0, 0x0a],
                        [0x0a, 0x35, 0] => vec![0x0b, u8::from(value)],
                        [0x52, 0x35, 0, 1] => { self.loud_sound = Some(true); Vec::new() }
                        _ => panic!("Unexpected Loud Sound Reduction request"),
                    };
                }
                if self.transparency.is_some() {
                    return match self.request[0] {
                        0x06 => vec![0x07, 0x30, 0, 0x40, 0],
                        0x08 if self.request[1] == 0x30 => {
                            let mut response = vec![0x09, 21, 0x34, 0, 0x0a, 0x35, 0];
                            response.extend_from_slice(&[0x90, 0x53, 0x4d, 0x74, 0xaf, 0x9e, 0x03, 0x94,
                                0xdb, 0x45, 0xab, 0xf7, 0xc1, 0x1c, 0x62, 0xd5]);
                            if self.clinical.is_some() {
                                response.extend_from_slice(&[0x38, 0, 0x0a, 0x39, 0]);
                                response.extend_from_slice(&[0x0a, 0x7e, 0x45, 0x41, 0x0b, 0x0f, 0x98, 0x90,
                                    0x6f, 0x4d, 0xc5, 0x95, 5, 0, 0x12, 0xa4]);
                            }
                            response
                        }
                        0x08 => vec![1, 8, self.request[1], self.request[2], 0x0a],
                        0x0a => [vec![0x0b], if self.request[1] == 0x35 {
                            self.transparency.clone().unwrap() } else { self.clinical.clone().unwrap() }].concat(),
                        0x12 if self.request[1] == 0x39 => {
                            let mut value = self.request[3..].to_vec();
                            self.fitting_write.expect("Unexpected clinical profile write")(&mut value);
                            self.clinical = Some(value);
                            vec![0x13]
                        }
                        0x12 => {
                            assert_eq!(self.request[1], 0x35, "Clinical profile writes are forbidden");
                            self.transparency = Some(self.request[3..].to_vec()); vec![0x13]
                        },
                        _ => panic!("Unexpected Custom Transparency request"),
                    };
                }
            }
            return if self.op == 1 {
                vec![0x0b, 7]
            } else {
                Vec::new()
            };
        }
        if self.op == 3 {
            if let Some(packet) = self.cached.get(&self.request[0]) {
                // A gate report must not advance the separate Hearing Aid revision.
                let revision = if self.request == [2] && self.stems.as_ref().is_some_and(|s| s.silent_hearing) {
                    1
                } else {
                    self.revision
                };
                return [0u32.to_le_bytes().as_slice(), revision.to_le_bytes().as_slice(), packet].concat();
            }
            if self.request == [1] {
                if let Some(packet) = self.metadata.as_ref() {
                    return [0u32.to_le_bytes().as_slice(), 1u32.to_le_bytes().as_slice(), packet].concat();
                }
            }
            if self.request == [5] {
                self.ear_reads += 1;
                return [
                    self.ear_age_ms.to_le_bytes().as_slice(),
                    self.revision.to_le_bytes().as_slice(),
                    &[4, 0, 4, 0, 6, 0, self.ears[0], self.ears[1]],
                ]
                .concat();
            }
            return Vec::new();
        }
        let feature = self.request[0];
        self.features.push(feature);
        match feature {
            37 => {
                let Some(live) = self.heart_rate.as_mut() else { self.failure = 7; return vec![] };
                assert_eq!(self.request.len(), 10);
                let word = |i| u32::from_le_bytes(self.request[i..i+4].try_into().unwrap());
                let (action, session, owner) = (self.request[1], word(2), word(6));
                let mut reply = vec![0; 20];
                reply[..5].copy_from_slice(&[1, 20, 1, 0, self.ownership_session]);
                if action == 0 {
                    assert_eq!((session, owner), (0, 0));
                    return reply;
                }
                assert_ne!(owner, 0);
                if session != u32::from(self.ownership_session)
                    || (action == 1 && *live != 0) || (action != 1 && *live != owner)
                {
                    self.failure = 3;
                    return vec![];
                }
                match action {
                    1 => { *live = owner; reply[2] = 3; }
                    2 => { reply[2] = 7; reply[3] = 72; reply[12] = 9; reply[16] = 5; }
                    3 => { *live = 0; }
                    _ => panic!("Unexpected heart-rate action"),
                }
                reply[8..12].copy_from_slice(&live.to_le_bytes());
                reply
            }
            34 => {
                if self.primary_revision == 0 {
                    self.failure = 7;
                    return vec![];
                }
                [vec![1, 1, 0, 0], self.primary_revision.to_le_bytes().to_vec(), 42u32.to_le_bytes().to_vec()].concat()
            }
            36 => {
                let Some(case) = self.case.as_mut() else { self.failure = 7; return vec![] };
                match self.request.as_slice() {
                    [36, 0] => {}
                    [36, 1] => {
                        if !case.held { case.session += 1; }
                        case.held = true;
                        case.renewals += 1;
                    }
                    [36, 2] => {
                        // Check at Stop. A later background settings read can
                        // already own a new lease by the time the test wakes.
                        assert!(self.lease.is_none(), "Case identification left a settings lease open");
                        case.held = false;
                        case.age = None;
                        case.stops += 1;
                    }
                    _ => panic!("Unexpected case request"),
                }
                let mut bytes = vec![0; 24];
                bytes[0] = 1;
                let active = case.held && case.matched;
                let age = case.age.filter(|_| active);
                bytes[1] = if !case.matched { 0 } else if !active { 128 } else if age.is_some() { 194 } else { 193 };
                bytes[2] = if age.is_some() { (-53i8) as u8 } else { 127 };
                bytes[4..8].copy_from_slice(&age.unwrap_or(u32::MAX).to_le_bytes());
                bytes[8] = u8::from(age.is_some());
                bytes[16..20].copy_from_slice(&case.session.to_le_bytes());
                bytes[20..24].copy_from_slice(&i32::MIN.to_le_bytes());
                bytes
            }
            35 => {
                let Some(stems) = self.stems.as_mut() else { self.failure = 7; return vec![] };
                assert_eq!(self.request.len(), 14);
                let word = |i| u32::from_le_bytes(self.request[i..i+4].try_into().unwrap());
                let (session, owner, ack) = (word(2), word(6), word(10));
                let mut reply = vec![0; 18];
                reply[0] = 1;
                let eligible = self.ownership_flags == 0x63 && self.input != 2 && !stems.local_call;
                reply[1] = if eligible { 3 } else { 1 };
                reply[4] = self.ownership_session;
                if self.request[1] == 0 {
                    assert_eq!((session, owner, ack), (0, 0, 0));
                    return reply;
                }
                assert_ne!(owner, 0);
                if session != u32::from(self.ownership_session) || (stems.owner != 0 && stems.owner != owner) {
                    self.failure = 3;
                    return vec![];
                }
                if self.request[1] == 2 {
                    stems.owner = 0;
                    stems.press = None;
                    return reply;
                }
                if !eligible {
                    self.failure = 2;
                    return vec![];
                }
                if self.request[1] == 3 {
                    assert_eq!(owner, stems.owner);
                    assert_eq!(stems.press.map(|(seq, _)| seq), Some(ack));
                    stems.previous.push(ack);
                    stems.press = None;
                    return reply;
                }
                assert_eq!(self.request[1], 1);
                // Firmware never grants a replacement lease on an old acknowledgement.
                if stems.owner == 0 && ack != 0 {
                    self.failure = 2;
                    return vec![];
                }
                stems.owner = owner;
                reply[1] = 15;
                reply[8..12].copy_from_slice(&owner.to_le_bytes());
                if let Some((seq, bud)) = stems.press {
                    if seq == ack && !stems.ignore_ack {
                        stems.acknowledged = ack;
                        stems.press = None;
                        stems.age_ms = 0;
                    } else {
                        reply[2] = 7;
                        reply[3] = bud;
                        reply[12..16].copy_from_slice(&seq.to_le_bytes());
                        reply[16..18].copy_from_slice(&stems.age_ms.to_le_bytes());
                    }
                }
                reply
            }
            1 if self.request.get(1) == Some(&0x2f) => {
                assert!(matches!(self.request.as_slice(), [1, 0x2f, 1 | 2, 0, 0, 0]));
                assert!(self.stems.as_ref().unwrap().gain_swipe.is_some());
                Vec::new()
            }
            1 if self.stems.is_some() => {
                assert!(matches!(self.request.as_slice(), [1, 0x28, 1 | 2, 0, 0, 0]));
                self.stems.as_mut().unwrap().ca_writes.push(self.request[2]);
                Vec::new()
            }
            2 if self.stems.as_ref().is_some_and(|s| !s.no_ca_report) => {
                let extended = self.request == [2, 1];
                assert!(extended || self.request == [2]);
                if extended && self.stems.as_ref().unwrap().legacy_snapshot {
                    self.failure = 1;
                    return Vec::new();
                }
                // CA applies silently. Its device report revision stays unchanged.
                let mut snapshot = vec![1, 1, 0x28, 0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0];
                if let Some((revision, value)) = self.stems.as_ref().unwrap().gain_swipe.filter(|_| extended) {
                    snapshot[1] += 1;
                    snapshot.extend([0x2f, 0, 0, 0, 0]);
                    snapshot.extend(revision.to_le_bytes());
                    snapshot.extend(value.to_le_bytes());
                }
                snapshot
            }
            20 => {
                let mut reply = vec![0; 32];
                reply[..5].copy_from_slice(&[1, 32, self.ownership_flags, 0, 1]);
                reply[8] = self.ownership_session;
                reply[12..18].copy_from_slice(&self.basic_peer);
                reply
            }
            24 => match self.firmware_patch {
                Some(patch) => vec![1, 0, 1, patch, 0, 0],
                None => {
                    self.failure = 7;
                    Vec::new()
                }
            },
            5 => {
                let mut counters = vec![0; 64];
                counters[0] = 1;
                counters
            }
            30 => {
                let mut status = vec![1, 2, 4, 2, 50, 1, 25, 0];
                for n in [8u32, 50, 100, 60, 40, 9] { status.extend(n.to_le_bytes()); }
                status
            }
            10 => {
                assert_eq!(self.request.len(), 6);
                let action = self.request[1];
                let token = u32::from_le_bytes(self.request[2..].try_into().unwrap());
                self.lease_calls.push((action, token));
                if self.lease_error_action == Some(action) {
                    self.lease_error_action = None;
                    self.lease = None;
                    self.failure = 3;
                    return Vec::new();
                }
                match action {
                    0 => {
                        assert_eq!(token, 0);
                        assert!(
                            self.lease.is_none(),
                            "A coordinator must not reacquire its lease"
                        );
                        self.lease = Some(0x7654_3210);
                        if self.lease_bad_reply {
                            return vec![1, 0, 0, 0, 0];
                        }
                        [vec![1], self.lease.unwrap().to_le_bytes().to_vec()].concat()
                    }
                    1 | 2 => {
                        if self.lease != Some(token) {
                            self.failure = 3;
                        } else if action == 2 {
                            self.lease = None;
                        }
                        Vec::new()
                    }
                    _ => panic!("Unexpected lease action"),
                }
            }
            2 => vec![1, 0],
            6 | 7 => {
                let missing = self.case.as_ref().is_some_and(|c| c.missing_bud_identity);
                if feature == 6 {
                    assert!(!missing, "case-only search must wait for bud identity");
                    self.finder = true;
                    self.finder_session += 1;
                }
                let mut bytes = vec![0; 24];
                bytes[0] = 1;
                bytes[1] = if missing { 0 } else { 0x80 | u8::from(self.finder) };
                bytes[16..20].copy_from_slice(&self.finder_session.to_le_bytes());
                bytes[2] = 127;
                bytes[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
                bytes[20..24].copy_from_slice(&i32::MIN.to_le_bytes());
                bytes
            }
            8 => {
                self.finder = false;
                Vec::new()
            }
            4 | 9 => {
                if feature == 4 {
                    assert!(matches!(self.request.as_slice(), [4, 0 | 1]));
                    self.game_requested = self.request[1] == 1;
                }
                let mut bytes = vec![0; 20];
                bytes[0] = 1;
                bytes[12] = u8::from(self.game_requested);
                bytes[13] = bytes[12]; // Firmware accepts On before the AirPods confirm it.
                bytes[14] = self.input;
                bytes[16..18].copy_from_slice(&u16::MAX.to_le_bytes());
                bytes[18..20].copy_from_slice(&100u16.to_le_bytes());
                bytes
            }
            23 => {
                match self.request.as_slice() {
                    [23] => {}
                    [23, value @ (0 | 1)] => self.reconnect_automatically = *value == 1,
                    _ => panic!("Unexpected reconnect policy request"),
                }
                vec![1, u8::from(self.reconnect_automatically)]
            }
            _ => panic!("Unexpected feature {feature}"),
        }
    }
    fn cancelled(&mut self) {
        self.reply[16..18].copy_from_slice(&1u16.to_le_bytes());
        self.reply[18..20].fill(0);
        self.reply[20] = 1;
        self.reply[21] = 4;
        self.reply[22..].fill(0);
        self.reply[22] = 8;
        self.cancel_pending = false;
    }
}

mod dongle_hid {
    use super::*;
    pub struct Device {
        pub path: Vec<u16>,
        pub serial: String,
        pub usb_audio_available: bool,
        hardware: Arc<Mutex<Hardware>>,
    }
    pub fn discover(_: Option<&[u16]>) -> std::io::Result<Vec<Device>> {
        let hardware = USB.lock().unwrap().as_ref().unwrap().clone();
        let retry = {
            let mut h = hardware.lock().unwrap();
            if let Some(error) = h.discovery_errors.pop_front() {
                return Err(error.into());
            }
            h.retry_block.take()
        };
        if let Some(block) = retry {
            block.entered.store(true, Ordering::Release);
            until(|| block.release.load(Ordering::Acquire));
        }
        let h = hardware.lock().unwrap();
        Ok(vec![Device {
            path: vec![h.path],
            serial: "test-board".into(),
            usb_audio_available: h.usb_audio_available,
            hardware: hardware.clone(),
        }])
    }
    impl Device {
        pub fn read(&self) -> std::io::Result<dongle_protocol::Report> {
            let h = self.hardware.lock().unwrap();
            if self.path != [h.path] {
                return Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "USB re-enumerated"));
            }
            Ok(dongle_protocol::Report {
                state: ntpods_ipc::DongleState {
                    present: true,
                    connected: h.connected,
                    microphone_active: h.microphone_active,
                    controls_ready: h.connected,
                    selected: true,
                    streaming: h.stream,
                    usb_playback: h.usb_playback,
                    generation: h.generation,
                    capabilities: h.capabilities,
                    ..Default::default()
                },
                address: h.basic_peer,
                sequence: h.basic_receipt.0,
                opcode: h.basic_receipt.1,
                result: u8::from(h.basic_receipt.0 != 0),
            })
        }
        pub fn read_feature(&self, id: u8) -> std::io::Result<[u8; 64]> {
            assert_eq!(id, 3);
            let mut h = self.hardware.lock().unwrap();
            if let Some(reply) = h.legacy_replies.pop_front() {
                h.reply = reply;
                return Ok(reply);
            }
            if h.cancel_pending {
                if h.cancel_delay == 0 {
                    h.cancelled();
                } else {
                    h.cancel_delay -= 1;
                }
            }
            if h.stop_status_error
                && h.op == 7
                && h.request == [7]
                && h.reply[21] == 3
                && h.features.last() == Some(&7)
                && h.features.contains(&8)
            {
                h.stop_status_error = false;
                return Err(std::io::Error::other("Simulated post-Stop status error"));
            }
            if h.lose_game_reply && h.op == 7 && h.request.first() == Some(&4) && h.reply[21] == 3 {
                h.lose_game_reply = false;
                return Err(std::io::Error::other("Simulated lost Game Mode receipt"));
            }
            if h.op == 2 && h.request.starts_with(&[4, 0, 4, 0, 9, 0, 0x33]) && h.reply[21] == 3
                && h.stems.as_ref().is_some_and(|s| s.lose_gate_reply) {
                h.stems.as_mut().unwrap().lose_gate_reply = false;
                return Err(std::io::Error::other("Simulated lost hearing gate receipt"));
            }
            if h.op == 2 && h.request.starts_with(&[4, 0, 4, 0, 9, 0, 0x2c]) && h.reply[21] == 3
                && h.stems.as_ref().is_some_and(|s| s.lose_hearing_reply) {
                h.stems.as_mut().unwrap().lose_hearing_reply = false;
                return Err(std::io::Error::other("Simulated lost Hearing Aid receipt"));
            }
            if h.op == 7 && h.request.starts_with(&[35, 3]) && h.reply[21] == 3
                && h.stems.as_ref().is_some_and(|s| s.lose_previous_reply) {
                h.stems.as_mut().unwrap().lose_previous_reply = false;
                return Err(std::io::Error::other("Simulated lost Previous receipt"));
            }
            if h.audio_error && h.op == 7 && h.request == [9] && h.reply[21] == 3 {
                return Err(std::io::Error::other("Simulated USB error"));
            }
            Ok(h.reply)
        }
        pub fn write(&self, bytes: [u8; 64]) -> std::io::Result<()> {
            let mut h = self.hardware.lock().unwrap();
            if bytes[0] == 2 {
                let sequence = u32::from_le_bytes(bytes[18..22].try_into().unwrap());
                if sequence != h.basic_receipt.0 {
                    h.basic_writes.push((sequence, bytes[7]));
                }
                return Ok(());
            }
            assert_eq!(bytes[0], 3);
            let op = bytes[7];
            assert!(
                !h.cancel_pending,
                "A queued Cancel must finish before the next request"
            );
            match op {
                1 | 2 | 3 | 7 => {
                    h.op = op;
                    h.failure = 0;
                    let offset = usize::from(u16::from_le_bytes(bytes[18..20].try_into().unwrap()));
                    if offset == 0 { h.request.clear(); }
                    assert_eq!(offset, h.request.len());
                    h.request.extend_from_slice(&bytes[22..22 + usize::from(bytes[20])]);
                    h.reply = bytes;
                    let received = h.request.len() as u16;
                    h.reply[18..20].copy_from_slice(&received.to_le_bytes());
                    h.reply[20] = 0;
                    h.reply[21] = 1;
                    h.reply[22..].fill(0);
                }
                6 => {
                    h.sequences
                        .push(u32::from_le_bytes(bytes[12..16].try_into().unwrap()));
                    let request = (h.op, h.request.clone());
                    h.commits.push(request);
                    let response = h.response();
                    if h.after_request.as_ref().is_some_and(|(op, prefix, _)| {
                        *op == h.op && h.request.starts_with(prefix)
                    }) {
                        let (_, _, action) = h.after_request.take().unwrap();
                        action(&mut h);
                    }
                    h.response = response.clone();
                    h.reply[16..18].copy_from_slice(&(response.len() as u16).to_le_bytes());
                    h.reply[18..20].fill(0);
                    let count = response.len().min(42);
                    h.reply[20] = count as u8;
                    h.reply[21] = 3;
                    h.reply[22..].fill(0);
                    h.reply[22..22 + count].copy_from_slice(&response[..count]);
                    if h.failure != 0 {
                        h.reply[16..18].copy_from_slice(&1u16.to_le_bytes());
                        h.reply[20] = 1;
                        h.reply[21] = 4;
                        h.reply[22] = h.failure;
                    }
                }
                4 => {
                    let offset = usize::from(u16::from_le_bytes(bytes[18..20].try_into().unwrap()));
                    let page = h.response[offset..h.response.len().min(offset + 42)].to_vec();
                    h.reply[18..20].copy_from_slice(&bytes[18..20]);
                    h.reply[20] = page.len() as u8;
                    h.reply[22..].fill(0);
                    h.reply[22..22 + page.len()].copy_from_slice(&page);
                }
                5 => {
                    if h.cancel_delay == 0 {
                        h.cancelled();
                    } else {
                        h.cancel_pending = true;
                    }
                }
                _ => panic!("Unexpected RPC operation {op}"),
            }
            let block = if op == 1 && matches!(h.request.first(), Some(0x12 | 0x52)) {
                h.att_write_block.take()
            } else if op == 1 && h.request.first() == Some(&6) {
                // Background reads must not consume the block before this gesture.
                h.stems.as_mut().filter(|s| s.acknowledged != 0).and_then(|s| s.discovery_block.take())
            } else if op == 2 && h.request.starts_with(&[4, 0, 4, 0, 9, 0, 0x33]) {
                h.stems.as_mut().and_then(|s| s.gate_stage_block.take())
            } else if op == 6 && h.block_feature.is_none_or(|id| h.op == 7 && h.request[0] == id) {
                h.commit_block.take()
            } else if op == 7 && h.block_feature.is_none_or(|id| id == h.request[0]) {
                h.stage_block.take()
            } else {
                None
            };
            drop(h);
            if let Some(block) = block {
                block.entered.store(true, Ordering::Release);
                until(|| block.release.load(Ordering::Acquire));
            }
            Ok(())
        }
    }
}

struct Fixture {
    ctx: Ctx,
    hardware: Arc<Mutex<Hardware>>,
    _gate: MutexGuard<'static, ()>,
}
impl Fixture {
    fn new() -> Self {
        Self::start(true)
    }
    fn start(health_worker: bool) -> Self {
        Self::start_config(health_worker, |_| {})
    }
    fn start_config(health_worker: bool, configure: impl FnOnce(&mut Hardware)) -> Self {
        let gate = TEST_GATE.lock().unwrap();
        *PLAYER.lock().unwrap() = Player::default();
        let hardware = Arc::new(Mutex::new(Hardware::new()));
        configure(&mut hardware.lock().unwrap());
        *USB.lock().unwrap() = Some(hardware.clone());
        let ctx = Ctx::for_test();
        dongle::start(ctx.clone());
        if health_worker {
            dongle_health::start(ctx.clone());
        }
        let fixture = Self {
            ctx,
            hardware,
            _gate: gate,
        };
        if health_worker {
            until(|| fixture.hardware.lock().unwrap().ear_reads >= 2);
        }
        fixture
    }
    fn pause(&self) {
        let mut h = self.hardware.lock().unwrap();
        h.ears = [1, 0];
        h.revision += 1;
        drop(h);
        until(|| PLAYER.lock().unwrap().pauses == 1);
        self.hardware.lock().unwrap().usb_playback = false;
        until(|| !self.ctx.state.lock().unwrap().dongle.usb_playback);
    }
    fn reinsert(&self) {
        self.wear([0, 0]);
    }
    fn wear(&self, statuses: [u8; 2]) {
        let mut h = self.hardware.lock().unwrap();
        h.ears = statuses;
        h.ear_age_ms = 0;
        h.revision += 1;
    }
    fn audio_queries(&self) -> usize {
        self.hardware
            .lock()
            .unwrap()
            .features
            .iter()
            .filter(|feature| **feature == 9)
            .count()
    }
}
#[test]
fn ownership_is_observed_on_stream_edges_without_claiming_audio_or_issuing_periodic_reads() {
    let fixture = Fixture::start_config(true, |h| {
        h.capabilities |= 512;
        h.stream = true;
    });
    let owner = || fixture.ctx.state.lock().unwrap().dongle.health.audio_owned;
    let queries = || fixture.hardware.lock().unwrap().features.iter().filter(|id| **id == 20).count();
    until(|| owner() == Some(true));
    assert_eq!(queries(), 1);
    // Pausing the player while retaining ownership is not a handoff.
    fixture.hardware.lock().unwrap().stream = false;
    until(|| queries() == 2 && owner() == Some(true));
    until(|| queries() == 3 && owner() == Some(true));
    fixture.hardware.lock().unwrap().stream = true;
    until(|| queries() == 4 && owner() == Some(true));
    {
        let mut h = fixture.hardware.lock().unwrap();
        h.stream = false;
        h.ownership_flags = 0x61;
    }
    until(|| queries() == 5 && owner() == Some(false));
    {
        let mut h = fixture.hardware.lock().unwrap();
        h.stream = true;
        h.ownership_flags = 0x67; // A pending claim is not an acknowledgement.
    }
    until(|| queries() == 6 && owner().is_none());
    fixture.hardware.lock().unwrap().ownership_flags = 0x63;
    until(|| queries() == 7 && owner() == Some(true));
    let reads = fixture.audio_queries();
    until_within(Duration::from_secs(4), || fixture.audio_queries() > reads);
    assert_eq!(queries(), 7);
    {
        let mut h = fixture.hardware.lock().unwrap();
        h.ownership_session = 2;
        h.stream = false;
    }
    until(|| queries() == 8 && owner().is_none());
    assert!(!fixture.hardware.lock().unwrap().features.contains(&21));
}

#[test]
fn usb_pause_cannot_revive_a_phone_profile_cached_before_pc_playback() {
    let f = Fixture::start_config(true, |h| {
        h.capabilities |= 512;
        h.stream = true;
        h.usb_playback = false;
        h.input = 2;
    });
    let state = || f.ctx.state.lock().unwrap().dongle.clone();
    until(|| state().health.audio.as_ref().is_some_and(|a| a.input == 2));
    {
        let mut h = f.hardware.lock().unwrap();
        h.usb_playback = true;
        h.input = 1;
    }
    until(|| state().usb_playback && state().health.audio_owned == Some(true));
    {
        let mut h = f.hardware.lock().unwrap();
        h.usb_playback = false;
        h.input = 0;
    }
    until(|| !state().usb_playback && state().health.audio_owned == Some(true));
    assert!(state().health.audio.as_ref().is_none_or(|a| a.input != 2));
}

#[test]
fn ownership_rechecks_live_input_changes_and_a_late_handoff_after_suspend() {
    let fixture = Fixture::start_config(true, |h| {
        h.capabilities |= 512;
        h.usb_playback = false;
    });
    let owner = || fixture.ctx.state.lock().unwrap().dongle.health.audio_owned;
    let queries = || fixture.hardware.lock().unwrap().features.iter().filter(|id| **id == 20).count();
    until(|| owner() == Some(true));
    let reads = fixture.audio_queries();
    until_within(Duration::from_secs(4), || fixture.audio_queries() > reads);
    assert_eq!(queries(), 1, "An idle connection is not a falling edge");

    fixture.hardware.lock().unwrap().stream = true;
    until(|| queries() == 2 && owner() == Some(true));
    // The relay and USB input share the same outgoing stereo stream.
    fixture.hardware.lock().unwrap().usb_playback = true;
    until(|| queries() == 3 && owner() == Some(true));
    fixture.hardware.lock().unwrap().stream = false;
    until(|| queries() == 4 && owner() == Some(true));
    fixture.hardware.lock().unwrap().ownership_flags = 0x61;
    until(|| queries() == 5 && owner() == Some(false));
    fixture.hardware.lock().unwrap().usb_playback = false;
    let reads = fixture.audio_queries();
    until_within(Duration::from_secs(4), || fixture.audio_queries() > reads);
    assert_eq!(queries(), 5, "No repeated checks or input polling after suspend");
}

#[test]
fn basic_command_uses_the_last_receipt_under_the_shared_board_lock() {
    let fixture = Fixture::start_config(false, |h| {
        h.capabilities |= 4;
        h.basic_receipt = (40, 4);
    });
    let state = fixture.ctx.state.lock().unwrap().dongle.clone();
    let command = ntpods_ipc::Command::DongleControl {
        session: state.session, generation: state.generation, opcode: 4, argument: 0,
    };
    // Independent context with its own local mutex, just like a CLI on the same board.
    let other = Ctx::for_test();
    let lock = dongle_rpc::lock_transaction(&other, "test-board", None).unwrap();
    assert!(dongle::apply(&fixture.ctx, &command));
    fixture.hardware.lock().unwrap().basic_receipt = (41, 4);
    drop(lock);
    until(|| !fixture.hardware.lock().unwrap().basic_writes.is_empty());
    assert_eq!(fixture.hardware.lock().unwrap().basic_writes, [(42, 4)]);
    assert!(dongle_rpc::lock_transaction(&other, "test-board", Some(Instant::now())).is_err());
    fixture.hardware.lock().unwrap().basic_receipt = (42, 4);
    until(|| !fixture.ctx.state.lock().unwrap().dongle.pending);
    assert!(fixture.ctx.state.lock().unwrap().dongle.error.is_none());

    // A replacement peer can appear while a command waits, even before generation changes.
    let lock = dongle_rpc::lock_transaction(&other, "test-board", None).unwrap();
    assert!(dongle::apply(&fixture.ctx, &command));
    fixture.hardware.lock().unwrap().basic_peer[0] = 9;
    drop(lock);
    until(|| !fixture.ctx.state.lock().unwrap().dongle.pending);
    assert_eq!(fixture.ctx.state.lock().unwrap().dongle.error.as_deref(), Some("stale"));
    assert_eq!(fixture.hardware.lock().unwrap().basic_writes, [(42, 4)]);
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.ctx.shutting_down.store(true, Ordering::Release);
        until(|| self.ctx.dongle.stopped.load(Ordering::Acquire));
        *USB.lock().unwrap() = None;
    }
}
fn until(condition: impl FnMut() -> bool) {
    until_within(Duration::from_secs(2), condition);
}
fn until_within(timeout: Duration, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !condition() {
        assert!(
            Instant::now() < deadline,
            "Worker did not reach the expected state"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn incomplete_hid_inventory_keeps_the_session_and_one_pending_receipt() {
    use ntpods_ipc::Command;
    let f = Fixture::start_config(false, |h| h.capabilities |= 1);
    let d = f.ctx.state.lock().unwrap().dongle.clone();
    let block = Arc::new(CommitBlock::default());
    {
        let mut h = f.hardware.lock().unwrap();
        h.discovery_errors.push_back(std::io::ErrorKind::WouldBlock);
        h.retry_block = Some(block.clone());
    }
    // The next inventory is two seconds after boot. Keep a live receipt across it.
    std::thread::sleep(Duration::from_millis(850));
    let control = Command::DongleControl {
        session: d.session, generation: d.generation, opcode: 1, argument: 0,
    };
    dongle::apply(&f.ctx, &control);
    until(|| !f.hardware.lock().unwrap().basic_writes.is_empty());
    until(|| block.entered.load(Ordering::Acquire));
    assert!(!f.ctx.dongle.inventory_ready());
    assert!(f.ctx.state.lock().unwrap().dongle.pending);
    assert!(settings_session(&f).feature(&[9]).is_err());
    dongle::apply(&f.ctx, &Command::SelectDongle { serial: "test-board".into() });
    assert_eq!(f.ctx.state.lock().unwrap().dongle.error.as_deref(), Some("stale"));
    f.hardware.lock().unwrap().basic_receipt = (1, 1);
    block.release.store(true, Ordering::Release);
    until(|| !f.ctx.state.lock().unwrap().dongle.pending);
    let after = f.ctx.state.lock().unwrap().dongle.clone();
    assert_eq!(after.session, d.session);
    assert!(after.error.is_none());
    assert!(f.ctx.dongle.inventory_ready());
    assert_eq!(f.hardware.lock().unwrap().basic_writes, [(1, 1)]);
}

#[test]
fn incomplete_hid_inventory_cancels_staged_writes_but_preserves_committed_receipts() {
    for committed in [false, true] {
        let f = Fixture::start(false);
        let command = Arc::new(CommitBlock::default());
        let retry = Arc::new(CommitBlock::default());
        {
            let mut h = f.hardware.lock().unwrap();
            h.discovery_errors.push_back(std::io::ErrorKind::WouldBlock);
            h.retry_block = Some(retry.clone());
            if committed {
                h.commit_block = Some(command.clone());
            } else {
                h.stage_block = Some(command.clone());
            }
        }
        std::thread::sleep(Duration::from_millis(850));
        let mut rpc = settings_session(&f);
        let job = std::thread::spawn(move || rpc.feature(&[4, 1]));
        until(|| command.entered.load(Ordering::Acquire));
        until(|| retry.entered.load(Ordering::Acquire));
        command.release.store(true, Ordering::Release);
        let result = job.join().unwrap();
        retry.release.store(true, Ordering::Release);
        assert_eq!(result.is_ok(), committed);
        let h = f.hardware.lock().unwrap();
        assert_eq!(h.game_requested, committed);
        assert_eq!(h.commits.len(), usize::from(committed));
    }
}

#[test]
fn duplicate_serial_or_persistently_incomplete_inventory_retires_the_handle() {
    use std::io::ErrorKind::{InvalidData, WouldBlock};
    for errors in [vec![InvalidData], vec![WouldBlock, WouldBlock]] {
        let f = Fixture::start(false);
        let d = f.ctx.state.lock().unwrap().dongle.clone();
        let mut rpc = settings_session(&f);
        f.hardware.lock().unwrap().discovery_errors = errors.into();
        until_within(Duration::from_secs(3), || {
            f.ctx.state.lock().unwrap().dongle.error.as_deref() == Some("discovery")
        });
        assert!(f.ctx.state.lock().unwrap().dongle.available_devices.is_empty());
        assert!(rpc.feature(&[9]).is_err());
        assert!(dongle::research_device(&f.ctx, d.session, d.generation).is_none());
        until(|| f.ctx.state.lock().unwrap().dongle.connected);
        assert_ne!(f.ctx.state.lock().unwrap().dongle.session, d.session);
        assert!(rpc.feature(&[9]).is_err());
    }
}

fn hold_first_initial_read() -> (Fixture, Arc<CommitBlock>) {
    let block = Arc::new(CommitBlock::default());
    let f = Fixture::start_config(false, |h| {
        let mut metadata = vec![4, 0, 4, 0, 0x1d, 0, 2, 0, 0, 4, 0];
        for field in ["", "A3063", "", "", "9A348", "", "", "", "", "", ""] {
            metadata.extend_from_slice(field.as_bytes());
            metadata.push(0);
        }
        h.capabilities |= 1;
        h.metadata = Some(metadata);
        h.block_feature = Some(10);
        h.commit_block = Some(block.clone());
    });
    dongle_health::start(f.ctx.clone());
    until(|| block.entered.load(Ordering::Acquire));
    (f, block)
}

#[test]
fn game_mode_waits_for_the_initial_read_once_and_never_crosses_a_pair_change() {
    use ntpods_ipc::Command;
    for replace in [false, true] {
        let (f, block) = hold_first_initial_read();
        let d = f.ctx.state.lock().unwrap().dongle.clone();
        let command = Command::DongleHealth {
            session: d.session, generation: d.generation,
            command: Box::new(Command::SetPlaybackGameMode { enabled: true }),
        };
        dongle_health::apply(&f.ctx, &command);
        assert!(f.ctx.state.lock().unwrap().dongle.health.device_settings_pending);
        assert!(!f.hardware.lock().unwrap().features.contains(&4));
        if replace {
            {
                let mut h = f.hardware.lock().unwrap();
                h.basic_peer[0] += 1;
                h.metadata = None;
                h.lease = None;
            }
            until(|| f.ctx.state.lock().unwrap().dongle.pair_token != d.pair_token);
        }
        block.release.store(true, Ordering::Release);
        until(|| !dongle_health::busy(&f.ctx));
        if !replace {
            until(|| f.ctx.state.lock().unwrap().dongle.health.audio.as_ref()
                .is_some_and(|audio| audio.game_mode_requested));
        }
        let h = f.hardware.lock().unwrap();
        assert_eq!(h.features.iter().filter(|id| **id == 4).count(), usize::from(!replace));
        if !replace {
            let sent = h.commits.iter().position(|(op, body)| *op == 7 && body == &[4, 1]).unwrap();
            assert_eq!(h.commits[..sent].iter()
                .filter(|(op, body)| *op == 7 && body.starts_with(&[10, 0])).count(), 1);
        }
    }
}

#[test]
fn reconnect_click_gets_the_next_turn_after_an_initial_read() {
    let (f, block) = hold_first_initial_read();
    let d = f.ctx.state.lock().unwrap().dongle.clone();
    dongle::apply(&f.ctx, &ntpods_ipc::Command::DongleControl {
        session: d.session, generation: d.generation, opcode: 1, argument: 0,
    });
    assert!(f.ctx.state.lock().unwrap().dongle.pending);
    let reads = f.hardware.lock().unwrap().ear_reads;
    block.release.store(true, Ordering::Release);
    until(|| !f.hardware.lock().unwrap().basic_writes.is_empty());
    assert_eq!(f.hardware.lock().unwrap().ear_reads, reads);
    f.hardware.lock().unwrap().basic_receipt = (1, 1);
    until(|| !f.ctx.state.lock().unwrap().dongle.pending);
    assert_eq!(f.hardware.lock().unwrap().basic_writes, [(1, 1)]);
}

#[test]
fn audio_refresh_survives_bad_metadata_and_expires_on_audio_failure() {
    let f = Fixture::new();
    let audio = || f.ctx.state.lock().unwrap().dongle.health.audio.clone();
    assert!(!audio().unwrap().game_mode_requested);
    {
        let mut h = f.hardware.lock().unwrap();
        h.metadata = Some(Vec::new());
        h.game_requested = true;
    }
    until_within(Duration::from_secs(3), || {
        let state = f.ctx.state.lock().unwrap();
        let health = &state.dongle.health;
        !health.available && health.audio.as_ref().is_some_and(|a| a.game_mode_requested)
    });
    f.hardware.lock().unwrap().audio_error = true;
    until_within(Duration::from_secs(3), || audio().is_none());
}

#[test]
fn opt_in_motion_read_is_separate_from_idle_only_bud_reports() {
    use ntpods_ipc::Command;
    let f = Fixture::new();
    let d = f.ctx.state.lock().unwrap().dongle.clone();
    assert!(d.usb_playback);
    assert!(!f.hardware.lock().unwrap().features.contains(&30));
    let send = |command| dongle_health::apply(&f.ctx, &Command::DongleHealth {
        session: d.session, generation: d.generation, command: Box::new(command),
    });
    assert!(send(Command::GetDonglePerformance));
    until(|| f.ctx.state.lock().unwrap().dongle.health.motion_status.is_some());
    let health = f.ctx.state.lock().unwrap().dongle.health.clone();
    assert!(health.performance.is_some());
    assert_eq!(health.motion_status.unwrap().published, 60);
    assert!(send(Command::ReadDongleReport { request_id: 1 }));
    until(|| !dongle_health::busy(&f.ctx));
    let hw = f.hardware.lock().unwrap();
    assert_eq!(hw.features.iter().filter(|id| **id == 30).count(), 1);
    assert!(!hw.features.contains(&31));
}

#[test]
fn control_only_board_reads_and_changes_its_reconnect_policy_without_airpods() {
    use ntpods_ipc::Command;
    let fixture = Fixture::start_config(false, |h| {
        h.connected = false;
        h.usb_audio_available = false;
        h.usb_playback = false;
    });
    dongle_health::start(fixture.ctx.clone());
    until(|| fixture.ctx.state.lock().unwrap().dongle.health.reconnect_automatically == Some(false));
    let d = fixture.ctx.state.lock().unwrap().dongle.clone();
    let set = Command::DongleHealth {
        session: d.session,
        generation: d.generation,
        command: Box::new(Command::SetDongleReconnectPolicy { automatic: true }),
    };
    assert!(dongle_health::apply(&fixture.ctx, &set));
    until(|| fixture.ctx.state.lock().unwrap().dongle.health.reconnect_automatically == Some(true));
    assert!(fixture.hardware.lock().unwrap().reconnect_automatically);
    assert!(!fixture.ctx.state.lock().unwrap().dongle.connected);
    fixture.hardware.lock().unwrap().reconnect_automatically = false;
    until_within(Duration::from_secs(5), || {
        fixture.ctx.state.lock().unwrap().dongle.health.reconnect_automatically == Some(false)
    });
}

#[test]
fn lost_game_reply_is_reconciled_without_replaying_the_write() {
    use ntpods_ipc::Command;
    let f = Fixture::new();
    let d = f.ctx.state.lock().unwrap().dongle.clone();
    for enabled in [true, false] {
        f.hardware.lock().unwrap().lose_game_reply = true;
        assert!(dongle_health::apply(&f.ctx, &Command::DongleHealth {
            session: d.session,
            generation: d.generation,
            command: Box::new(Command::SetPlaybackGameMode { enabled }),
        }));
        until(|| {
            let state = f.ctx.state.lock().unwrap();
            let health = &state.dongle.health;
            !health.device_settings_pending && health.device_settings_error.is_none()
                && health.audio.as_ref().is_some_and(|a| a.game_mode_requested == enabled)
        });
        let h = f.hardware.lock().unwrap();
        assert!(!h.lose_game_reply);
        let write = vec![4, u8::from(enabled)];
        assert_eq!(h.commits.iter().filter(|(op, body)| *op == 7 && body == &write).count(), 1);
    }
}

#[test]
fn game_mode_toggle_reaches_the_connected_pair_when_metadata_is_unreadable() {
    use ntpods_ipc::Command;
    let fixture = Fixture::start_config(false, |h| h.metadata = Some(Vec::new()));
    until(|| fixture.ctx.state.lock().unwrap().dongle.controls_ready);
    let d = fixture.ctx.state.lock().unwrap().dongle.clone();
    let toggle = |enabled| Command::DongleHealth {
        session: d.session,
        generation: d.generation,
        command: Box::new(Command::SetPlaybackGameMode { enabled }),
    };
    let wait_for_receipt = |enabled, phase: &str| {
        until(|| {
            let state = fixture.ctx.state.lock().unwrap();
            let health = &state.dongle.health;
            !health.device_settings_pending
                && health.audio.as_ref().is_some_and(|audio| {
                    audio.game_mode_requested == enabled && audio.game_mode_state == phase
                })
        });
    };
    assert!(dongle_health::apply(&fixture.ctx, &toggle(true)));
    dongle_health::start(fixture.ctx.clone());
    wait_for_receipt(true, "pending");
    assert_eq!(
        fixture.hardware.lock().unwrap().commits.first(),
        Some(&(7, vec![4, 1]))
    );
    assert!(dongle_health::apply(&fixture.ctx, &toggle(false)));
    wait_for_receipt(false, "off");
}

#[test]
fn game_off_waits_for_a_legacy_reader_to_finish_before_claiming_the_next_sequence() {
    let fixture = Fixture::start_config(false, |h| h.game_requested = true);
    until(|| fixture.ctx.state.lock().unwrap().dongle.controls_ready);
    let d = fixture.ctx.state.lock().unwrap().dongle.clone();
    {
        let mut h = fixture.hardware.lock().unwrap();
        let mut report = h.reply;
        report[7] = 7;
        report[12..16].copy_from_slice(&99u32.to_le_bytes());
        report[21] = 2;
        h.reply = report; // Already busy when the app opens its session.
        h.legacy_replies.push_back(report);
        report[21] = 3;
        report[16] = 120;
        report[20] = 42;
        h.legacy_replies.push_back(report);
        report[18] = 42;
        h.legacy_replies.push_back(report);
        report[18] = 84;
        report[20] = 36;
        h.legacy_replies.push_back(report);
    }
    let mut rpc = dongle_rpc::Session::open(fixture.ctx.clone(), d.session, d.generation).unwrap();
    let result = rpc.feature(&[4, 0]).unwrap();
    assert!(!dongle_features::audio(&result).unwrap().game_mode_requested);
    let h = fixture.hardware.lock().unwrap();
    assert!(h.legacy_replies.is_empty());
    assert_eq!(h.commits, [(7, vec![4, 0])]);
    assert_eq!(h.sequences, [100]);
}

#[test]
fn game_off_rechecks_generation_while_waiting_and_keeps_foreign_work_intact() {
    let fixture = Fixture::start(false);
    until(|| fixture.ctx.state.lock().unwrap().dongle.controls_ready);
    let d = fixture.ctx.state.lock().unwrap().dongle.clone();
    {
        let mut h = fixture.hardware.lock().unwrap();
        let mut report = h.reply;
        report[21] = 1;
        h.legacy_replies.push_back(report);
        report[8..12].copy_from_slice(&d.generation.wrapping_add(1).to_le_bytes());
        h.legacy_replies.push_back(report);
    }
    let mut rpc = dongle_rpc::Session::open(fixture.ctx.clone(), d.session, d.generation).unwrap();
    assert!(rpc.feature(&[4, 0]).unwrap_err().contains("connection changed"));
    let h = fixture.hardware.lock().unwrap();
    assert!(h.commits.is_empty());
    assert!(h.request.is_empty());
    assert!(!h.cancel_pending);
}

#[test]
fn control_only_boot_and_audio_reenumeration_retire_old_sessions_without_reconnecting() {
    let fixture = Fixture::start_config(false, |h| {
        h.usb_audio_available = false;
        h.usb_playback = false;
        h.connected = false;
    });
    let before = fixture.ctx.state.lock().unwrap().dongle.clone();
    assert!(before.present && !before.connected && !before.usb_audio_available);
    assert_eq!(before.serial.as_deref(), Some("test-board"));
    assert_eq!(before.available_devices.len(), 1);
    {
        let mut h = fixture.hardware.lock().unwrap();
        h.path += 1;
        h.generation += 1;
        h.connected = true;
        h.usb_audio_available = true;
    }
    until(|| {
        let d = &fixture.ctx.state.lock().unwrap().dongle;
        d.session != before.session && d.connected && d.usb_audio_available
    });
    assert!(dongle::research_device(&fixture.ctx, before.session, before.generation).is_none());
    dongle::apply(&fixture.ctx, &ntpods_ipc::Command::DongleControl {
        session: before.session, generation: before.generation, opcode: 1, argument: 0,
    });
    assert_eq!(fixture.ctx.state.lock().unwrap().dongle.error.as_deref(), Some("stale"));
    assert!(fixture.hardware.lock().unwrap().commits.is_empty());
}

#[test]
fn usb_loud_sound_reduction_checks_metadata_and_confirms_a_single_leased_command() {
    let fixture = Fixture::start_config(false, |h| {
        let mut metadata = vec![4, 0, 4, 0, 0x1d, 0, 2, 0, 0, 4, 0];
        for field in ["", "A3047", "", "", "9A348", "", "", "", "", "", ""] {
            metadata.extend_from_slice(field.as_bytes());
            metadata.push(0);
        }
        h.metadata = Some(metadata);
        h.loud_sound = Some(false);
    });
    let run = |model, on| settings_session(&fixture)
        .loud_sound_reduction(Arc::new(|| true), model, "9A348", on);
    assert!(run("A3063", Some(true)).is_err());
    assert!(fixture.hardware.lock().unwrap().raw_requests.is_empty());
    let before = run("A3047", None).unwrap();
    assert!(before.writable && !before.enabled);
    assert!(run("A3047", Some(true)).unwrap().enabled);
    let h = fixture.hardware.lock().unwrap();
    let opcodes: Vec<_> = h.raw_requests.iter().map(|(_, p)| p[0]).collect();
    assert_eq!(opcodes, [6, 8, 8, 10, 6, 8, 8, 10, 10, 0x52, 10]);
    assert!(h.lease.is_none());
    assert_eq!(h.lease_calls.iter().filter(|(action, _)| *action == 0).count(), 3);
}

#[test]
fn custom_transparency_loads_automatically_and_live_writes_preserve_the_complete_record() {
    let fixture = Fixture::start_config(false, |h| {
        let mut metadata = vec![4, 0, 4, 0, 0x1d, 0, 2, 0, 0, 4, 0];
        for field in ["", "A2084", "", "", "6F21", "", "", "", "", "", ""] {
            metadata.extend_from_slice(field.as_bytes()); metadata.push(0);
        }
        h.metadata = Some(metadata);
        let mut record = vec![0; 104];
        record[4..8].copy_from_slice(&12.5f32.to_le_bytes());
        record[52..56].copy_from_slice(&8.25f32.to_le_bytes());
        record[100..104].copy_from_slice(&0.5f32.to_le_bytes());
        h.transparency = Some(record);
    });
    dongle_health::start(fixture.ctx.clone());
    until(|| fixture.ctx.state.lock().unwrap().dongle.health.transparency.is_some());
    let d = fixture.ctx.state.lock().unwrap().dongle.clone();
    let expected = d.health.transparency.unwrap();
    assert_eq!(expected.left_eq[0], 12.5);
    assert!(!expected.enabled);
    let original = fixture.hardware.lock().unwrap().transparency.clone().unwrap();
    assert!(fixture.hardware.lock().unwrap().raw_requests.iter().all(|(_, p)| p[0] != 0x12));
    let mut requested = expected;
    requested.enabled = true;
    requested.left_amplification = 1.25;
    requested.right_amplification = 1.25;
    dongle_health::apply(&fixture.ctx, &ntpods_ipc::Command::DongleHealth {
        session: d.session, generation: d.generation,
        command: Box::new(ntpods_ipc::Command::SetTransparency { settings: requested, expected: Some(expected) }),
    });
    until(|| fixture.ctx.state.lock().unwrap().dongle.health.transparency == Some(requested));
    let h = fixture.hardware.lock().unwrap();
    assert_eq!(h.raw_requests.iter().filter(|(_, p)| p[0] == 0x12).count(), 1);
    let record = h.transparency.as_ref().unwrap();
    assert_eq!(&record[4..36], &original[4..36]);
    assert_eq!(&record[52..84], &original[52..84]);
    assert_eq!(&record[100..104], &original[100..104]);
    assert!(h.lease.is_none());
}

#[test]
fn heart_rate_is_passive_until_started_and_never_renews_a_replacement_session() {
    use dongle_health::{heart_rate_live, renew_heart_rate, start_heart_rate, stop_heart_rate};
    use ntpods_ipc::HeartRateTarget;
    let f = Fixture::start_config(true, |h| {
        configure_hearing(h);
        h.heart_rate = Some(0);
    });
    let state = || f.ctx.state.lock().unwrap().dongle.clone();
    until(|| state().health.heart_rate_supported);
    let d = state();
    let view = HeartRateTarget { session: d.session, generation: d.generation, pair_token: d.pair_token, request_id: 1 };
    for wrong in [
        HeartRateTarget { session: 0, ..view },
        HeartRateTarget { generation: d.generation + 1, ..view },
        HeartRateTarget { pair_token: d.pair_token + 1, ..view },
    ] {
        assert!(start_heart_rate(&f.ctx, &wrong).is_none());
    }
    let actions = || f.hardware.lock().unwrap().commits.iter()
        .filter(|(op, p)| *op == 7 && p[0] == 37).map(|(_, p)| p[1]).collect::<Vec<_>>();
    assert_eq!(actions(), [0]);
    let owner = start_heart_rate(&f.ctx, &view).unwrap();
    assert!(heart_rate_live(&f.ctx.dongle_health, &view, owner));
    let other = HeartRateTarget { request_id: 2, ..view };
    assert!(start_heart_rate(&f.ctx, &other).is_none());
    assert!(renew_heart_rate(&f.ctx, &other, owner).is_none());
    assert!(!stop_heart_rate(&f.ctx, &view, 0));
    assert!(matches!(renew_heart_rate(&f.ctx, &view, owner), Some((Some(72), 5..=2499))));
    assert!(stop_heart_rate(&f.ctx, &view, owner));
    assert!(!heart_rate_live(&f.ctx.dongle_health, &view, owner));
    assert!(renew_heart_rate(&f.ctx, &view, owner).is_none());
    assert_eq!(actions(), [0, 1, 2, 3]);
    let owner = start_heart_rate(&f.ctx, &other).unwrap();
    {
        let mut h = f.hardware.lock().unwrap();
        h.ownership_session += 1;
        h.heart_rate = Some(123);
    }
    assert!(renew_heart_rate(&f.ctx, &other, owner).is_none());
    assert!(renew_heart_rate(&f.ctx, &other, owner).is_none());
    assert_eq!(f.hardware.lock().unwrap().heart_rate, Some(123));
    assert_eq!(actions().iter().filter(|&&a| a == 1).count(), 2);
    until_within(Duration::from_secs(4), || actions().iter().filter(|&&a| a == 0).count() >= 2);
    // Another view is busy. Keep the capability and never take over its reading.
    assert!(start_heart_rate(&f.ctx, &other).is_none());
    let mut next = state();
    dongle_health::observe_route(&f.ctx, &d, &mut next);
    assert!(next.health.heart_rate_supported);
    assert_eq!(f.hardware.lock().unwrap().heart_rate, Some(123));
}

fn configure_hearing(h: &mut Hardware) {
        h.primary_revision = 1;
        let mut metadata = vec![4, 0, 4, 0, 0x1d, 0, 2, 0, 0, 4, 0];
        for field in ["", "A3063", "", "", "9A348", "", "", "", "", "", ""] {
            metadata.extend_from_slice(field.as_bytes()); metadata.push(0);
        }
        h.metadata = Some(metadata);
        let mut record = vec![0; 104];
        record[100..104].copy_from_slice(&0.5f32.to_le_bytes());
        h.transparency = Some(record);
        let fixture: serde_json::Value = serde_json::from_str(include_str!("fixtures/legacy-audiogram-synthetic-v1.json")).unwrap();
        let hex = fixture["cases"][0]["ahps_hex"].as_str().unwrap();
        h.clinical = Some(hex.as_bytes().chunks_exact(2).map(|pair|
            u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()).collect());
        h.cached.insert(2, vec![4, 0, 4, 0, 9, 0, 0x2c, 1, 2, 0, 0]);
        h.cached.insert(3, vec![4, 0, 4, 0, 9, 0, 0x33, 2, 0, 0, 0]);
        let mut pme = vec![0; 140];
        pme[..12].copy_from_slice(&[4, 0, 4, 0, 0x53, 0, 0x84, 0, 2, 2, 2, 2]);
        pme[12..].copy_from_slice(accommodations::Preset::ALL[0].curves());
        h.cached.insert(4, pme);
}

impl Fixture {
    fn hearing_settings(&self) -> ntpods_ipc::DongleHealthState {
        self.ctx.state.lock().unwrap().dongle.health.clone()
    }

    fn hearing_command(&self, command: ntpods_ipc::Command) {
        let d = self.ctx.state.lock().unwrap().dongle.clone();
        assert!(dongle_health::apply(&self.ctx, &ntpods_ipc::Command::DongleHealth {
            session: d.session, generation: d.generation, command: Box::new(command),
        }));
        until(|| {
            let health = self.hearing_settings();
            !dongle_health::busy(&self.ctx) && !health.hearing_aid_pending
                && !health.transparency_pending
                && health.headphone_accommodations.is_none_or(|view| !view.pending)
        });
    }

    fn change_fitting(&self, change: impl FnOnce(&mut ntpods_ipc::HearingAidSettings)) {
        let health = self.hearing_settings();
        let expected = health.hearing_aid_settings.unwrap();
        let mut settings = expected;
        if let Some(sent) = health.hearing_boost_requested {
            settings.left_conversation_boost = sent;
            settings.right_conversation_boost = sent;
        }
        change(&mut settings);
        self.hearing_command(ntpods_ipc::Command::EditDongleFitting {
            request_id: 1, expected, settings, expected_boost_request: health.hearing_boost_requested,
        });
    }

    fn with_stems() -> Self {
        Self::with_assignments("hearing_aid_left", |_| {})
    }

    fn with_assignments(name: &str, configure: impl FnOnce(&mut Hardware)) -> Self {
        let fixture = Self::start_config(false, |h| {
            configure_hearing(h);
            h.capabilities |= 512;
            h.stems = Some(StemHardware::default());
            configure(h);
        });
        dongle_health::start(fixture.ctx.clone());
        let assignments = dongle_health::StemAssignments::parse(name).unwrap();
        until(|| assignments.can_enable(&fixture.ctx.state.lock().unwrap().dongle));
        fixture
    }

    fn stem_preference(&self, value: &str, rev: u64) {
        self.ctx.companion_preferences.lock().unwrap().stems = Some((0x010203040506,
            ntpods_ipc::CompanionPreference { key: "stem_shortcuts".into(), rev: format!("{rev:016x}"),
                origin: "pc".into(), value: serde_json::json!(value) }));
    }

    fn stem_owner(&self) -> u32 {
        self.hardware.lock().unwrap().stems.as_ref().unwrap().owner
    }

    fn press(&self, seq: u32, bud: u8) {
        self.hardware.lock().unwrap().stems.as_mut().unwrap().press = Some((seq, bud));
    }

    fn hearing_controls(&self) -> Vec<[u8; 5]> {
        self.hardware.lock().unwrap().raw_requests.iter()
            .filter(|(op, packet)| *op == 2 && packet[4] == 9)
            .map(|(_, packet)| packet[6..].try_into().unwrap())
            .collect()
    }

    fn block_hearing_discovery(&self, age_ms: u16) -> Arc<CommitBlock> {
        let block = Arc::new(CommitBlock::default());
        {
            let mut h = self.hardware.lock().unwrap();
            let stems = h.stems.as_mut().unwrap();
            stems.age_ms = age_ms;
            stems.discovery_block = Some(block.clone());
        }
        self.press(1, 1);
        until(|| block.entered.load(Ordering::Acquire));
        block
    }

    fn wait_ack(&self) {
        // Hearing Aid consumes the gesture before checking the fitting.
        until_within(Duration::from_secs(4), || {
            if self.hardware.lock().unwrap().stems.as_ref().unwrap().press.is_some()
                || dongle_health::busy(&self.ctx)
            {
                return false;
            }
            let state = self.ctx.state.lock().unwrap();
            !state.dongle.health.hearing_aid_pending && !state.dongle.health.device_settings_pending
        });
    }
}

#[test]
fn stem_shortcuts_claim_hearing_before_slow_discovery_and_preserve_the_next_press() {
    let f = Fixture::with_stems();
    f.stem_preference("hearing_aid_left", 1);
    until(|| f.stem_owner() != 0);
    let owner = f.stem_owner();
    let block = f.block_hearing_discovery(1200);
    // The press had 300 ms left. A queued right triple must survive all
    // subsequent owner checks while the original fitting is being read.
    std::thread::sleep(Duration::from_millis(410));
    f.press(2, 2);
    block.release.store(true, Ordering::Release);
    f.wait_ack();
    let health = f.ctx.state.lock().unwrap().dongle.health.clone();
    assert_eq!(health.hearing_aid_enabled, Some(true), "{:?}", health.hearing_aid_error);
    assert!(health.hearing_aid_error.is_none());
    let h = f.hardware.lock().unwrap();
    let stems = h.stems.as_ref().unwrap();
    assert_eq!(stems.owner, owner);
    assert_eq!(stems.acknowledged, 2);
    assert_eq!(stems.ca_writes, [1]);
    let mut renew = None;
    let mut writes = Vec::new();
    for (op, packet) in &h.commits {
        if *op == 7 && packet.starts_with(&[35, 1]) {
            renew = Some((u32::from_le_bytes(packet[6..10].try_into().unwrap()),
                          u32::from_le_bytes(packet[10..14].try_into().unwrap())));
        } else if *op == 2 {
            assert_eq!(renew.take(), Some((owner, 1)), "Each hearing write needs a fresh owner check");
            writes.push((packet[4], packet[6]));
        }
    }
    assert_eq!(writes, [(9, 0x33), (9, 0x2c), (9, 0x0d)]);
}

#[test]
fn stem_shortcuts_lost_owner_during_discovery_cannot_reacquire_with_the_old_press() {
    let f = Fixture::with_stems();
    f.stem_preference("hearing_aid_left", 1);
    until(|| f.stem_owner() != 0);
    let owner = f.stem_owner();
    let block = f.block_hearing_discovery(0);
    // The firmware lost its lease, but Windows saw no intervening routing edge.
    f.hardware.lock().unwrap().stems.as_mut().unwrap().owner = 0;
    block.release.store(true, Ordering::Release);
    f.wait_ack();
    let health = f.ctx.state.lock().unwrap().dongle.health.clone();
    assert_eq!(health.hearing_aid_enabled, Some(false));
    assert_eq!(health.media_assist_enabled, Some(false));
    assert!(!f.hardware.lock().unwrap().raw_requests.iter().any(|(op, _)| *op == 2));
    until_within(Duration::from_secs(5), || {
        let next = f.stem_owner();
        next != 0 && next != owner
    });
    f.press(2, 1);
    f.wait_ack();
    assert_eq!(f.ctx.state.lock().unwrap().dongle.health.hearing_aid_enabled, Some(true));
}

#[test]
fn stem_shortcuts_remapping_a_staged_hearing_gate_preserves_the_unwritten_baseline() {
    let block = Arc::new(CommitBlock::default());
    let f = Fixture::with_assignments("hearing_aid_left", |h| {
        h.stems.as_mut().unwrap().gate_stage_block = Some(block.clone());
    });
    f.stem_preference("hearing_aid_left", 1);
    until(|| f.stem_owner() != 0);
    f.press(1, 1);
    until(|| block.entered.load(Ordering::Acquire));
    f.stem_preference("native", 2);
    block.release.store(true, Ordering::Release);
    f.wait_ack();
    until(|| f.stem_owner() == 0);
    let health = f.ctx.state.lock().unwrap().dongle.health.clone();
    assert_eq!(health.hearing_aid_enabled, Some(false));
    assert_eq!(health.media_assist_enabled, Some(false));
    assert!(!f.hardware.lock().unwrap().raw_requests.iter().any(|(op, _)| *op == 2));
    f.stem_preference("hearing_aid_left", 3);
    until(|| f.stem_owner() != 0);
    f.press(2, 1);
    f.wait_ack();
    assert_eq!(f.ctx.state.lock().unwrap().dongle.health.hearing_aid_enabled, Some(true));
}

#[test]
fn stem_shortcuts_lost_gate_commit_receipt_fences_only_the_gate_and_never_replays() {
    let f = Fixture::with_assignments("hearing_aid_left", |h| {
        h.stems.as_mut().unwrap().lose_gate_reply = true;
    });
    f.stem_preference("hearing_aid_left", 1);
    until(|| f.stem_owner() != 0);
    f.press(1, 1);
    f.wait_ack();
    f.press(2, 2); // CA refreshes the same stale gate revision and remains usable.
    f.wait_ack();
    f.press(3, 1); // No second enable without a newly reported gate.
    f.wait_ack();
    let health = f.ctx.state.lock().unwrap().dongle.health.clone();
    assert_eq!(health.hearing_aid_enabled, Some(false));
    assert_eq!(health.hearing_aid_requested, None);
    assert_eq!(health.media_assist_enabled, None);
    let h = f.hardware.lock().unwrap();
    assert_eq!(h.stems.as_ref().unwrap().ca_writes, [1]);
    let controls: Vec<_> = h.raw_requests.iter()
        .filter(|(op, packet)| *op == 2 && packet[4] == 9)
        .map(|(_, packet)| packet[6]).collect();
    assert_eq!(controls, [0x33]);
}

#[test]
fn legacy_setting_selector_rejection_still_loads_regular_controls() {
    let f = Fixture::with_assignments("hearing_aid_left", |h| {
        h.stems.as_mut().unwrap().legacy_snapshot = true;
    });
    until(|| f.ctx.state.lock().unwrap().dongle.health.device_controls.get(&0x28) == Some(&2));
    let h = f.hardware.lock().unwrap();
    assert!(h.commits.iter().any(|(op, p)| *op == 7 && *p == [2, 1]));
    assert!(h.commits.iter().any(|(op, p)| *op == 7 && *p == [2]));
}

#[test]
fn gain_swipe_uses_the_current_hearing_switch_without_writing_the_fitting_or_media_volume() {
    use ntpods_ipc::Command;
    let f = Fixture::with_assignments("hearing_aid_left", |h| {
        let stems = h.stems.as_mut().unwrap();
        stems.gain_swipe = Some((1, 2));
        stems.invalidate_modes_on_send = true;
    });
    let health = || f.ctx.state.lock().unwrap().dongle.health.clone();
    let d = f.ctx.state.lock().unwrap().dongle.clone();
    let change = |value| {
        let command = Command::DongleHealth {
            session: d.session, generation: d.generation,
            command: Box::new(Command::SetDeviceControl {
                id: 0x2f, value, device_id: Some(format!("dongle:{}:{}", d.session, d.generation)),
            }),
        };
        assert!(dongle_health::apply(&f.ctx, &command));
        until(|| !dongle_health::busy(&f.ctx) && !health().device_settings_pending);
    };
    let writes = || f.hardware.lock().unwrap().commits.iter()
        .filter(|(op, p)| *op == 7 && p.first() == Some(&1))
        .map(|(_, p)| p.clone()).collect::<Vec<_>>();
    until(|| health().device_controls.get(&0x2f) == Some(&2));
    change(1);
    assert!(writes().is_empty());
    assert!(!health().device_controls_requested.contains_key(&0x2f));
    f.stem_preference("hearing_aid_left", 1);
    until(|| f.stem_owner() != 0);
    f.press(1, 1);
    f.wait_ack();
    assert_eq!(health().hearing_aid_requested, Some(true));
    let previous = f.hearing_controls();
    for value in [1, 2, 1] {
        change(value);
        let state = health();
        assert_eq!(state.device_controls_requested.get(&0x2f), Some(&value), "{:?}", state.device_settings_error);
        assert_eq!(state.device_controls.get(&0x2f), Some(&2));
        assert!(!state.device_controls_pending.contains_key(&0x2f));
        assert!(state.hearing_aid_editable);
    }
    f.hardware.lock().unwrap().stems.as_mut().unwrap().gain_swipe = Some((2, 2));
    until_within(Duration::from_secs(4), || !health().device_controls_requested.contains_key(&0x2f));
    assert_eq!(health().device_controls.get(&0x2f), Some(&2));
    assert_eq!(writes(), [vec![1, 0x2f, 1, 0, 0, 0], vec![1, 0x2f, 2, 0, 0, 0], vec![1, 0x2f, 1, 0, 0, 0]]);
    assert_eq!(f.hearing_controls(), previous);
    let h = f.hardware.lock().unwrap();
    assert!(h.raw_requests.iter().all(|(op, p)| *op != 1 || !matches!(p[0], 0x12 | 0x52)));
}

#[test]
fn stem_shortcuts_use_the_confirmed_hearing_transaction_and_silent_ca_request_once() {
    let f = Fixture::with_stems();
    assert_eq!(f.stem_owner(), 0, "A probe must not replace Previous Track");
    let original = f.hardware.lock().unwrap().clinical.clone();
    f.stem_preference("hearing_aid_left", 1);
    until(|| f.stem_owner() != 0);
    let owner = f.stem_owner();
    let health = || f.ctx.state.lock().unwrap().dongle.health.clone();
    f.press(1, 1);
    f.wait_ack();
    let h = health();
    assert_eq!(h.hearing_aid_enabled, Some(true), "{:?}", h.hearing_aid_error);
    assert_eq!(h.hearing_aid_requested, None);
    assert!(!h.hearing_aid_pending);
    assert!(h.hearing_aid_error.is_none());
    assert_eq!(owner, f.stem_owner());
    f.hardware.lock().unwrap().stems.as_mut().unwrap().ignore_ack = true;
    f.press(2, 2);
    until(|| health().device_controls_requested.get(&0x28) == Some(&1));
    until(|| f.hardware.lock().unwrap().commits.iter().any(|(op, p)|
        *op == 7 && p[0] == 35 && p[10] == 2));
    f.hardware.lock().unwrap().stems.as_mut().unwrap().ignore_ack = false;
    f.wait_ack();
    assert_eq!(health().device_controls.get(&0x28), Some(&2));
    f.press(3, 2);
    f.wait_ack();
    assert_eq!(health().device_controls_requested.get(&0x28), Some(&2));
    f.stem_preference("hearing_aid_right", 2);
    until(|| f.stem_owner() != 0 && f.stem_owner() != owner);
    f.press(1, 2);
    f.wait_ack();
    assert_eq!(health().hearing_aid_enabled, Some(false));
    f.stem_preference("native", 3);
    until(|| f.stem_owner() == 0);
    let h = f.hardware.lock().unwrap();
    assert_eq!(h.stems.as_ref().unwrap().ca_writes, [1, 2]);
    assert_eq!(h.clinical, original);
    assert!(h.raw_requests.iter().all(|(op, p)| *op != 1 || !matches!(p[0], 0x12 | 0x52)));
    assert_eq!(h.raw_requests.iter().filter(|(op, p)| *op == 2 && p[4] == 9 && p[6] == 0x2c).count(), 2);
    assert!(h.lease.is_none());
}

#[test]
fn stem_shortcuts_keep_ca_and_ownership_checks_after_a_silent_hearing_off() {
    let f = Fixture::with_assignments("hearing_aid_left", |h| {
        h.cached.get_mut(&2).unwrap()[8] = 1;
        h.cached.get_mut(&3).unwrap()[7] = 1;
        h.stems.as_mut().unwrap().silent_hearing = true;
    });
    let health = || f.ctx.state.lock().unwrap().dongle.health.clone();
    f.stem_preference("hearing_aid_left", 1);
    until(|| f.stem_owner() != 0);
    let owner = f.stem_owner();
    f.press(1, 2);
    f.wait_ack();
    assert_eq!(health().device_controls_requested.get(&0x28), Some(&1));
    f.press(2, 1);
    f.wait_ack();
    assert_eq!(f.stem_owner(), owner);
    assert_eq!(health().hearing_aid_enrolled, Some(true));
    assert_eq!(health().hearing_aid_enabled, None);
    assert_eq!(health().hearing_aid_requested, Some(false));
    assert!(!health().hearing_aid_pending);
    assert!(health().hearing_aid_error.is_none());
    // Repeating the same event cannot reverse a successfully sent Off.
    f.press(2, 1);
    f.wait_ack();
    f.hardware.lock().unwrap().ownership_flags = 0x61;
    until(|| health().audio_owned == Some(false) && f.stem_owner() == 0);
    f.hardware.lock().unwrap().ownership_flags = 0x63;
    until_within(Duration::from_secs(4), || health().audio_owned == Some(true) && f.stem_owner() != 0);
    f.press(4, 2);
    f.wait_ack();
    assert_eq!(health().hearing_aid_enabled, None);
    assert!(health().hearing_aid_error.is_none());
    {
        let mut h = f.hardware.lock().unwrap();
        let stems = h.stems.as_ref().unwrap();
        assert!(stems.previous.is_empty());
        assert_eq!(stems.ca_writes, [1, 2]);
        assert_eq!(h.raw_requests.iter().filter(|(op, p)| *op == 2 && p[4] == 9 && p[6] == 0x2c).count(), 1);
        assert!(!h.raw_requests.iter().any(|(op, p)| *op == 2 && p[4] == 0x0f));
        h.cached.get_mut(&2).unwrap()[8] = 2;
        h.stems.as_mut().unwrap().silent_hearing = false;
        h.revision += 1;
    }
    until_within(Duration::from_secs(4), || health().hearing_aid_enabled == Some(false));
    assert_eq!(health().hearing_aid_requested, None);
    f.press(5, 1);
    f.wait_ack();
    assert_eq!(health().hearing_aid_enabled, Some(true));
}

#[test]
fn stem_shortcuts_wait_for_each_invalidated_mode_slot_without_blocking_ca() {
    let f = Fixture::with_assignments("hearing_aid_left", |h| {
        h.cached.get_mut(&2).unwrap()[8] = 1;
        h.cached.get_mut(&3).unwrap()[7] = 1;
        h.stems.as_mut().unwrap().invalidate_modes_on_send = true;
    });
    let health = || f.ctx.state.lock().unwrap().dongle.health.clone();
    f.stem_preference("hearing_aid_left", 1);
    until(|| f.stem_owner() != 0);
    let owner = f.stem_owner();
    f.press(1, 1);
    f.wait_ack();
    assert_eq!(f.stem_owner(), owner);
    assert_eq!(health().hearing_aid_enabled, None);
    assert_eq!(health().media_assist_enabled, None);
    assert_eq!(health().hearing_aid_requested, Some(false));
    f.press(2, 2);
    f.wait_ack();
    {
        let mut h = f.hardware.lock().unwrap();
        assert!(h.cached.get(&2).is_none() && h.cached.get(&3).is_none());
        assert_eq!(h.stems.as_ref().unwrap().ca_writes, [1]);
        h.cached.insert(2, vec![4, 0, 4, 0, 9, 0, 0x2c, 1, 2, 0, 0]);
        h.revision += 1;
    }
    until_within(Duration::from_secs(4), || health().hearing_aid_enabled == Some(false));
    assert_eq!(health().media_assist_enabled, None);
    // The matching 2C alone cannot confirm the outstanding shared gate.
    assert_eq!(health().hearing_aid_requested, Some(false));
    f.press(3, 2);
    f.wait_ack();
    {
        let mut h = f.hardware.lock().unwrap();
        assert_eq!(h.stems.as_ref().unwrap().ca_writes, [1, 2]);
        assert_eq!(h.raw_requests.iter().filter(|(op, p)| *op == 2 && p[4] == 9).count(), 2);
        assert!(h.basic_writes.is_empty());
        h.cached.insert(3, vec![4, 0, 4, 0, 9, 0, 0x33, 2, 0, 0, 0]);
        h.stems.as_mut().unwrap().invalidate_modes_on_send = false;
        h.revision += 1;
    }
    until_within(Duration::from_secs(4), || health().media_assist_enabled == Some(false));
    assert_eq!(health().hearing_aid_requested, None);
    assert_eq!(f.stem_owner(), owner);
    f.press(4, 1);
    f.wait_ack();
    assert_eq!(health().hearing_aid_enabled, Some(true));
}

#[test]
fn stem_shortcuts_repeat_silent_hearing_requests_until_device_reports_supersede_them() {
    let f = Fixture::with_assignments("hearing_aid_left", |h| {
        h.stems.as_mut().unwrap().invalidate_modes_on_send = true;
    });
    let health = || f.ctx.state.lock().unwrap().dongle.health.clone();
    f.stem_preference("hearing_aid_left", 1);
    until(|| f.stem_owner() != 0);
    let owner = f.stem_owner();
    let mut expected = Vec::new();
    for sequence in 1..=7 {
        let on = sequence % 2 == 1;
        f.press(sequence, 1);
        f.wait_ack();
        let value = if on { 1 } else { 2 };
        expected.extend([[0x33, value, 0, 0, 0], [0x2c, 1, value, 0, 0]]);
        if on {
            expected.push([0x0d, 3, 0, 0, 0]);
        }
        let state = health();
        assert_eq!(state.hearing_aid_requested, Some(on), "{:?}", state.hearing_aid_error);
        assert_eq!(state.hearing_aid_enabled, None);
        assert!(state.hearing_aid_editable);
        assert_eq!(state.media_assist_enabled, None);
        assert!(!state.hearing_aid_pending && state.hearing_aid_error.is_none());
        assert_eq!(f.stem_owner(), owner);
        assert_eq!(f.hearing_controls(), expected);
        let h = f.hardware.lock().unwrap();
        assert!(!h.cached.contains_key(&2) && !h.cached.contains_key(&3));
        assert_eq!(h.stems.as_ref().unwrap().acknowledged, sequence);
    }

    // Both reports contradict the last On. The next physical press must
    // enable again, never replay a request as a side effect of readback.
    {
        let mut h = f.hardware.lock().unwrap();
        h.cached.insert(2, vec![4, 0, 4, 0, 9, 0, 0x2c, 1, 2, 0, 0]);
        h.cached.insert(3, vec![4, 0, 4, 0, 9, 0, 0x33, 2, 0, 0, 0]);
        h.stems.as_mut().unwrap().invalidate_modes_on_send = false;
        h.revision += 1;
    }
    until_within(Duration::from_secs(4), || health().hearing_aid_enabled == Some(false));
    assert_eq!(health().hearing_aid_requested, None);
    assert_eq!(health().media_assist_enabled, Some(false));
    assert_eq!(f.hearing_controls(), expected);
    f.press(8, 1);
    f.wait_ack();
    expected.extend([[0x33, 1, 0, 0, 0], [0x2c, 1, 1, 0, 0], [0x0d, 3, 0, 0, 0]]);
    assert_eq!(f.hearing_controls(), expected);
    assert_eq!(health().hearing_aid_enabled, Some(true));
    assert_eq!(health().hearing_aid_requested, None);
}

#[test]
fn stem_shortcuts_new_control_session_needs_fresh_hearing_reports_for_the_same_pair() {
    let f = Fixture::with_assignments("hearing_aid_left", |h| {
        h.stems.as_mut().unwrap().invalidate_modes_on_send = true;
    });
    let health = || f.ctx.state.lock().unwrap().dongle.health.clone();
    f.stem_preference("hearing_aid_left", 1);
    until(|| f.stem_owner() != 0);
    f.press(1, 1);
    f.wait_ack();
    assert_eq!(health().hearing_aid_requested, Some(true));
    let writes = f.hearing_controls();
    let generation = {
        let mut h = f.hardware.lock().unwrap();
        h.generation += 1;
        h.ownership_session += 1;
        h.stems = Some(StemHardware::default());
        let generation = h.generation;
        h.reply[8..12].copy_from_slice(&generation.to_le_bytes());
        generation
    };
    // The right shortcut can arm the lease even while the left one is unavailable.
    until_within(Duration::from_secs(5), || {
        f.stem_owner() != 0 && f.ctx.state.lock().unwrap().dongle.generation == generation
    });
    assert_eq!(health().hearing_aid_requested, None);
    assert_eq!(health().hearing_aid_enabled, None);
    f.press(1, 1);
    f.wait_ack();
    assert_eq!(f.hearing_controls(), writes);
    {
        let mut h = f.hardware.lock().unwrap();
        h.cached.insert(2, vec![4, 0, 4, 0, 9, 0, 0x2c, 1, 1, 0, 0]);
        h.cached.insert(3, vec![4, 0, 4, 0, 9, 0, 0x33, 1, 0, 0, 0]);
        h.revision += 1;
    }
    until_within(Duration::from_secs(4), || health().hearing_aid_enabled == Some(true));
    f.press(2, 1);
    f.wait_ack();
    assert_eq!(health().hearing_aid_enabled, Some(false));
    assert_eq!(health().hearing_aid_requested, None);
    assert_eq!(&f.hearing_controls()[writes.len()..], &[[0x33, 2, 0, 0, 0], [0x2c, 1, 2, 0, 0]]);
}

#[test]
fn stem_shortcuts_lost_hearing_receipt_never_invents_a_reverse_basis() {
    let f = Fixture::with_assignments("hearing_aid_left", |h| {
        let stems = h.stems.as_mut().unwrap();
        stems.invalidate_modes_on_send = true;
        stems.lose_hearing_reply = true;
    });
    f.stem_preference("hearing_aid_left", 1);
    until(|| f.stem_owner() != 0);
    for sequence in 1..=2 {
        f.press(sequence, 1);
        f.wait_ack();
        let health = f.ctx.state.lock().unwrap().dongle.health.clone();
        assert_eq!(health.hearing_aid_requested, None);
        assert_eq!(health.hearing_aid_enabled, None);
        assert!(!health.hearing_aid_editable);
    }
    assert_eq!(f.hearing_controls(), [[0x33, 1, 0, 0, 0], [0x2c, 1, 1, 0, 0]]);
}

#[test]
fn stem_shortcuts_failed_transparency_after_both_mode_receipts_keeps_off_available() {
    let f = Fixture::with_assignments("hearing_aid_left", |h| {
        let stems = h.stems.as_mut().unwrap();
        stems.invalidate_modes_on_send = true;
        stems.fail_transparency = true;
    });
    f.stem_preference("hearing_aid_left", 1);
    until(|| f.stem_owner() != 0);
    f.press(1, 1);
    f.wait_ack();
    let health = f.ctx.state.lock().unwrap().dongle.health.clone();
    assert_eq!(health.hearing_aid_requested, Some(true));
    assert_eq!(health.hearing_aid_enabled, None);
    assert!(!health.hearing_aid_editable);
    assert!(health.hearing_aid_error.is_some());
    // The hearing switch was sent. Never repeat the failed Transparency
    // request, or turn the next physical press into a second enable.
    f.press(2, 1);
    f.wait_ack();
    assert_eq!(f.hearing_controls(), [
        [0x33, 1, 0, 0, 0], [0x2c, 1, 1, 0, 0], [0x0d, 3, 0, 0, 0],
        [0x33, 2, 0, 0, 0], [0x2c, 1, 2, 0, 0],
    ]);
    let health = f.ctx.state.lock().unwrap().dongle.health.clone();
    assert_eq!(health.hearing_aid_requested, Some(false));
    assert!(!health.hearing_aid_editable);
    assert!(health.hearing_aid_error.is_none());
}

#[test]
fn stem_shortcuts_do_not_resubscribe_after_handoff_during_a_hearing_write() {
    let f = Fixture::with_assignments("hearing_aid_left", |h| {
        h.cached.get_mut(&2).unwrap()[8] = 1;
        h.cached.get_mut(&3).unwrap()[7] = 1;
        let stems = h.stems.as_mut().unwrap();
        stems.handoff_after_hearing = true;
        stems.silent_hearing = true;
    });
    f.stem_preference("hearing_aid_left", 1);
    until(|| f.stem_owner() != 0);
    f.press(1, 1);
    until(|| f.ctx.state.lock().unwrap().dongle.health.audio_owned == Some(false));
    assert_eq!(f.stem_owner(), 0);
    let h = f.hardware.lock().unwrap();
    assert_eq!(h.raw_requests.iter().filter(|(op, p)| *op == 2 && p[4] == 9 && p[6] == 0x2c).count(), 1);
    assert!(!h.raw_requests.iter().any(|(op, p)| *op == 2 && p[4] == 0x0f));
    assert!(h.stems.as_ref().unwrap().previous.is_empty());
}

#[test]
fn stem_shortcuts_with_no_enrollment_can_use_ca_and_previous_without_retrying_a_lost_receipt() {
    let f = Fixture::with_assignments("previous_conversation", |h| {
        h.cached.get_mut(&2).unwrap()[7] = 2;
        h.stems.as_mut().unwrap().lose_previous_reply = true;
    });
    f.stem_preference("previous_conversation", 1);
    until(|| f.stem_owner() != 0);
    f.press(1, 1);
    f.wait_ack();
    until(|| f.hardware.lock().unwrap().commits.iter().any(|(op, p)|
        *op == 7 && p.starts_with(&[35, 1]) && p[10] == 1));
    f.press(2, 2);
    f.wait_ack();
    let h = f.hardware.lock().unwrap();
    let stems = h.stems.as_ref().unwrap();
    assert_eq!(stems.previous, [1]);
    assert_eq!(stems.ca_writes, [1]);
    assert_eq!(h.commits.iter().filter(|(op, p)| *op == 7 && p.starts_with(&[35, 3])).count(), 1);
    assert!(h.raw_requests.iter().all(|(op, _)| *op != 2));
}

#[test]
fn stem_shortcuts_with_no_ca_report_use_hearing_and_previous_then_return_to_native() {
    let f = Fixture::with_assignments("hearing_previous", |h| {
        h.stems.as_mut().unwrap().no_ca_report = true;
    });
    f.stem_preference("hearing_previous", 1);
    until(|| f.stem_owner() != 0);
    f.press(1, 1);
    f.wait_ack();
    assert_eq!(f.ctx.state.lock().unwrap().dongle.health.hearing_aid_enabled, Some(true));
    f.press(2, 2);
    f.wait_ack();
    f.stem_preference("native", 2);
    until(|| f.stem_owner() == 0);
    let h = f.hardware.lock().unwrap();
    let stems = h.stems.as_ref().unwrap();
    assert_eq!(stems.previous, [2]);
    assert!(stems.ca_writes.is_empty());
}

#[test]
fn stem_shortcuts_wait_for_call_end_even_when_pc_audio_stays_owned() {
    let f = Fixture::with_assignments("conversation_conversation", |h| {
        h.stems.as_mut().unwrap().local_call = true;
    });
    f.stem_preference("conversation_conversation", 1);
    until_within(Duration::from_secs(4), || f.hardware.lock().unwrap().commits.iter()
        .filter(|(op, p)| *op == 7 && p.starts_with(&[35, 0])).count() >= 2);
    let before = {
        let mut h = f.hardware.lock().unwrap();
        assert!(!h.commits.iter().any(|(op, p)| *op == 7 && p.first() == Some(&35) && p[1] != 0));
        h.stems.as_mut().unwrap().local_call = false;
        h.commits.len()
    };
    until_within(Duration::from_secs(4), || f.stem_owner() != 0);
    let h = f.hardware.lock().unwrap();
    let route: Vec<_> = h.commits[before..].iter()
        .filter(|(op, p)| *op == 7 && matches!(p[0], 20 | 35))
        .map(|(_, p)| (p[0], p.get(1).copied())).take(3).collect();
    assert_eq!(route, [(35, Some(0)), (20, None), (35, Some(1))]);
}

#[test]
fn stem_shortcuts_require_fresh_ownership_after_a_handoff_and_return_without_stream_edges() {
    let f = Fixture::with_stems();
    f.stem_preference("hearing_aid_left", 1);
    until(|| f.stem_owner() != 0);
    {
        let mut h = f.hardware.lock().unwrap();
        h.ownership_flags = 0x61;
        h.stems.as_mut().unwrap().press = Some((1, 2));
    }
    until(|| f.ctx.state.lock().unwrap().dongle.health.audio_owned == Some(false));
    let d = f.ctx.state.lock().unwrap().dongle.clone();
    let command = ntpods_ipc::Command::DongleHealth {
        session: d.session, generation: d.generation,
        command: Box::new(ntpods_ipc::Command::RefreshDeviceSettings),
    };
    dongle_health::apply(&f.ctx, &command);
    until(|| !dongle_health::busy(&f.ctx));
    // A later probe can identify firmware support without acquiring the triple-press mask.
    until(|| f.hardware.lock().unwrap().commits.iter().filter(|(op, p)|
        *op == 7 && p.starts_with(&[35, 0])).count() >= 2);
    assert_eq!(f.stem_owner(), 0);
    assert!(f.hardware.lock().unwrap().stems.as_ref().unwrap().ca_writes.is_empty());
    let queries = || f.hardware.lock().unwrap().features.iter().filter(|id| **id == 20).count();
    let before = queries();
    f.hardware.lock().unwrap().ownership_flags = 0x63;
    until_within(Duration::from_secs(4), || f.stem_owner() != 0);
    assert_eq!(queries(), before + 1);
    assert_eq!(f.ctx.state.lock().unwrap().dongle.health.audio_owned, Some(true));
    f.press(2, 2);
    f.wait_ack();
    assert_eq!(f.hardware.lock().unwrap().stems.as_ref().unwrap().ca_writes, [1]);
}

#[test]
fn stem_shortcuts_reject_a_staged_write_after_remapping_and_restore_native_on_shutdown() {
    let f = Fixture::with_stems();
    f.stem_preference("hearing_aid_left", 1);
    until(|| f.stem_owner() != 0);
    let block = Arc::new(CommitBlock::default());
    {
        let mut h = f.hardware.lock().unwrap();
        h.block_feature = Some(1);
        h.stage_block = Some(block.clone());
    }
    f.press(1, 2);
    until(|| block.entered.load(Ordering::Acquire));
    f.stem_preference("native", 2);
    block.release.store(true, Ordering::Release);
    until(|| f.stem_owner() == 0);
    assert!(f.hardware.lock().unwrap().stems.as_ref().unwrap().ca_writes.is_empty());
    f.stem_preference("hearing_aid_left", 3);
    until(|| f.stem_owner() != 0);
    f.ctx.shutting_down.store(true, Ordering::Release);
    until(|| f.ctx.dongle.stopped.load(Ordering::Acquire));
    assert_eq!(f.stem_owner(), 0);
}

#[test]
fn dongle_quiet_boost_reverses_without_enabling_hearing_or_overwriting_stem_gain() {
    let f = Fixture::start_config(true, |h| {
        configure_hearing(h);
        h.fitting_write = Some(|body| {
            body[44..48].fill(0);
            body[92..96].fill(0);
        });
    });
    until(|| f.hearing_settings().hearing_aid_editable);
    f.hardware.lock().unwrap().clinical.as_mut().unwrap()[36..40].copy_from_slice(&0.25f32.to_le_bytes());
    f.change_fitting(|settings| {
        settings.left_conversation_boost = true;
        settings.right_conversation_boost = true;
    });
    let health = f.hearing_settings();
    assert_eq!(health.hearing_boost_requested, Some(true), "{:?}", health.hearing_aid_error);
    let actual = health.hearing_aid_settings.unwrap();
    assert_eq!(actual.left_amplification, 0.25);
    assert!(!actual.left_conversation_boost && !actual.right_conversation_boost);
    f.change_fitting(|settings| settings.right_tone = 0.25);
    let health = f.hearing_settings();
    assert_eq!(health.hearing_boost_requested, Some(true));
    assert_eq!(health.hearing_aid_settings.unwrap().right_tone, 0.25);
    f.change_fitting(|settings| {
        settings.left_conversation_boost = false;
        settings.right_conversation_boost = false;
    });
    let health = f.hearing_settings();
    assert_eq!(health.hearing_boost_requested, None);
    assert_eq!(health.hearing_aid_enabled, Some(false));
    assert!(health.hearing_aid_error.is_none() && health.hearing_aid_editable);
    let h = f.hardware.lock().unwrap();
    assert!(!h.raw_requests.iter().any(|(op, _)| *op == 2));
    let writes: Vec<_> = h.raw_requests.iter().filter(|(_, p)| p[0] == 0x12).collect();
    assert_eq!(writes.len(), 3);
    for ((_, p), desired) in writes.into_iter().zip([1f32, 1., 0.]) {
        assert_eq!(&p[39..43], &0.25f32.to_le_bytes());
        assert_eq!(&p[47..51], &desired.to_le_bytes());
        assert_eq!(&p[95..99], &desired.to_le_bytes());
    }
}

#[test]
fn dongle_verified_fitting_stays_editable_after_silent_on_and_off_without_more_mode_writes() {
    let f = Fixture::with_assignments("hearing_aid_left", |h| {
        h.stems.as_mut().unwrap().invalidate_modes_on_send = true;
        h.fitting_write = Some(|_| {});
    });
    until(|| f.hearing_settings().hearing_aid_editable);
    for (on, tone) in [(true, 0.25), (false, 0.5)] {
        f.hearing_command(ntpods_ipc::Command::SetHearingAidMode { request_id: 1, on });
        let before = f.hearing_controls();
        let health = f.hearing_settings();
        assert_eq!(health.hearing_aid_requested, Some(on), "{:?}", health.hearing_aid_error);
        assert_eq!(health.hearing_aid_enabled, None);
        assert!(health.hearing_aid_editable);
        f.change_fitting(|settings| settings.left_tone = tone);
        let health = f.hearing_settings();
        assert_eq!(health.hearing_aid_settings.unwrap().left_tone, tone, "{:?}", health.hearing_aid_error);
        assert_eq!(health.hearing_aid_requested, Some(on));
        assert_eq!(health.hearing_aid_enabled, None);
        assert_eq!(f.hearing_controls(), before);
    }
}

#[test]
fn dongle_unreported_hearing_mode_does_not_authorize_a_fitting_write() {
    let f = Fixture::start_config(true, |h| {
        configure_hearing(h);
        h.cached.remove(&2);
    });
    until(|| f.hearing_settings().hearing_aid_settings.is_some());
    assert!(!f.hearing_settings().hearing_aid_editable);
    f.change_fitting(|settings| settings.left_tone = 0.25);
    assert!(f.hearing_settings().hearing_aid_error.is_some());
    let h = f.hardware.lock().unwrap();
    assert!(h.raw_requests.iter().all(|(op, p)| *op == 1 && !matches!(p[0], 0x12 | 0x52)));
}

#[test]
fn dongle_microphone_start_during_hid_staging_cancels_both_fitting_and_control_commits() {
    use ntpods_ipc::Command;
    for fitting in [true, false] {
        let f = Fixture::with_stems();
        until(|| f.hearing_settings().hearing_aid_editable);
        let d = f.ctx.state.lock().unwrap().dongle.clone();
        let block = Arc::new(CommitBlock::default());
        let command = if fitting {
            f.hardware.lock().unwrap().att_write_block = Some(block.clone());
            let expected = d.health.hearing_aid_settings.unwrap();
            Command::EditDongleFitting {
                request_id: 1, expected, expected_boost_request: None,
                settings: ntpods_ipc::HearingAidSettings { left_tone: 0.25, ..expected },
            }
        } else {
            let mut h = f.hardware.lock().unwrap();
            h.stage_block = Some(block.clone());
            h.block_feature = Some(1);
            Command::SetDeviceControl {
                id: 0x28, value: 1, device_id: Some(format!("dongle:{}:{}", d.session, d.generation)),
            }
        };
        assert!(dongle_health::apply(&f.ctx, &Command::DongleHealth {
            session: d.session, generation: d.generation, command: Box::new(command),
        }));
        until(|| block.entered.load(Ordering::Acquire));
        f.hardware.lock().unwrap().microphone_active = true;
        until(|| f.ctx.state.lock().unwrap().dongle.microphone_active);
        block.release.store(true, Ordering::Release);
        until(|| !dongle_health::busy(&f.ctx));
        let h = f.hardware.lock().unwrap();
        assert!(!h.commits.iter().any(|(op, p)| {
            (*op == 1 && matches!(p[0], 0x12 | 0x52)) || (*op == 7 && p[0] == 1)
        }));
        assert_eq!(h.lease, None);
        if fitting {
            assert_eq!(h.lease_calls.last(), Some(&(2, 0x7654_3210)));
        }
    }
}

#[test]
fn dongle_primary_generation_change_during_fitting_read_blocks_the_write() {
    let f = Fixture::start_config(true, configure_hearing);
    until(|| f.hearing_settings().hearing_aid_editable && f.hearing_settings().transparency.is_some());
    f.hardware.lock().unwrap().after_request = Some((1, vec![0x0a, 0x39, 0], |h| {
        h.primary_revision += 2;
    }));
    f.change_fitting(|settings| settings.left_tone = 0.25);
    let h = f.hardware.lock().unwrap();
    assert!(h.after_request.is_none());
    assert!(h.raw_requests.iter().all(|(op, p)| *op == 1 && !matches!(p[0], 0x12 | 0x52)));
}

#[test]
fn dongle_custom_transparency_rechecks_shared_gate_before_the_att_write() {
    let f = Fixture::start_config(true, configure_hearing);
    until(|| f.hearing_settings().transparency.is_some());
    let expected = f.hearing_settings().transparency.unwrap();
    let mut settings = expected;
    settings.enabled = true;
    f.hardware.lock().unwrap().after_request = Some((1, vec![0x0a, 0x35, 0], |h| {
        h.cached.get_mut(&3).unwrap()[7] = 1;
        h.revision += 1;
    }));
    for _ in 0..2 {
        f.hearing_command(ntpods_ipc::Command::SetTransparency { settings, expected: Some(expected) });
        assert!(f.hearing_settings().transparency_error.is_some());
    }
    let h = f.hardware.lock().unwrap();
    assert!(h.after_request.is_none());
    assert!(!h.raw_requests.iter().any(|(_, p)| matches!(p[0], 0x12 | 0x52)));
}

#[test]
fn dongle_accommodations_revalidates_the_pme_revision_after_the_last_worker_read() {
    let f = Fixture::start_config(true, configure_hearing);
    until(|| f.hearing_settings().headphone_accommodations
        .is_some_and(|view| view.audiogram_available && view.editable));
    let d = f.ctx.state.lock().unwrap().dongle.clone();
    let view = d.health.headphone_accommodations.unwrap();
    // The last preflight returns the old revision. The bytes are identical,
    // but we received another report before acquiring the send lock.
    f.hardware.lock().unwrap().after_request = Some((1, vec![0x0a, 0x39, 0], |h| {
        h.after_request = Some((3, vec![4], |h| h.revision += 1));
    }));
    f.hearing_command(ntpods_ipc::Command::SetHeadphoneAccommodations {
        request_id: 1, device_id: format!("dongle:{}:{}", d.session, d.generation),
        session: view.session, revision: view.revision, edit_version: view.edit_version,
        audiogram: false, phone: Some(true), media: Some(true), preset: None,
    });
    let h = f.hardware.lock().unwrap();
    assert!(h.after_request.is_none());
    assert!(h.raw_requests.iter().all(|(op, p)| *op == 1 && !matches!(p[0], 0x12 | 0x52)));
}

#[test]
fn dongle_accommodations_conflicting_pme_after_send_stops_the_curve_write() {
    let f = Fixture::start_config(true, configure_hearing);
    until(|| f.hearing_settings().headphone_accommodations
        .is_some_and(|view| view.audiogram_available && view.editable));
    let d = f.ctx.state.lock().unwrap().dongle.clone();
    let view = d.health.headphone_accommodations.unwrap();
    f.hardware.lock().unwrap().after_request = Some((2, vec![4, 0, 4, 0, 0x53], |h| {
        h.cached.get_mut(&4).unwrap()[10] = 1;
        h.revision += 1;
    }));
    f.hearing_command(ntpods_ipc::Command::SetHeadphoneAccommodations {
        request_id: 1, device_id: format!("dongle:{}:{}", d.session, d.generation),
        session: view.session, revision: view.revision, edit_version: view.edit_version,
        audiogram: true, phone: Some(true), media: Some(true), preset: None,
    });
    let h = f.hardware.lock().unwrap();
    assert!(h.after_request.is_none());
    assert!(!h.raw_requests.iter().any(|(op, p)| *op == 1 && matches!(p[0], 0x12 | 0x52)));
}

#[test]
fn dongle_audiogram_uses_the_saved_profile_and_rejects_a_stale_live_edit_version() {
    let fixture = Fixture::start_config(false, configure_hearing);
    dongle_health::start(fixture.ctx.clone());
    until(|| fixture.ctx.state.lock().unwrap().dongle.health.headphone_accommodations.as_ref()
        .is_some_and(|view| view.audiogram_available && view.editable));
    let d = fixture.ctx.state.lock().unwrap().dongle.clone();
    let view = d.health.headphone_accommodations.unwrap();
    let original = fixture.hardware.lock().unwrap().clinical.clone().unwrap();
    let command = ntpods_ipc::Command::DongleHealth { session: d.session, generation: d.generation,
        command: Box::new(ntpods_ipc::Command::SetHeadphoneAccommodations {
            request_id: 1, device_id: format!("dongle:{}:{}", d.session, d.generation),
            session: view.session, revision: view.revision, edit_version: view.edit_version,
            audiogram: true, phone: Some(true), media: Some(true), preset: None,
        }) };
    dongle_health::apply(&fixture.ctx, &command);
    until(|| fixture.ctx.state.lock().unwrap().dongle.health.headphone_accommodations.as_ref()
        .is_some_and(|view| view.edit_version == 1 && !view.pending));
    {
        let h = fixture.hardware.lock().unwrap();
        assert_eq!(h.clinical.as_ref(), Some(&original));
        assert!(h.raw_requests.iter().all(|(op, p)| *op != 1 || !matches!(p[0], 0x12 | 0x52) || p[1] == 0x35));
        assert_eq!(h.raw_requests.iter().filter(|(op, p)| *op == 2 && p[4] == 0x53).count(), 1);
        let curves = hearing::legacy_audiogram_curves(&original).unwrap();
        assert_eq!(&h.raw_requests.iter().find(|(op, p)| *op == 2 && p[4] == 0x53).unwrap().1[12..], &curves);
    }
    let writes = || fixture.hardware.lock().unwrap().raw_requests.iter()
        .filter(|(op, p)| *op == 2 || (*op == 1 && matches!(p[0], 0x12 | 0x52))).count();
    let sends = writes();
    dongle_health::apply(&fixture.ctx, &command);
    until(|| fixture.ctx.state.lock().unwrap().dongle.health.headphone_accommodations.as_ref()
        .is_some_and(|view| !view.pending && view.error.as_ref().is_some_and(|error| error.contains("changed"))));
    assert_eq!(writes(), sends);
}

#[test]
fn regression_phone_takes_input_before_the_scheduled_audio_refresh() {
    let fixture = Fixture::new();
    let started = Instant::now();
    fixture.pause();
    assert_eq!(
        fixture
            .ctx
            .state
            .lock()
            .unwrap()
            .dongle
            .health
            .audio
            .as_ref()
            .unwrap()
            .input,
        1
    );
    let before = fixture.audio_queries();
    fixture.hardware.lock().unwrap().input = 2;
    fixture.reinsert();
    until(|| {
        fixture.audio_queries() > before
            && fixture
                .ctx
                .state
                .lock()
                .unwrap()
                .dongle
                .health
                .audio
                .as_ref()
                .is_some_and(|audio| audio.input == 2)
    });
    assert!(started.elapsed() < Duration::from_millis(1500));
    assert!(PLAYER.lock().unwrap().resumes.is_empty());
}

#[test]
fn regression_async_resume_rechecks_ownership_after_it_was_queued() {
    let fixture = Fixture::new();
    fixture.pause();
    fixture.hardware.lock().unwrap().input = 0;
    fixture.reinsert();
    until(|| !PLAYER.lock().unwrap().resumes.is_empty());
    let (_, permission) = PLAYER.lock().unwrap().resumes.pop().unwrap();
    assert_ne!(
        fixture
            .ctx
            .state
            .lock()
            .unwrap()
            .dongle
            .health
            .audio
            .as_ref()
            .unwrap()
            .input,
        2
    );
    fixture.hardware.lock().unwrap().input = 2;
    let before = fixture.audio_queries();
    assert!(!permission());
    assert!(fixture.audio_queries() > before);
}

#[test]
fn legacy_resume_requires_fresh_ownership_of_the_same_pair_after_a_pause() {
    for (flags, session, allowed) in [(0x61, 1, false), (0x67, 1, false), (0x63, 2, false), (0x63, 1, true)] {
        let fixture = Fixture::start_config(true, |h| h.capabilities |= 512);
        until(|| fixture.ctx.state.lock().unwrap().dongle.health.audio_owned == Some(true));
        fixture.pause();
        {
            let mut h = fixture.hardware.lock().unwrap();
            h.input = 0;
            h.ownership_flags = flags;
            h.ownership_session = session;
        }
        fixture.reinsert();
        until(|| !PLAYER.lock().unwrap().resumes.is_empty());
        let (_, permission) = PLAYER.lock().unwrap().resumes.pop().unwrap();
        let queries = || fixture.hardware.lock().unwrap().features.iter().filter(|id| **id == 20).count();
        let before = queries();
        assert_eq!(permission(), allowed);
        assert_eq!(queries(), before + 1);
    }
}

#[test]
fn firmware_media_keys_exclude_host_pause_and_resume() {
    let f = Fixture::start_config(false, |h| h.firmware_patch = Some(79));
    dongle_health::start(f.ctx.clone());
    until(|| f.ctx.state.lock().unwrap().dongle.health.firmware_auto_pause);
    until(|| f.hardware.lock().unwrap().ear_reads > 0);
    f.wear([1, 0]);
    // Wait for the next regular case read. A second 250 ms worker would
    // have paused the Windows player between these two reads.
    until_within(Duration::from_secs(4), || f.hardware.lock().unwrap().ear_reads >= 2);
    let player = PLAYER.lock().unwrap();
    assert_eq!(player.pauses, 0);
    assert!(player.resumes.is_empty());
    drop(player);
    let h = f.hardware.lock().unwrap();
    assert_eq!(h.features.iter().filter(|id| **id == 24).count(), 1);
    drop(h);
    assert!(f.ctx.state.lock().unwrap().dongle.health.firmware_auto_pause);
}

#[test]
fn unchanged_ear_report_preserves_the_pause_until_a_fresh_reinsertion() {
    let fixture = Fixture::new();
    fixture.pause();
    let reads = {
        let mut h = fixture.hardware.lock().unwrap();
        h.ear_age_ms = 60_000;
        h.ear_reads
    };
    until(|| fixture.hardware.lock().unwrap().ear_reads >= reads + 2);
    assert!(PLAYER.lock().unwrap().resumes.is_empty());
    fixture.reinsert();
    until(|| !PLAYER.lock().unwrap().resumes.is_empty());
    let (_, permission) = PLAYER.lock().unwrap().resumes.pop().unwrap();
    assert!(permission());
}

#[test]
fn regression_async_resume_rejects_a_new_usb_generation() {
    let fixture = Fixture::new();
    fixture.pause();
    fixture.wear([2, 0]);
    until(|| !PLAYER.lock().unwrap().resumes.is_empty());
    let (_, permission) = PLAYER.lock().unwrap().resumes.pop().unwrap();
    fixture.ctx.state.lock().unwrap().dongle.generation += 1;
    fixture.hardware.lock().unwrap().generation += 1;
    assert!(!permission());
}

#[test]
fn regression_either_solo_bud_stays_usable_and_resumes_only_its_owned_case_transition() {
    for solo in [[0, 2], [2, 0]] {
        let fixture = Fixture::new();
        let reads = fixture.hardware.lock().unwrap().ear_reads;
        fixture.wear(solo);
        until(|| fixture.hardware.lock().unwrap().ear_reads >= reads + 2);
        assert_eq!(PLAYER.lock().unwrap().pauses, 0);
        assert!(PLAYER.lock().unwrap().resumes.is_empty());
        fixture.wear(solo.map(|status| if status == 2 { 1 } else { status }));
        until(|| PLAYER.lock().unwrap().pauses == 1);
        fixture.hardware.lock().unwrap().usb_playback = false;
        until(|| !fixture.ctx.state.lock().unwrap().dongle.usb_playback);
        fixture.wear(solo);
        until(|| !PLAYER.lock().unwrap().resumes.is_empty());
        let (_, permission) = PLAYER.lock().unwrap().resumes.pop().unwrap();
        assert!(permission());
    }
}

#[test]
fn regression_media_permission_and_health_transactions_share_one_usb_exchange() {
    let fixture = Fixture::start(false);
    let d = fixture.ctx.state.lock().unwrap().dongle.clone();
    let mut media =
        dongle_rpc::Session::open(fixture.ctx.clone(), d.session, d.generation).unwrap();
    let mut health =
        dongle_rpc::Session::open(fixture.ctx.clone(), d.session, d.generation).unwrap();
    let block = Arc::new(CommitBlock::default());
    fixture.hardware.lock().unwrap().commit_block = Some(block.clone());
    let first = std::thread::spawn(move || media.feature(&[9]));
    until(|| block.entered.load(Ordering::Acquire));
    let entered = Arc::new(AtomicBool::new(false));
    let second_entered = entered.clone();
    let second = std::thread::spawn(move || {
        second_entered.store(true, Ordering::Release);
        health.feature(&[2])
    });
    until(|| entered.load(Ordering::Acquire));
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(fixture.hardware.lock().unwrap().features, [9]);
    block.release.store(true, Ordering::Release);
    assert_eq!(first.join().unwrap().unwrap().len(), 20);
    assert_eq!(second.join().unwrap().unwrap(), [1, 0]);
    let h = fixture.hardware.lock().unwrap();
    assert_eq!(h.features, [9, 2]);
    assert_eq!(h.sequences, [1, 2]);
}

#[test]
fn regression_uncertain_ownership_revokes_the_retained_pause() {
    for usb_error in [false, true] {
        let fixture = Fixture::new();
        fixture.pause();
        let before = fixture.audio_queries();
        {
            let mut h = fixture.hardware.lock().unwrap();
            h.input = 3;
            h.audio_error = usb_error;
        }
        fixture.reinsert();
        until(|| {
            fixture.audio_queries() > before
                && fixture
                    .ctx
                    .state
                    .lock()
                    .unwrap()
                    .dongle
                    .health
                    .audio
                    .is_none()
        });
        assert!(PLAYER.lock().unwrap().resumes.is_empty());
    }
}

fn unidentified_case_fixture() -> Fixture {
    Fixture::start_config(true, |h| {
        h.capabilities |= 512;
        h.case = Some(CaseHardware::default());
        let mut metadata = vec![4, 0, 4, 0, 0x1d, 0, 2, 0, 0, 4, 0];
        for field in ["", "A3063", "", "CASE1", "9B47", "", "", "", "LEFT2", "RIGHT3", ""] {
            metadata.extend_from_slice(field.as_bytes());
            metadata.push(0);
        }
        h.metadata = Some(metadata);
    })
}

#[test]
fn background_case_identification_waits_for_microphone_release() {
    let f = unidentified_case_fixture();
    let d = || f.ctx.state.lock().unwrap().dongle.clone();
    until(|| d().health.case_keep_awake_supported);
    f.hardware.lock().unwrap().microphone_active = true;
    until(|| d().microphone_active);
    f.ctx.companion_preferences.lock().unwrap().case_search = Some((0x010203040506,
        ntpods_ipc::CompanionPreference { key: "case_keep_awake".into(), rev: "0000000000000001".into(),
            origin: "pc".into(), value: serde_json::json!(true) }));
    until(|| d().health.case_keep_awake_enabled);
    assert_eq!(f.hardware.lock().unwrap().case.as_ref().unwrap().renewals, 0);
    f.hardware.lock().unwrap().microphone_active = false;
    until(|| f.hardware.lock().unwrap().case.as_ref().unwrap().queries == 1);
}

#[test]
fn case_finder_identifies_once_then_keeps_signals_separate_and_releases_on_exit() {
    let f = unidentified_case_fixture();
    let d = || f.ctx.state.lock().unwrap().dongle.clone();
    let health = || d().health;
    until(|| health().case_keep_awake_supported);
    assert!(!health().case_keep_awake_enabled);
    assert_eq!(f.hardware.lock().unwrap().case.as_ref().unwrap().renewals, 0);
    let id = format!("dongle-finder:{}:{}", d().session, d().pair_token);
    let owner = dongle_health::start_finder(&f.ctx, &id).unwrap();
    until_within(Duration::from_secs(5), || f.hardware.lock().unwrap().case.as_ref().unwrap().renewals >= 3);
    assert!(!health().case_finder.available_identity);
    assert!(!health().case_keep_awake_active);
    {
        let mut h = f.hardware.lock().unwrap();
        let case = h.case.as_mut().unwrap();
        assert_eq!(case.queries, 1, "An ATT receipt cannot confirm the group or authorize a retry");
        case.matched = true;
        case.age = Some(50);
    }
    until(|| health().case_finder.rssi == Some(-53));
    assert_eq!(health().nearby_finder.rssi, None);
    assert_eq!(health().case_finder.last_heard_age_ms, Some(50));
    assert!(health().case_keep_awake_active);
    assert!(dongle_health::stop_finder(&f.ctx, &id, owner));
    until(|| !health().case_keep_awake_active && health().case_finder.rssi.is_none());
    let h = f.hardware.lock().unwrap();
    assert_eq!(h.case.as_ref().unwrap().stops, 1);
    assert!(!h.case.as_ref().unwrap().held);
    assert!(h.basic_writes.is_empty());
}

#[test]
fn case_finder_can_start_without_bud_identity_and_never_stops_a_replacement() {
    let f = Fixture::start_config(true, |h| {
        h.capabilities |= 512;
        h.case = Some(CaseHardware {
            matched: true, missing_bud_identity: true, age: Some(50), ..Default::default()
        });
    });
    let d = || f.ctx.state.lock().unwrap().dongle.clone();
    until(|| d().health.case_keep_awake_supported);
    let id = format!("dongle-finder:{}:{}", d().session, d().pair_token);
    let owner = dongle_health::start_finder(&f.ctx, &id).unwrap();
    until(|| d().health.case_finder.rssi == Some(-53));
    assert!(!d().health.nearby_finder.active);
    f.hardware.lock().unwrap().case.as_mut().unwrap().missing_bud_identity = false;
    until_within(Duration::from_secs(4), || d().health.nearby_finder.active);
    {
        let mut h = f.hardware.lock().unwrap();
        h.case.as_mut().unwrap().session += 1;
        assert!(dongle_health::stop_finder(&f.ctx, &id, owner));
    }
    until(|| !d().health.case_finder.active);
    let h = f.hardware.lock().unwrap();
    assert_eq!(h.case.as_ref().unwrap().stops, 0);
    assert!(h.case.as_ref().unwrap().held);
}

#[test]
fn case_finder_can_turn_off_a_saved_timer_on_older_firmware_without_reprobing() {
    let f = Fixture::start_config(false, |h| h.capabilities |= 512);
    {
        let mut prefs = f.ctx.companion_preferences.lock().unwrap();
        prefs.case_search = Some((0x010203040506, ntpods_ipc::CompanionPreference {
            key: "case_keep_awake".into(), rev: "0000000000000001".into(),
            origin: "pc".into(), value: serde_json::json!(true),
        }));
        prefs.case_deadline = Some([1, 1]);
    }
    dongle_health::start(f.ctx.clone());
    let health = || f.ctx.state.lock().unwrap().dongle.health.clone();
    until(|| health().case_keep_awake_enabled);
    assert!(!health().case_keep_awake_supported);
    assert_eq!(health().case_keep_awake_remaining_ms, Some(0));
    f.ctx.companion_preferences.lock().unwrap().case_search = None;
    until(|| !health().case_keep_awake_enabled);
    assert_eq!(health().case_keep_awake_remaining_ms, None);
    assert_eq!(f.hardware.lock().unwrap().features.iter().filter(|id| **id == 36).count(), 1);
}

#[test]
fn case_finder_opt_in_waits_for_a_fresh_match_and_an_actual_reopening_after_expiry() {
    use dongle_protocol::spec::control::capability::*;
    let f = Fixture::start_config(false, |h| {
        h.capabilities |= 512 | CASE_LID_EVENTS;
        h.connected = false;
        h.case = Some(CaseHardware { matched: true, age: Some(3000), ..Default::default() });
    });
    dongle_health::start(f.ctx.clone());
    let d = || f.ctx.state.lock().unwrap().dongle.clone();
    until(|| d().health.case_keep_awake_supported);
    f.ctx.companion_preferences.lock().unwrap().case_search = Some((0x010203040506,
        ntpods_ipc::CompanionPreference { key: "case_keep_awake".into(), rev: "0000000000000001".into(),
            origin: "pc".into(), value: serde_json::json!(true) }));
    until(|| d().health.case_keep_awake_active);
    assert_eq!(d().health.case_keep_awake_remaining_ms, None);
    assert!(!d().health.case_finder.active);
    assert_eq!(d().health.case_finder.rssi, None);
    f.hardware.lock().unwrap().case.as_mut().unwrap().age = Some(40);
    until(|| d().health.case_keep_awake_remaining_ms == Some(86_400_000));
    f.ctx.companion_preferences.lock().unwrap().case_deadline = Some([1, 1]);
    until(|| d().health.case_keep_awake_remaining_ms == Some(0) && !d().health.case_keep_awake_active);
    let lid = |edge| {
        let mut h = f.hardware.lock().unwrap();
        h.capabilities = (h.capabilities & !(CASE_LID_OPEN | CASE_LID_CLOSED)) | edge;
        drop(h);
        until(|| d().capabilities & edge != 0);
    };
    lid(CASE_LID_OPEN);
    lid(CASE_LID_CLOSED);
    assert_eq!(d().health.case_keep_awake_remaining_ms, Some(0));
    lid(CASE_LID_OPEN);
    until(|| d().health.case_keep_awake_active);
    assert_eq!(d().health.case_keep_awake_remaining_ms, None);
    f.hardware.lock().unwrap().case.as_mut().unwrap().age = Some(30);
    until(|| d().health.case_keep_awake_remaining_ms == Some(86_400_000));
    f.ctx.companion_preferences.lock().unwrap().case_search = None;
    until(|| !d().health.case_keep_awake_active);
    let h = f.hardware.lock().unwrap();
    assert_eq!(h.case.as_ref().unwrap().stops, 2);
    assert!(h.raw_requests.is_empty());
    assert!(h.basic_writes.is_empty());
}

#[test]
fn finder_recovers_a_queued_start_after_a_control_reconnect_for_the_same_pair() {
    let f = Fixture::start(false);
    let d = || f.ctx.state.lock().unwrap().dongle.clone();
    let before = d();
    let id = format!("dongle-finder:{}:{}", before.session, before.pair_token);
    let owner = dongle_health::start_finder(&f.ctx, &id).unwrap();
    {
        let mut h = f.hardware.lock().unwrap();
        h.generation += 1;
        let generation = h.generation;
        h.reply[8..12].copy_from_slice(&generation.to_le_bytes());
    }
    until(|| d().generation != before.generation);
    dongle_health::start(f.ctx.clone());
    until(|| d().health.nearby_finder.active);
    assert!(dongle_health::stop_finder(&f.ctx, &id, owner));
    until(|| !d().health.nearby_finder.active);
    assert_eq!(f.hardware.lock().unwrap().features.iter().filter(|id| **id == 6).count(), 1);
}

#[test]
fn finder_shutdown_preserves_foreign_search_even_when_our_start_was_cancelled() {
    let f = Fixture::start_config(false, |h| h.finder = true);
    let hardware = f.hardware.clone();
    let d = f.ctx.state.lock().unwrap().dongle.clone();
    let finder = format!("dongle-finder:{}:{}", d.session, d.pair_token);
    let owner = dongle_health::start_finder(&f.ctx, &finder).unwrap();
    assert!(dongle_health::stop_finder(&f.ctx, &finder, owner));
    dongle_health::start(f.ctx.clone());
    until(|| !dongle_health::busy(&f.ctx));
    drop(f);
    let h = hardware.lock().unwrap();
    assert!(h.finder);
    assert!(!h.features.contains(&6));
    assert!(!h.features.contains(&8));
}

#[test]
fn finder_cleanup_respects_a_new_usb_search_on_the_same_board_and_pair() {
    for shutdown in [true, false] {
        let f = Fixture::new();
        let hardware = f.hardware.clone();
        let d = f.ctx.state.lock().unwrap().dongle.clone();
        let id = format!("dongle-finder:{}:{}", d.session, d.pair_token);
        let owner = dongle_health::start_finder(&f.ctx, &id).unwrap();
        until(|| f.ctx.state.lock().unwrap().dongle.health.nearby_finder.active);
        hardware.lock().unwrap().finder_session += 1;
        if !shutdown {
            assert!(dongle_health::stop_finder(&f.ctx, &id, owner));
            until(|| !f.ctx.state.lock().unwrap().dongle.health.nearby_finder.active);
        }
        drop(f);
        let h = hardware.lock().unwrap();
        assert!(h.finder);
        assert!(!h.features.contains(&8));
    }
}

#[test]
fn a_failed_finder_read_after_stop_cannot_rearm_cleanup() {
    let f = Fixture::new();
    let hardware = f.hardware.clone();
    let d = f.ctx.state.lock().unwrap().dongle.clone();
    let finder = format!("dongle-finder:{}:{}", d.session, d.pair_token);
    let owner = dongle_health::start_finder(&f.ctx, &finder).unwrap();
    until(|| f.ctx.state.lock().unwrap().dongle.health.nearby_finder.active);
    let active_revision = f.ctx.state.lock().unwrap().dongle.health.nearby_finder.revision;
    hardware.lock().unwrap().stop_status_error = true;
    assert!(dongle_health::stop_finder(&f.ctx, &finder, owner));
    until(|| !hardware.lock().unwrap().stop_status_error);
    until(|| {
        let state = f.ctx.state.lock().unwrap();
        let signal = &state.dongle.health.nearby_finder;
        signal.revision > active_revision && signal.available_identity && !signal.active && !signal.paused
    });
    hardware.lock().unwrap().finder = true;
    let reads = hardware.lock().unwrap().ear_reads;
    until(|| hardware.lock().unwrap().ear_reads >= reads + 2);
    drop(f);
    let h = hardware.lock().unwrap();
    assert!(h.finder);
    assert_eq!(h.features.iter().filter(|id| **id == 8).count(), 1);
}

#[test]
fn finder_cleanup_never_crosses_a_pair_change() {
    let f = Fixture::new();
    let hardware = f.hardware.clone();
    let d = f.ctx.state.lock().unwrap().dongle.clone();
    let finder = format!("dongle-finder:{}:{}", d.session, d.pair_token);
    let owner = dongle_health::start_finder(&f.ctx, &finder).unwrap();
    until(|| f.ctx.state.lock().unwrap().dongle.health.nearby_finder.active);
    f.hardware.lock().unwrap().basic_peer[0] += 1;
    assert!(dongle_health::stop_finder(&f.ctx, &finder, owner));
    until(|| f.ctx.state.lock().unwrap().dongle.pair_token != d.pair_token);
    drop(f);
    let h = hardware.lock().unwrap();
    assert!(!h.features.contains(&8));
}

#[test]
fn regression_usb_shutdown_stops_finder_and_keeps_normal_commands_blocked() {
    let fixture = Fixture::new();
    let d = fixture.ctx.state.lock().unwrap().dongle.clone();
    let mut normal =
        dongle_rpc::Session::open(fixture.ctx.clone(), d.session, d.generation).unwrap();
    let mut local =
        dongle_rpc::Session::open_local(fixture.ctx.clone(), d.session, d.generation).unwrap();
    let finder = format!("dongle-finder:{}:{}", d.session, d.pair_token);
    assert!(dongle_health::start_finder(&fixture.ctx, &finder).is_some());
    until(|| {
        fixture
            .ctx
            .state
            .lock()
            .unwrap()
            .dongle
            .health
            .nearby_finder
            .active
    });
    fixture.ctx.shutting_down.store(true, Ordering::Release);
    assert!(!normal.current());
    assert!(normal.feature(&[9]).is_err());
    assert!(normal.send_aacp(&[4, 0, 4, 0, 9]).is_err());
    assert!(local.feature(&[6]).is_err());
    assert!(dongle_rpc::Session::open_local(fixture.ctx.clone(), d.session, d.generation).is_err());
    until(|| fixture.hardware.lock().unwrap().features.contains(&8));
    assert!(!fixture.hardware.lock().unwrap().finder);
}

#[test]
fn regression_old_stop_status_failure_cannot_stop_a_new_finder_owner() {
    let fixture = Fixture::new();
    let d = fixture.ctx.state.lock().unwrap().dongle.clone();
    let finder = format!("dongle-finder:{}:{}", d.session, d.pair_token);
    let first = dongle_health::start_finder(&fixture.ctx, &finder).unwrap();
    until(|| {
        fixture
            .ctx
            .state
            .lock()
            .unwrap()
            .dongle
            .health
            .nearby_finder
            .active
    });
    let transaction = fixture.ctx.dongle.rpc.lock().unwrap();
    fixture.hardware.lock().unwrap().stop_status_error = true;
    assert!(dongle_health::stop_finder(&fixture.ctx, &finder, first));
    let second = dongle_health::start_finder(&fixture.ctx, &finder).unwrap();
    assert_ne!(first, second);
    drop(transaction);
    until(|| {
        fixture
            .hardware
            .lock()
            .unwrap()
            .features
            .iter()
            .filter(|op| **op == 6)
            .count()
            == 2
    });
    let reads = fixture.hardware.lock().unwrap().ear_reads;
    until(|| fixture.hardware.lock().unwrap().ear_reads >= reads + 2);
    let h = fixture.hardware.lock().unwrap();
    assert!(!h.stop_status_error);
    assert_eq!(h.features.iter().filter(|op| **op == 8).count(), 1);
    assert!(h.finder);
    drop(h);
    assert!(dongle_health::stop_finder(&fixture.ctx, &finder, second));
}

#[test]
fn regression_shutdown_stop_does_not_wait_indefinitely_for_another_transaction() {
    let fixture = Fixture::start(false);
    let d = fixture.ctx.state.lock().unwrap().dongle.clone();
    let usb = dongle::research_device(&fixture.ctx, d.session, d.generation).unwrap();
    let transaction = fixture.ctx.dongle.rpc.lock().unwrap();
    fixture.ctx.shutting_down.store(true, Ordering::Release);
    let started = Instant::now();
    assert!(dongle_rpc::Session::stop_finder_at_shutdown(
        fixture.ctx.clone(),
        usb,
        d.session,
        d.generation,
    )
    .unwrap_err()
    .contains("timed out"));
    assert!(started.elapsed() < Duration::from_millis(1500));
    assert!(!fixture.hardware.lock().unwrap().features.contains(&8));
    drop(transaction);
}

fn settings_session(fixture: &Fixture) -> dongle_rpc::Session {
    let d = fixture.ctx.state.lock().unwrap().dongle.clone();
    dongle_rpc::Session::open(fixture.ctx.clone(), d.session, d.generation).unwrap()
}

#[test]
fn usb_eq_checks_the_current_pair_and_report_before_one_leased_write() {
    use ntpods_ipc::{Command, Equalizer};
    let expected = Equalizer { mode: 1, low: 50, mid: 50, high: 50 };
    let requested = Equalizer { mode: 2, low: 45, mid: 60, high: 70 };
    let fixture = Fixture::start_config(true, |h| {
        let mut metadata = vec![4, 0, 4, 0, 0x1d, 0, 2, 0, 0, 4, 0];
        for field in ["", "A3050", "", "", "9A348", "", "", "", "", "", ""] {
            metadata.extend_from_slice(field.as_bytes());
            metadata.push(0);
        }
        h.metadata = Some(metadata);
        h.cached.insert(7, aap::eq_command(expected).to_vec());
    });
    let view = || fixture.ctx.state.lock().unwrap().dongle.clone();
    until(|| view().health.eq == Some(expected));
    let d = view();
    let edit = |pair_token, expected, requested| {
        let command = Command::DongleHealth {
            session: d.session,
            generation: d.generation,
            command: Box::new(Command::SetDongleEq {
                expected, requested, pair_token,
                device_id: format!("dongle:{}:{}", d.session, d.generation),
            }),
        };
        assert!(dongle_health::apply(&fixture.ctx, &command));
        until(|| !dongle_health::busy(&fixture.ctx) && !view().health.device_settings_pending);
        assert_eq!(view().health.eq_pending, None);
    };
    fixture.ctx.state.lock().unwrap().connected = true;
    edit(d.pair_token, expected, requested);
    fixture.ctx.state.lock().unwrap().connected = false;
    edit(0, expected, requested);
    edit(d.pair_token.wrapping_add(1), expected, requested);
    edit(d.pair_token, expected, Equalizer { high: 101, ..requested });
    edit(d.pair_token, expected, expected);
    assert!(fixture.hardware.lock().unwrap().raw_requests.is_empty());
    edit(d.pair_token, expected, requested);
    assert_eq!(view().health.eq, Some(requested));
    assert_eq!(view().health.device_settings_error, None);
    {
        let mut h = fixture.hardware.lock().unwrap();
        assert_eq!(h.raw_requests, [(2, aap::eq_command(requested).to_vec())]);
        assert!(h.lease.is_none());
        h.cached.insert(7, aap::eq_command(Equalizer { low: 30, ..requested }).to_vec());
        h.revision += 1;
    }
    edit(d.pair_token, requested, expected);
    assert!(view().health.device_settings_error.is_some());
    assert_eq!(fixture.hardware.lock().unwrap().raw_requests.len(), 1);
    let mut rpc = settings_session(&fixture);
    assert!(rpc.cached(6).is_err());
    assert!(rpc.cached(8).is_err());
}

#[test]
fn settings_lease_is_lazy_and_required_before_old_firmware_raw_requests() {
    let fixture = Fixture::start(false);
    fixture.hardware.lock().unwrap().capabilities = 24;
    let mut rpc = settings_session(&fixture);
    assert!(rpc.cached(1).unwrap().is_none());
    assert!(rpc.cached(7).is_err());
    assert_eq!(rpc.feature(&[2]).unwrap(), [1, 0]);
    assert!(rpc.exchange(&[0x0a, 1, 0]).unwrap_err().contains("Update"));
    assert!(rpc.send_aacp(&[4, 0, 4, 0, 9]).is_err());
    drop(rpc);
    let h = fixture.hardware.lock().unwrap();
    assert!(h.lease_calls.is_empty() && h.raw_requests.is_empty());
}

#[test]
fn settings_lease_covers_read_modify_verify_and_cached_confirmation_until_drop() {
    let fixture = Fixture::start(false);
    let mut rpc = settings_session(&fixture);
    assert!(rpc.cached(1).unwrap().is_none());
    assert!(fixture.hardware.lock().unwrap().lease_calls.is_empty());
    assert_eq!(rpc.exchange(&[0x0a, 1, 0]).unwrap(), [0x0b, 7]);
    rpc.send_aacp(&[4, 0, 4, 0, 9, 0, 0x2c, 1, 1, 0, 0])
        .unwrap();
    assert!(rpc.cached(2).unwrap().is_none());
    rpc.exchange(&[0x12, 1, 0, 8]).unwrap();
    rpc.exchange(&[0x0a, 1, 0]).unwrap();
    {
        let h = fixture.hardware.lock().unwrap();
        assert_eq!(
            h.raw_requests.iter().map(|(op, _)| *op).collect::<Vec<_>>(),
            [1, 2, 1, 1]
        );
        assert_eq!(
            h.lease_calls
                .iter()
                .map(|(action, _)| *action)
                .collect::<Vec<_>>(),
            [0, 1, 1, 1, 1]
        );
        assert_eq!(h.lease, Some(0x7654_3210));
    }
    drop(rpc);
    let h = fixture.hardware.lock().unwrap();
    assert_eq!(h.lease_calls.last(), Some(&(2, 0x7654_3210)));
    assert!(h.lease.is_none());
}

#[test]
fn settings_lease_precedes_hearing_mode_profile_and_self_check_baselines() {
    use ntpods_ipc::Command;
    let fixture = Fixture::new();
    for command in [
        Command::SetHearingAidMode {
            request_id: 1,
            on: false,
        },
        Command::SetMediaAssist {
            request_id: 2,
            on: true,
        },
        Command::SetHearingAid {
            request_id: 3,
            on: true,
            expected: None,
            settings: None,
        },
        Command::StartHardwareCheck {
            device_id: format!(
                "dongle:{}:{}",
                fixture.ctx.state.lock().unwrap().dongle.session,
                1
            ),
            request_id: 4,
            buds_in_case_confirmed: true,
        },
    ] {
        until(|| !dongle_health::busy(&fixture.ctx));
        {
            let mut h = fixture.hardware.lock().unwrap();
            h.commits.clear();
            h.lease_calls.clear();
        }
        let d = fixture.ctx.state.lock().unwrap().dongle.clone();
        assert!(dongle_health::apply(
            &fixture.ctx,
            &Command::DongleHealth {
                session: d.session,
                generation: d.generation,
                command: Box::new(command),
            }
        ));
        until(|| fixture.hardware.lock().unwrap().lease_calls.last() == Some(&(2, 0x7654_3210)));
        let h = fixture.hardware.lock().unwrap();
        let acquired = h
            .commits
            .iter()
            .position(|(op, p)| *op == 7 && p == &[10, 0, 0, 0, 0, 0])
            .unwrap();
        let baselines: Vec<_> = h
            .commits
            .iter()
            .enumerate()
            .filter(|(_, (op, p))| *op == 3 && matches!(p.as_slice(), [1..=4]))
            .map(|(index, _)| index)
            .collect();
        assert_eq!(baselines.len(), 4);
        assert!(baselines.iter().all(|index| *index > acquired));
        assert!(h.lease.is_none() && h.raw_requests.is_empty()); // Unknown model still fails safely.
    }
}

#[test]
fn settings_lease_expiry_or_rejected_renewal_never_reacquires_mid_action() {
    for expired in [false, true] {
        let fixture = Fixture::start(false);
        let mut rpc = settings_session(&fixture);
        rpc.exchange(&[0x0a, 1, 0]).unwrap();
        {
            let mut h = fixture.hardware.lock().unwrap();
            if expired {
                h.lease = None;
            } else {
                h.lease_error_action = Some(1);
            }
        }
        assert!(rpc.send_aacp(&[4, 0, 4, 0, 9]).is_err());
        assert!(rpc.exchange(&[0x12, 1, 0, 8]).is_err());
        assert!(rpc.cached(2).is_err());
        drop(rpc);
        {
            let h = fixture.hardware.lock().unwrap();
            assert_eq!(h.raw_requests.len(), 1);
            assert_eq!(h.lease_calls, [(0, 0), (1, 0x7654_3210), (2, 0x7654_3210)]);
        }
        // A new user action starts over with fresh reads and a new lease.
        let mut next = settings_session(&fixture);
        next.exchange(&[0x0a, 1, 0]).unwrap();
        drop(next);
        assert_eq!(fixture.hardware.lock().unwrap().raw_requests.len(), 2);
    }
}

#[test]
fn settings_lease_unknown_acquire_result_cannot_fall_back_or_retry() {
    for malformed in [false, true] {
        let fixture = Fixture::start(false);
        {
            let mut h = fixture.hardware.lock().unwrap();
            h.lease_bad_reply = malformed;
            if !malformed {
                h.lease_error_action = Some(0);
            }
        }
        let mut rpc = settings_session(&fixture);
        assert!(rpc.exchange(&[0x0a, 1, 0]).is_err());
        assert!(rpc.send_aacp(&[4, 0, 4, 0, 9]).is_err());
        drop(rpc);
        let h = fixture.hardware.lock().unwrap();
        assert_eq!(h.lease_calls, [(0, 0)]);
        assert!(h.raw_requests.is_empty());
    }
}

#[test]
fn settings_lease_raw_error_retains_cleanup_ownership_and_releases_on_drop() {
    for mode_cleanup in [false, true] {
        let fixture = Fixture::start(false);
        let mut rpc = settings_session(&fixture);
        fixture.hardware.lock().unwrap().raw_error = true;
        fixture.hardware.lock().unwrap().cancel_delay = 2;
        assert!(rpc.exchange(&[0x12, 1, 0, 8]).is_err());
        if mode_cleanup {
            rpc.send_aacp(&[4, 0, 4, 0, 9]).unwrap();
        }
        drop(rpc);
        let h = fixture.hardware.lock().unwrap();
        assert_eq!(h.raw_requests.len(), if mode_cleanup { 2 } else { 1 });
        assert_eq!(h.lease_calls.first(), Some(&(0, 0)));
        assert_eq!(h.lease_calls.last(), Some(&(2, 0x7654_3210)));
        assert!(h.lease.is_none());
    }
}

#[test]
fn settings_lease_generation_change_never_releases_or_writes_to_the_new_target() {
    let fixture = Fixture::start(false);
    let mut rpc = settings_session(&fixture);
    rpc.exchange(&[0x0a, 1, 0]).unwrap();
    fixture.ctx.state.lock().unwrap().dongle.generation += 1;
    {
        let mut h = fixture.hardware.lock().unwrap();
        h.generation += 1;
        h.lease = None; // Firmware drops leases with their connection generation.
    }
    assert!(rpc.exchange(&[0x12, 1, 0, 8]).is_err());
    drop(rpc);
    let h = fixture.hardware.lock().unwrap();
    assert_eq!(h.lease_calls, [(0, 0)]);
    assert_eq!(h.raw_requests.len(), 1);
}

#[test]
fn bounded_feature_cannot_commit_after_shutdown_started() {
    let f = Fixture::start(false);
    let mut rpc = settings_session(&f);
    let block = Arc::new(CommitBlock::default());
    f.hardware.lock().unwrap().stage_block = Some(block.clone());
    let command = std::thread::spawn(move || {
        rpc.feature_until(&[4, 1], Instant::now() + Duration::from_secs(2))
    });
    until(|| block.entered.load(Ordering::Acquire));
    f.ctx.shutting_down.store(true, Ordering::Release);
    block.release.store(true, Ordering::Release);
    assert!(command.join().unwrap().is_err());
    assert!(f.hardware.lock().unwrap().commits.is_empty());
}

#[test]
fn settings_lease_drop_can_release_during_shutdown_without_authorizing_other_commands() {
    let fixture = Fixture::start(false);
    let mut rpc = settings_session(&fixture);
    rpc.exchange(&[0x0a, 1, 0]).unwrap();
    fixture.ctx.shutting_down.store(true, Ordering::Release);
    assert!(!rpc.current());
    assert!(rpc.send_aacp(&[4, 0, 4, 0, 9]).is_err());
    drop(rpc);
    let h = fixture.hardware.lock().unwrap();
    assert_eq!(h.lease_calls.last(), Some(&(2, 0x7654_3210)));
    assert_eq!(h.raw_requests.len(), 1);
    assert!(h.lease.is_none());
}
