//! Hearing profiles and saved diagnostics over USB, isolated from the native session.
use crate::dongle_protocol::spec::{cached_slot, control::capability, feature, input_ownership, setting::gain_swipe};
use crate::{
    aap, accommodations_control, device_models,
    dongle_rpc::{Cached, Primary, Session},
    hardware_check, hardware_diagnostics, hearing, hearing_metadata, Ctx,
};
use ntpods_ipc::{Command, DongleHealthState, DongleState, Equalizer, Event, Snapshot};
#[path = "dongle_stems.rs"]
mod stems;
#[path = "dongle_case_finder.rs"]
mod case_finder;
#[path = "dongle_heart_rate.rs"]
mod heart_rate;
pub(super) use heart_rate::{heart_rate_live, renew_heart_rate, start_heart_rate, stop_heart_rate, take_heart_rate_stop};
pub(super) use case_finder::{case_stop_matches, owns_case, retain_finders};
pub(super) use stems::{take_stem_stop, StemAction, StemAssignments};
use std::collections::BTreeMap;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Target {
    session: u64,
    generation: u32,
    pair: u64,
}
impl Target {
    fn of(d: &DongleState) -> Self {
        Self {
            session: d.session,
            generation: d.generation,
            pair: d.pair_token,
        }
    }
    fn id(self) -> String {
        format!("dongle:{}:{}", self.session, self.generation)
    }
    fn matches(self, d: &DongleState) -> bool {
        self.session != 0 && d.present && !d.ambiguous && self == Self::of(d)
    }
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct FinderTarget {
    session: u64,
    pair: u64,
}
impl FinderTarget {
    fn of(d: &DongleState) -> Self {
        Self {
            session: d.session,
            pair: d.pair_token,
        }
    }
    fn id(self) -> String {
        format!("dongle-finder:{}:{}", self.session, self.pair)
    }
    fn matches(self, d: &DongleState) -> bool {
        self.session != 0 && self.pair != 0 && d.present && !d.ambiguous && self == Self::of(d)
    }
}
#[derive(Default)]
struct Finder {
    next: u64,
    selected: Option<(FinderTarget, u64)>,
    started: Option<(FinderTarget, u64)>,
    firmware_session: Option<u32>,
    case_lease: Option<(FinderTarget, u32)>,
    lid: case_finder::Lid,
}

impl Finder {
    fn needs_stop(&mut self, d: &DongleState) -> bool {
        self.selected = self.selected.filter(|(target, _)| target.matches(d));
        self.started = self.started.filter(|(target, _)| target.matches(d));
        self.started.is_some() && self.started != self.selected
    }
}
struct Job {
    target: Target,
    command: Command,
    epoch: u64,
}
struct Notice {
    target: Target,
    command: Command,
    error: String,
    at: Instant,
}
#[derive(Default)]
pub struct Controller {
    queued: Mutex<Option<Job>>,
    busy: AtomicBool,
    pub(super) initializing: AtomicBool,
    audio_read: Mutex<Option<Instant>>,
    ownership_due: AtomicBool,
    checking: AtomicBool,
    epoch: AtomicU64,
    finder: Mutex<Finder>,
    notices: Mutex<[Option<Notice>; 7]>,
    stem_lease: Mutex<Option<stems::Lease>>,
    heart_rate: Mutex<heart_rate::Control>,
}

fn lease_owner() -> Option<u32> {
    use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
    let mut bytes = [0; 4];
    let result = unsafe {
        BCryptGenRandom(std::ptr::null_mut(), bytes.as_mut_ptr(), 4, BCRYPT_USE_SYSTEM_PREFERRED_RNG)
    };
    let owner = u32::from_le_bytes(bytes);
    (result == 0 && owner != 0).then_some(owner)
}

pub fn busy(ctx: &Ctx) -> bool {
    ctx.dongle_health.busy.load(Ordering::Acquire)
        || ctx.dongle_health.checking.load(Ordering::Acquire)
}

// Feature 9 also covers a pending capture request. Basic status stays
// busy through playback recovery, even after the host releases the mic.
fn microphone_busy(d: &DongleState) -> bool {
    d.microphone_active || d.health.audio.as_ref().is_some_and(|audio| audio.microphone_active)
}

fn route_stream(d: &DongleState) -> Option<bool> {
    (d.present && !d.ambiguous && d.selected && d.pair_token != 0 && d.generation != 0
        && d.connected && d.controls_ready && !d.microphone_active
        && d.capabilities & capability::EXPLICIT_ROUTING_HANDOVER != 0
        && d.capabilities & capability::TYPED_FEATURES != 0)
        .then_some(d.streaming)
}

// The status thread only invalidates evidence. USB transactions stay on the health worker.
pub(super) fn observe_route(ctx: &Ctx, old: &DongleState, next: &mut DongleState) {
    ctx.dongle_health.finder.lock().unwrap().lid.observe(next);
    next.health.heart_rate_supported = heart_rate::observe(ctx, next, &next.health);
    let stream = route_stream(next);
    if Target::of(old) != Target::of(next) || route_stream(old) != stream
        || (stream == Some(true) && old.usb_playback != next.usb_playback)
    {
        next.health.audio_owned = None;
        ctx.dongle_health.ownership_due.store(true, Ordering::Release);
    }
}

pub(super) fn expire_audio(ctx: &Ctx, health: &mut DongleHealthState) {
    // The health worker can be inside a longer hearing-data exchange. The status
    // thread still publishes the board every 500 ms, even during that exchange.
    if health.audio.is_some() && ctx.dongle_health.audio_read.lock().unwrap()
        .is_none_or(|read| read.elapsed() >= Duration::from_secs(5))
    {
        health.audio = None;
    }
}

pub fn start_finder(ctx: &Ctx, device_id: &str) -> Option<u64> {
    let d = ctx.state.lock().unwrap().dongle.clone();
    let target = Target::of(&d);
    let finder = FinderTarget::of(&d);
    if !finder.matches(&d)
        || finder.id() != device_id
        || !d.selected
        || d.capabilities & capability::TYPED_FEATURES == 0
    {
        return None;
    }
    let mut search = ctx.dongle_health.finder.lock().unwrap();
    if search.selected.is_some() || busy(ctx) {
        return None;
    }
    let owner = search.next.wrapping_add(1).max(1);
    search.next = owner;
    search.selected = Some((finder, owner));
    drop(search);
    // Bud and case identification are independent. If the Pico knows only
    // the case, requesting a bud search now would fail and lose this view.
    if d.health.case_keep_awake_supported && !d.health.nearby_finder.available_identity {
        return Some(owner);
    }
    if enqueue(
        ctx,
        &Command::DongleHealth {
            session: target.session,
            generation: target.generation,
            command: Box::new(Command::StartNearbyFinder {
                device_id: device_id.into(),
            }),
        },
    ) {
        Some(owner)
    } else {
        stop_finder(ctx, device_id, owner);
        None
    }
}

pub fn stop_finder(ctx: &Ctx, device_id: &str, owner: u64) -> bool {
    let mut search = ctx.dongle_health.finder.lock().unwrap();
    if !search.selected.is_some_and(|(target, id)| id == owner && target.id() == device_id)
    {
        return false;
    }
    search.selected = None;
    true
}

pub(super) fn owns_finder(ctx: &Ctx, d: &DongleState) -> bool {
    let search = ctx.dongle_health.finder.lock().unwrap();
    search.firmware_session.is_some()
        && search.started.is_some_and(|(target, _)| target.matches(d))
}

// The Pico sees every USB tool as one client. Each successful Start assigns
// a distinct firmware session even when the board and AirPods stay connected.
pub(super) fn finder_reply(ctx: &Ctx, start: bool, bytes: &[u8]) -> bool {
    let observed = crate::dongle_features::finder_session(bytes);
    let mut search = ctx.dongle_health.finder.lock().unwrap();
    if search.started.is_none() {
        return false;
    }
    if start {
        search.firmware_session = observed;
    }
    if observed.is_some() && observed == search.firmware_session {
        return true;
    }
    if search.selected == search.started {
        search.selected = None;
    }
    search.started = None;
    search.firmware_session = None;
    false
}

// Only Commit can start or stop a search. A lost receipt or failed status
// read must never authorize a second Stop against another USB client's search.
pub(super) fn finder_commit(ctx: &Ctx, start: bool) -> Result<(), String> {
    let state = ctx.state.lock().unwrap();
    let d = &state.dongle;
    let mut search = ctx.dongle_health.finder.lock().unwrap();
    let shutdown = ctx.shutting_down.load(Ordering::Acquire);
    if start {
        if shutdown || !search.selected.is_some_and(|(target, _)| target.matches(d)) {
            return Err("The nearby-finder view has closed.".into());
        }
        search.started = search.selected;
        search.firmware_session = None;
    } else {
        if !search.started.is_some_and(|(target, _)| target.matches(d))
            || (!shutdown && search.started == search.selected)
        {
            return Err("The nearby-finder session changed.".into());
        }
        search.started = None;
        search.firmware_session = None;
    }
    Ok(())
}

fn result(ctx: &Ctx, command: &Command, error: Option<String>) {
    let (name, request_id) = match command {
        Command::ReadDongleReport { request_id } if error.is_some() => ("read_dongle_report", *request_id),
        Command::SetHearingAidMode { request_id, .. } => ("set_hearing_aid_mode", *request_id),
        Command::SetMediaAssist { request_id, .. } => ("set_media_assist", *request_id),
        Command::SetHearingAid { request_id, .. } | Command::EditDongleFitting { request_id, .. } =>
            ("set_hearing_aid", *request_id),
        Command::SetHeadphoneAccommodations { request_id, .. } => {
            ("set_headphone_accommodations", *request_id)
        }
        Command::StartHardwareCheck { request_id, .. } => ("start_hardware_check", *request_id),
        Command::CancelHardwareCheck { request_id, .. } => ("cancel_hardware_check", *request_id),
        _ => return,
    };
    ctx.send_event(&Event::CommandResult {
        command: name.into(),
        request_id,
        ok: error.is_none(),
        message: error.unwrap_or_default(),
    });
}

fn settings_available(d: &DongleState, health: &DongleHealthState) -> bool {
    const REQUIRED: u16 = capability::SETTINGS_TRANSPORT | capability::TYPED_FEATURES
        | capability::SETTINGS_WORKFLOW_LEASE;
    d.selected && d.connected && d.controls_ready && d.generation != 0 && d.pair_token != 0
        && d.capabilities & REQUIRED == REQUIRED && health.available
}

fn loud_sound_available(d: &DongleState, health: &DongleHealthState) -> bool {
    settings_available(d, health)
        // The Pico client verifies Pro 2 and Pro 3 only. Max 2 remains native-only.
        && matches!(health.model.as_str(), "A2931" | "A2699" | "A2698" | "A3047" | "A3048"
            | "A3049" | "A3063" | "A3064" | "A3065")
        && device_models::find(&health.model).is_some_and(|p| p.loud_sound_reduction)
}

fn loud_sound_permitted(d: &DongleState, pair_token: u64, on: Option<bool>) -> bool {
    pair_token == d.pair_token && loud_sound_available(d, &d.health)
        && on.is_none_or(|requested| d.health.loud_sound_reduction_writable
            && d.health.loud_sound_reduction == Some(!requested))
}

fn supported(command: &Command) -> bool {
    if let Some((id, _)) = setting(command) {
        return id != crate::dongle_protocol::spec::setting::en352_protection::ID
            || explicit_target(command).is_some();
    }
    is_settings(command)
        || matches!(
            command,
            Command::GetHearingAid
                | Command::DongleLoudSoundReduction { .. }
                | Command::GetTransparency
                | Command::SetTransparency { .. }
                | Command::GetHeadphoneAccommodations { .. }
                | Command::SetHeadphoneAccommodations { .. }
                | Command::SetHearingAid { .. }
                | Command::EditDongleFitting { .. }
                | Command::SetHearingAidMode { .. }
                | Command::SetMediaAssist { .. }
                | Command::GetHardwareDiagnostics
                | Command::GetHearingMetadata { .. }
                | Command::StartHardwareCheck { .. }
                | Command::CancelHardwareCheck { .. }
        )
}
fn setting(command: &Command) -> Option<(u8, u32)> {
    match command {
        Command::SetDeviceControl { id, value, .. } => Some((*id, *value)),
        Command::SetAnc { mode, .. } => Some((0x0d, u32::from(*mode))),
        Command::SetFeature { feature, on } => Some((
            *feature,
            crate::device_settings::toggle_value(*feature, *on),
        )),
        Command::SetControl { id, value } => Some((*id, u32::from(*value))),
        _ => None,
    }
}
fn is_settings(command: &Command) -> bool {
    setting(command).is_some()
        || matches!(
            command,
            Command::RefreshDeviceSettings
                | Command::SetDongleEq { .. }
                | Command::SetDongleAudioProfile { .. }
                | Command::SetDongleReconnectPolicy { .. }
                | Command::SetPlaybackMode { .. }
                | Command::SetPlaybackBitrate { .. }
                | Command::SetPlaybackGameMode { .. }
                | Command::GetDonglePerformance
                | Command::ReadDongleReport { .. }
                | Command::StartNearbyFinder { .. }
                | Command::StopNearbyFinder { .. }
        )
}
fn local_request(command: &Command) -> bool {
    matches!(
        command,
        Command::GetDonglePerformance
            | Command::SetDongleReconnectPolicy { .. }
            | Command::StartNearbyFinder { .. }
            | Command::StopNearbyFinder { .. }
    )
}
fn pending(state: &mut DongleHealthState, command: &Command, on: bool, error: Option<String>) {
    if is_settings(command) {
        state.device_settings_pending = on;
        if let Command::SetDongleEq { requested, .. } = command {
            if !on || error.is_none() {
                state.eq_pending = on.then_some(*requested);
            }
            state.device_settings_error = error;
            return;
        }
        if matches!(command, Command::ReadDongleReport { .. }) { return; }
        if matches!(command, Command::SetDongleReconnectPolicy { .. }) {
            state.reconnect_policy_error = error.is_some();
            return;
        }
        if error.is_some() {
            state.device_settings_error = error;
        }
        return;
    }
    match command {
        Command::DongleLoudSoundReduction { .. } => {
            state.loud_sound_reduction_pending = on;
            if !on && error.is_some() {
                state.loud_sound_reduction = None;
                state.loud_sound_reduction_writable = false;
            }
            state.loud_sound_reduction_error = error;
        }
        Command::GetTransparency | Command::SetTransparency { .. } => {
            state.transparency_pending = on;
            state.transparency_error = error;
        }
        Command::GetHeadphoneAccommodations { .. } | Command::SetHeadphoneAccommodations { .. } => {
            let view = state
                .headphone_accommodations
                .get_or_insert_with(Default::default);
            view.pending = on;
            if error.is_some()
                && matches!(command, Command::SetHeadphoneAccommodations { .. })
                && view.result != Some(ntpods_ipc::AccommodationsResult::Unconfirmed)
            {
                view.result = Some(ntpods_ipc::AccommodationsResult::NotSent);
            }
            view.error = error;
        }
        Command::GetHearingMetadata { .. } => {
            state.hearing_metadata_pending = on;
            state.hearing_metadata_error = error;
        }
        Command::GetHardwareDiagnostics | Command::StartHardwareCheck { .. } => {
            state.hardware_diagnostics_pending = on;
            state.hardware_diagnostics_error = error;
        }
        _ => {
            state.hearing_aid_pending = on;
            state.hearing_aid_error = error;
        }
    }
}
fn explicit_target(command: &Command) -> Option<&str> {
    match command {
        Command::SetDeviceControl {
            device_id: Some(device_id),
            ..
        }
        | Command::SetAnc {
            device_id: Some(device_id),
            ..
        }
        | Command::SetDongleEq { device_id, .. }
        | Command::GetHearingMetadata { device_id }
        | Command::GetHeadphoneAccommodations { device_id }
        | Command::SetHeadphoneAccommodations { device_id, .. }
        | Command::StartHardwareCheck { device_id, .. }
        | Command::CancelHardwareCheck { device_id, .. } => Some(device_id),
        _ => None,
    }
}

fn feature(command: &Command) -> usize {
    if is_settings(command) {
        return 3;
    }
    match command {
        Command::DongleLoudSoundReduction { .. } => 6,
        Command::GetTransparency | Command::SetTransparency { .. } => 5,
        Command::GetHeadphoneAccommodations { .. } | Command::SetHeadphoneAccommodations { .. } => {
            4
        }
        Command::GetHardwareDiagnostics | Command::StartHardwareCheck { .. } => 1,
        Command::GetHearingMetadata { .. } => 2,
        _ => 0,
    }
}
fn is_pending(state: &DongleHealthState, command: &Command) -> bool {
    match feature(command) {
        1 => state.hardware_diagnostics_pending,
        2 => state.hearing_metadata_pending,
        3 => state.device_settings_pending,
        4 => state
            .headphone_accommodations
            .as_ref()
            .is_some_and(|view| view.pending),
        5 => state.transparency_pending,
        6 => state.loud_sound_reduction_pending,
        _ => state.hearing_aid_pending,
    }
}

pub fn apply(ctx: &Ctx, command: &Command) -> bool {
    if !matches!(command, Command::DongleHealth { .. }) {
        return false;
    }
    // Finder start/stop must pass through the command pipe's per-client lease.
    if matches!(command, Command::DongleHealth { command, .. } if matches!(command.as_ref(), Command::StartNearbyFinder { .. } | Command::StopNearbyFinder { .. }))
    {
        return true;
    }
    enqueue(ctx, command);
    true
}

fn enqueue(ctx: &Ctx, command: &Command) -> bool {
    let Command::DongleHealth {
        session,
        generation,
        command,
    } = command
    else {
        return false;
    };
    // Reserve under the same state lock used by ordinary dongle controls.
    let mut state_guard = ctx.state.lock().unwrap();
    let d = &state_guard.dongle;
    let target = Target {
        session: *session,
        generation: *generation,
        pair: d.pair_token,
    };
    let error = if !supported(command) {
        Some("This command is not available through the dongle.")
    } else if !ctx.dongle.inventory_ready() || !target.matches(&d) || explicit_target(command).is_some_and(|id| id != target.id()) {
        Some("Dongle connection changed. Try your change again.")
    } else {
        None
    };
    if let Some(error) = error {
        drop(state_guard);
        result(ctx, command, Some(error.into()));
        return false;
    }
    if let Command::CancelHardwareCheck { request_id, .. } = command.as_ref() {
        let active = d
            .health
            .hardware_check
            .as_ref()
            .is_some_and(|job| job.request_id == *request_id && job.is_active());
        drop(state_guard);
        if active {
            ctx.dongle_health.epoch.fetch_add(1, Ordering::AcqRel);
            result(ctx, command, None);
        } else {
            result(
                ctx,
                command,
                Some("This hardware check is no longer waiting.".into()),
            );
        }
        return true;
    }
    let local = local_request(command);
    let error = if (!local && (!d.connected || !d.controls_ready))
        || d.capabilities & if local { 16 } else { 8 } == 0
    {
        Some("Connect the dongle's AirPods before reading device data.")
    } else if !local && microphone_busy(d) {
        Some("Stop recording and wait for microphone recovery before changing device data.")
    } else if matches!(command.as_ref(), Command::DongleLoudSoundReduction { pair_token, on }
        if !loud_sound_permitted(d, *pair_token, *on)) {
        Some("Read Loud Sound Reduction on the selected AirPods before changing it.")
    } else if d.pending {
        Some("Wait for the current dongle connection or control request to finish.")
    } else if d
        .health
        .hardware_check
        .as_ref()
        .is_some_and(|job| job.is_active())
    {
        Some("Wait for the hardware check to finish, or stop waiting first.")
    } else if ctx
        .dongle_health
        .busy
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        Some("Wait for the current dongle request to finish.")
    } else {
        None
    };
    let observed = Instant::now();
    if let Some(error) = error {
        drop(state_guard);
        result(ctx, command, Some(error.into()));
        ctx.dongle_health.notices.lock().unwrap()[feature(command)] = Some(Notice {
            target,
            command: *command.clone(),
            error: error.into(),
            at: observed,
        });
        let mut state = ctx.state.lock().unwrap();
        // A rejected second request must not clear the first request's spinner.
        if target.matches(&state.dongle) {
            let on = is_pending(&state.dongle.health, command);
            pending(&mut state.dongle.health, command, on, Some(error.into()));
        }
        drop(state);
        ctx.push_state();
        return false;
    }
    let job = Job {
        target,
        command: *command.clone(),
        epoch: ctx.dongle_health.epoch.load(Ordering::Acquire),
    };
    pending(&mut state_guard.dongle.health, command, true, None);
    *ctx.dongle_health.queued.lock().unwrap() = Some(job);
    drop(state_guard);
    ctx.push_state();
    true
}

// Capture the original authorization across the HID lock and staging. Check
// only before a write commits, so a failed preflight still permits cleanup.
pub(super) struct WriteGuard {
    target: Target,
    epoch: u64,
    deadline: Instant,
}
impl WriteGuard {
    pub(super) fn check(&self, ctx: &Ctx) -> Result<(), String> {
        Guard { ctx, target: self.target, epoch: self.epoch, deadline: self.deadline, local: false }.check()
    }
}

struct Guard<'a> {
    ctx: &'a Ctx,
    target: Target,
    epoch: u64,
    deadline: Instant,
    local: bool,
}
impl Guard<'_> {
    fn check(&self) -> Result<(), String> {
        let state = self.ctx.state.lock().unwrap();
        if self.ctx.dongle_health.initializing.load(Ordering::Acquire) && busy(self.ctx) {
            return Err("Background read interrupted.".into());
        }
        if self.local {
            return if self.ctx.shutting_down.load(Ordering::Acquire)
                || self.ctx.dongle_health.epoch.load(Ordering::Acquire) != self.epoch
                || Instant::now() >= self.deadline
                || !self.target.matches(&state.dongle)
                || state.dongle.pending
            {
                Err("Dongle request is no longer current.".into())
            } else {
                Ok(())
            };
        }
        request_gate(
            &state.dongle,
            self.target,
            self.ctx.shutting_down.load(Ordering::Acquire)
                || self.ctx.dongle_health.epoch.load(Ordering::Acquire) != self.epoch,
            Instant::now() >= self.deadline,
        )
    }
    fn settings_permission(
        &self,
        rpc: &Session,
        permitted: impl Fn(&DongleState) -> bool + Send + Sync + 'static,
    ) -> std::sync::Arc<dyn Fn() -> bool + Send + Sync> {
        let ctx = self.ctx.clone();
        let (target, epoch) = (self.target, self.epoch);
        let deadline = self.deadline.min(Instant::now() + Duration::from_secs(30));
        let peer = rpc.peer();
        let id = crate::dongle_protocol::paired_device_id(peer);
        std::sync::Arc::new(move || {
            let state = ctx.state.lock().unwrap();
            let d = &state.dongle;
            let cancelled = ctx.dongle_health.epoch.load(Ordering::Acquire) != epoch;
            !state.connected && request_gate(d, target, cancelled, Instant::now() >= deadline).is_ok()
                && peer != [0xff; 6] && id.is_some() && d.paired_device_id == id
                && permitted(d)
        })
    }

    fn exchange(&self, rpc: &mut Session, request: &[u8]) -> Result<Vec<u8>, String> {
        self.check()?;
        let response = rpc.exchange(request)?;
        self.check()?;
        Ok(response)
    }
    fn send(&self, rpc: &mut Session, packet: &[u8]) -> Result<(), String> {
        self.check()?;
        rpc.send_aacp(packet)?;
        self.check()
    }
}

fn request_gate(
    d: &DongleState,
    target: Target,
    cancelled: bool,
    timed_out: bool,
) -> Result<(), String> {
    if cancelled {
        Err("The dongle request was cancelled.".into())
    } else if timed_out {
        Err("The dongle settings request timed out; it was not retried.".into())
    } else if !target.matches(d) || !d.connected || !d.controls_ready {
        Err("Dongle connection changed. Try your change again.".into())
    } else if microphone_busy(d) {
        Err("Stop recording and wait for microphone recovery before changing device data.".into())
    } else if d.pending {
        Err("Wait for the current dongle connection or control request to finish.".into())
    } else {
        Ok(())
    }
}

struct Check {
    coordinator: hardware_check::Coordinator,
    session: u64,
    peer: [u8; 6],
    target: String,
    id: u64,
    epoch: u64,
    started: Instant,
    last_read: Instant,
}
enum ModeChange {
    HearingToggle,
    RequireReport(hearing::Mode),
}

#[derive(Default)]
struct Worker {
    target: Target,
    case_search: case_finder::Search,
    stem_session: Option<u32>,
    stem_poll: Option<Instant>,
    stem_probe: Option<Instant>,
    reconnect_policy_unsupported: bool,
    ear_transport_known: bool,
    audio_read: Option<Instant>,
    ownership_session: Option<u32>,
    ownership_streaming: bool,
    ownership_retry: Option<Instant>,
    health: DongleHealthState,
    modes: hearing::ModeCache,
    primary: Option<Primary>,
    sent_hearing: Option<hearing::ModePlan>,
    accommodations_edits: accommodations_control::Edits,
    mode_revisions: [Option<u32>; 3],
    cached_revisions: [Option<u32>; 3],
    mode_fences: [Option<u32>; 3],
    ears: Option<(Instant, u32)>,
    ear_actions: crate::dongle_features::Ears,
    paused: Option<(u64, crate::media::SelectedPause)>,
    settings: Snapshot,
    setting_reports: BTreeMap<u8, u32>,
    eq_revision: Option<u32>,
    setting_writes: crate::device_settings::PendingSettings,
    check: Option<Check>,
    finished: [Option<Instant>; 7],
    initial_reads: u8,
    initial_attempts: [u8; 6],
    initial_retry_at: [Option<Instant>; 6],
}
fn newer_revision(revision: u32, previous: u32) -> bool {
    matches!(revision.wrapping_sub(previous), 1..=0x7fff_ffff)
}

impl Worker {
    fn reject(&mut self, notice: Notice) {
        if self.target == notice.target
            && self.finished[feature(&notice.command)].is_none_or(|finished| notice.at > finished)
        {
            let on = is_pending(&self.health, &notice.command);
            pending(&mut self.health, &notice.command, on, Some(notice.error));
        }
    }
    fn select(&mut self, d: &DongleState) {
        let target = Target::of(d);
        if self.target != target {
            let mut health = DongleHealthState::default();
            if self.target.session == target.session && self.target.pair == d.pair_token {
                retain_finders(&mut health, &self.health);
            }
            let check = self
                .check
                .take()
                .filter(|check| {
                    check.session == target.session && d.present
                        && d.paired_device_id.as_ref().is_none_or(|id|
                            Some(id) == crate::dongle_protocol::paired_device_id(check.peer).as_ref())
                });
            let same_usb = self.target.session == target.session;
            *self = Self {
                target,
                ear_transport_known: same_usb && self.ear_transport_known,
                health: DongleHealthState {
                    firmware_auto_pause: same_usb && self.health.firmware_auto_pause,
                    ..health
                },
                check,
                ..Default::default()
            };
        }
    }
    fn publish(&self, ctx: &Ctx) {
        let mut state = ctx.state.lock().unwrap();
        if !self.target.matches(&state.dongle) {
            return;
        }
        let queued = ctx
            .dongle_health
            .queued
            .lock()
            .unwrap()
            .as_ref()
            .map(|job| (job.target, job.command.clone()));
        let mut health = self.health.clone();
        if ctx.dongle_health.ownership_due.load(Ordering::Acquire) {
            health.audio_owned = None;
        }
        if let Some((target, command)) = queued.filter(|(target, _)| *target == self.target) {
            let _ = target;
            pending(&mut health, &command, true, None);
        }
        *ctx.dongle_health.audio_read.lock().unwrap() = self.audio_read;
        expire_audio(ctx, &mut health);
        health.loud_sound_reduction_available = loud_sound_available(&state.dongle, &health);
        health.heart_rate_supported = heart_rate::observe(ctx, &state.dongle, &health);
        if state.dongle.health == health {
            return;
        }
        state.dongle.health = health;
        drop(state);
        ctx.push_state();
    }
    fn sync_modes(&mut self) {
        let mode = self.modes.state();
        if self.sent_hearing.as_ref().is_some_and(|sent| {
            hearing::mode_confirmed(sent, &self.modes)
                || sent.toggle_basis(&self.modes, self.mode_fences).is_none()
        }) {
            self.sent_hearing = None;
        }
        let requested = self.sent_hearing.as_ref().map(hearing::ModePlan::hearing_requested);
        if self.health.hearing_aid_enabled != mode.hearing_enabled
            || self.health.hearing_aid_enrolled != mode.hearing_enrolled
            || self.health.media_assist_enabled != mode.media_enabled
        {
            self.initial_reads &= !1;
            self.initial_attempts[0] = 0;
            self.initial_retry_at[0] = None;
        }
        if self.health.hearing_aid_enabled != mode.hearing_enabled
            || self.health.hearing_aid_enrolled != mode.hearing_enrolled
            || self.health.hearing_aid_requested != requested
        {
            self.health.hearing_aid_revision = self.health.hearing_aid_revision.wrapping_add(1);
        }
        if self.health.media_assist_enabled != mode.media_enabled {
            self.health.media_assist_revision = self.health.media_assist_revision.wrapping_add(1);
        }
        self.health.hearing_aid_enabled = mode.hearing_enabled;
        self.health.hearing_aid_requested = requested;
        self.health.hearing_aid_enrolled = mode.hearing_enrolled;
        self.health.media_assist_enabled = mode.media_enabled;
        self.health.media_assist_available =
            mode.pme_voice_enabled.is_some() && mode.pme_media_enabled.is_some();
        let report = self
            .modes
            .accommodations_report(
                self.target.pair,
                u64::from(self.mode_revisions[2].unwrap_or(0)),
            )
            .ok();
        let received = self
            .modes
            .accommodations_received(
                self.target.pair,
                u64::from(self.mode_revisions[2].unwrap_or(0)),
            )
            .ok();
        self.health.headphone_accommodations = Some(accommodations_control::project(
            self.health.headphone_accommodations.take(),
            self.target.pair,
            received.as_ref(),
            report.as_ref(),
        ));
        if mode.hearing_enabled == Some(true) || mode.assist_enabled == Some(true) {
            self.accommodations_edits.forget_source();
        }
        let owner = self.accommodations_owner();
        if let Some(view) = self.health.headphone_accommodations.as_mut() {
            self.accommodations_edits
                .project(Some(owner), report.as_ref(), view);
        }
    }
    fn accommodations_owner(&self) -> accommodations_control::Owner {
        accommodations_control::Owner {
            address: self.target.pair,
            connection: u64::from(self.target.generation),
            pme_reception: u64::from(self.mode_revisions[2].unwrap_or(0)),
        }
    }
    fn refresh_modes(&mut self, rpc: &mut Session) -> Result<(), String> {
        for slot in 2..=4 {
            self.observe_mode(slot, rpc.cached(slot)?);
        }
        self.sync_modes();
        Ok(())
    }
    fn observe_mode(&mut self, slot: u8, packet: Option<Cached>) {
        let prefix: &[u8] = match slot {
            2 => &[4, 0, 4, 0, 9, 0, 0x2c],
            3 => &[4, 0, 4, 0, 9, 0, 0x33],
            4 => &[4, 0, 4, 0, 0x53, 0],
            _ => return,
        };
        let index = usize::from(slot - 2);
        let packet = packet.filter(|p| p.revision != 0 && p.packet.starts_with(prefix));
        // A silent switch may remove the cached report. Keep its old revision
        // for the next toggle, and separately guard the real USB cache.
        let revision = packet.as_ref().map(|p| p.revision);
        if let Some(previous) = self.mode_fences[index] {
            if !revision.is_some_and(|r| newer_revision(r, previous)) {
                self.cached_revisions[index] = revision;
                self.modes.invalidate_report(slot);
                return;
            }
            self.mode_fences[index] = None;
        } else if let (Some(previous), Some(current)) = (self.mode_revisions[index], revision) {
            // A delayed report must not replace the confirmed value or its write guard.
            if !newer_revision(current, previous) {
                return;
            }
        }
        self.cached_revisions[index] = revision;
        self.mode_revisions[index] = revision.or(self.mode_revisions[index]);
        self.modes.observe(packet.as_ref().map_or(prefix, |p| p.packet.as_slice()));
    }
    fn refresh_hearing(&mut self, rpc: &mut Session) -> Result<(), String> {
        let packet = rpc.cached(1)?;
        self.case_search.can_identify = packet.as_ref()
            .is_some_and(|p| case_finder::complete_metadata(&p.packet));
        let metadata = packet.and_then(|packet| aap::parse_metadata(&packet.packet));
        self.observe_metadata(metadata);
        self.refresh_modes(rpc)
    }
    fn refresh(&mut self, rpc: &mut Session) -> Result<(), String> {
        self.health.available = false;
        self.refresh_hearing(rpc)?;
        self.refresh_ears(rpc)?;
        if rpc.extended() {
            self.refresh_settings(rpc)?;
        }
        // An older dongle can support scalar settings without an EQ slot.
        let eq = if rpc.extended() && device_models::equalizer(&self.settings) {
            rpc.cached(cached_slot::EQUALIZER).ok().flatten()
        } else {
            None
        };
        self.observe_eq(eq);
        self.health.available = true;
        Ok(())
    }
    fn refresh_ears(&mut self, rpc: &mut Session) -> Result<(), String> {
        let before_read = Instant::now();
        let ears = rpc.cached(5)?;
        self.ears = ears.as_ref().map(|value| (before_read, value.age_ms));
        self.health.earbuds_in_case = ears
            .and_then(|value| aap::parse_ear_detection(&value.packet))
            .and_then(|(left, right)| crate::diagnostic_controls::in_case([left, right]));
        Ok(())
    }
    fn observe_metadata(&mut self, metadata: Option<(String, String, String)>) {
        let (model, firmware, _) = metadata.unwrap_or_default();
        if self.health.model != model || self.health.firmware != firmware {
            self.sent_hearing = None;
            self.health.hearing_aid_requested = None;
            self.health.hearing_boost_requested = None;
            self.stem_session = None;
            self.stem_probe = None;
            self.health.stem_shortcuts_available = false;
            self.accommodations_edits.clear();
            self.health.transparency = None;
            self.initial_reads = 0;
            self.initial_attempts = [0; 6];
            self.initial_retry_at = [None; 6];
            self.health.hearing_aid_settings = None;
            self.health.hearing_aid_editable = false;
            self.health.loud_sound_reduction = None;
            self.health.loud_sound_reduction_writable = false;
            self.health.loud_sound_reduction_error = None;
            self.health.hearing_metadata = None;
            self.health.hardware_diagnostics = None;
            self.setting_writes.reset(&mut self.settings);
            self.setting_reports.clear();
            self.eq_revision = None;
            self.health.eq = None;
            self.sync_settings();
        }
        self.health.model = model;
        self.health.firmware = firmware;
        self.settings.model = self.health.model.clone();
        self.settings.firmware = self.health.firmware.clone();
        self.settings.connected = true;
        self.settings.link_stale = false;
    }
    fn observe_eq(&mut self, packet: Option<Cached>) {
        let report = packet.and_then(|p| aap::parse_eq(&p.packet).map(|eq| (p.revision, eq)));
        let Some((revision, eq)) = report.filter(|_| device_models::equalizer(&self.settings)) else {
            self.health.eq = None;
            return;
        };
        if self.eq_revision.is_none_or(|old| newer_revision(revision, old)) {
            self.eq_revision = Some(revision);
            self.health.eq = Some(eq);
        } else if self.eq_revision != Some(revision) || self.health.eq != Some(eq) {
            // A missing report or an uncertain write needs a fresh reception.
            self.health.eq = None;
        }
    }

    fn write_eq(
        &mut self,
        rpc: &mut Session,
        guard: &Guard<'_>,
        expected: Equalizer,
        requested: Equalizer,
        pair_token: u64,
    ) -> Result<(), String> {
        let revision = self.eq_revision.ok_or("Read EQ before changing it.")?;
        if !self.health.available || self.health.eq != Some(expected)
            || !crate::device_settings::valid_equalizer(requested)
            || pair_token == 0 || pair_token != self.target.pair
        {
            return Err("Read the current AirPods EQ before changing it.".into());
        }
        let allowed = guard.settings_permission(rpc, move |d| {
            d.pair_token == pair_token && settings_available(d, &d.health)
                && d.health.eq == Some(expected)
        });
        let (model, firmware) = (self.health.model.clone(), self.health.firmware.clone());
        rpc.guarded_settings(allowed, &model, &firmware, |rpc| {
            // As in the Pico client, check the leased baseline again for intervening phone edits.
            for _ in 0..2 {
                self.observe_eq(rpc.cached(cached_slot::EQUALIZER)?);
                if self.eq_revision != Some(revision) || self.health.eq != Some(expected) {
                    return Err("EQ changed. Check the current values and try again.".into());
                }
            }
            if requested == expected {
                return Ok(());
            }
            self.health.eq = None;
            guard.send(rpc, &aap::eq_command(requested))?;
            let deadline = Instant::now() + Duration::from_secs(8);
            while Instant::now() < deadline {
                self.observe_eq(rpc.cached(cached_slot::EQUALIZER)?);
                if let Some(eq) = self.health.eq {
                    return if eq == requested {
                        Ok(())
                    } else {
                        Err("The AirPods reported different EQ values.".into())
                    };
                }
                thread::sleep(Duration::from_millis(100));
            }
            Err("The AirPods did not confirm the EQ change.".into())
        })
    }
    fn sync_settings(&mut self) {
        self.health.device_controls = self.settings.device_controls.clone();
        self.health.device_controls_requested = self.settings.device_controls_requested.clone();
        self.health.device_controls_pending = self.settings.device_controls_pending.clone();
        self.health.device_settings_error = self.settings.device_settings_error.clone();
        self.health.allow_off_requested = self.settings.allow_off_requested;
        self.health.adaptive_strength_requested = self.settings.adaptive_strength_requested;
        self.health.anc_unconfirmed = self.settings.anc_unconfirmed;
    }
    fn expire_settings(&mut self, now: Instant) {
        if self.setting_writes.expire(&mut self.settings, now) {
            self.sync_settings();
        }
    }
    fn observe_settings(&mut self, records: BTreeMap<u8, crate::dongle_features::Setting>) {
        use crate::dongle_protocol::spec::setting::en352_protection;
        for id in [gain_swipe::ID, en352_protection::ID] {
            if !records.contains_key(&id) {
                self.settings.device_controls_requested.remove(&id);
            }
        }
        self.settings
            .device_controls
            .retain(|id, _| records.contains_key(id));
        // An omitted setting loses its value, but its revision still rules out replays.
        for (id, record) in records {
            if self.setting_reports.get(&id).is_none_or(|old| newer_revision(record.revision, *old)) {
                self.setting_reports.insert(id, record.revision);
                self.setting_writes
                    .confirm_control(&mut self.settings, id, record.value);
            }
        }
        self.sync_settings();
    }
    fn refresh_settings(&mut self, rpc: &mut Session) -> Result<(), String> {
        use crate::dongle_protocol::spec::settings_snapshot::EXTENDED_SELECTOR;
        use crate::dongle_rpc::{MALFORMED_FEATURE, UNSUPPORTED_FEATURE};
        // The one-byte legacy request deliberately omits Gain Swipe and EN 352.
        // Only fall back when older boards reject the selector itself.
        let bytes = match rpc.feature(&[feature::READ_SETTINGS_SNAPSHOT, EXTENDED_SELECTOR]) {
            Err(error) if error == UNSUPPORTED_FEATURE || error == MALFORMED_FEATURE => {
                rpc.feature(&[feature::READ_SETTINGS_SNAPSHOT])?
            }
            other => other?,
        };
        let records = crate::dongle_features::settings(&bytes)?;
        self.observe_settings(records);
        Ok(())
    }
    fn refresh_audio(&mut self, rpc: &mut Session) -> Result<(), String> {
        self.health.audio = None;
        self.health.audio = Some(crate::dongle_features::audio(
            &rpc.feature(&[feature::READ_AUDIO_PROFILE])?,
        )?);
        self.audio_read = Some(Instant::now());
        Ok(())
    }
    fn poll_ownership(&mut self, ctx: &Ctx) {
        let due = &ctx.dongle_health.ownership_due;
        if !due.load(Ordering::Acquire) && self.ownership_retry.is_none_or(|t| t > Instant::now()) {
            return;
        }
        let (fresh, stopped) = {
            let state = ctx.state.lock().unwrap();
            let d = &state.dongle;
            if !self.target.matches(d) || d.pending || busy(ctx) || !ctx.dongle.inventory_ready() {
                return;
            }
            let fresh = due.swap(false, Ordering::AcqRel);
            self.health.audio_owned = None;
            self.ownership_retry = None;
            let Some(streaming) = route_stream(d) else {
                self.ownership_streaming = false;
                return;
            };
            // A retained stream can outlive a phone relay. Wait for a new profile before reporting it again.
            if fresh && streaming && !d.usb_playback {
                self.health.audio.take_if(|audio| audio.input == input_ownership::PHONE);
            }
            let stopped = self.ownership_streaming && !streaming;
            self.ownership_streaming = streaming;
            (fresh, stopped)
        };
        // A stream edge can precede the AirPods' answer. Allow one follow-up, never a polling loop.
        let reply = Session::open_local(ctx.clone(), self.target.session, self.target.generation)
            .ok().and_then(|mut rpc| {
                if busy(ctx) || due.load(Ordering::Acquire) || ctx.state.lock().unwrap().dongle.pending {
                    return None;
                }
                let deadline = Instant::now() + Duration::from_millis(100);
                let bytes = rpc.feature_until(&[feature::READ_ROUTING_STATUS], deadline).ok()?;
                if !rpc.current() || due.load(Ordering::Acquire) { return None; }
                crate::dongle_features::audio_owner(&bytes, rpc.peer())
            });
        self.record_ownership(fresh, stopped, reply);
        self.publish(ctx);
    }

    fn record_ownership(&mut self, fresh: bool, stopped: bool, reply: Option<(u32, bool)>) {
        if let (Some(previous), Some((current, _))) = (self.ownership_session, reply) {
            if previous != current {
                self.invalidate_hearing();
            }
        }
        let owned = reply.and_then(|(session, owned)|
            (*self.ownership_session.get_or_insert(session) == session).then_some(owned));
        // Start and Suspend can both precede the matching ownership update.
        // Hold a conflicting Start reply so the island doesn't announce a false handoff.
        let starting = fresh && self.ownership_streaming && owned == Some(false);
        self.health.audio_owned = if starting { None } else { owned };
        if fresh && (owned.is_none() || starting || (stopped && owned == Some(true))) {
            self.ownership_retry = Some(Instant::now() + Duration::from_millis(500));
        }
    }
    fn probe_ear_transport(&mut self, rpc: &mut Session) {
        if self.ear_transport_known {
            return;
        }
        // Firmware 0.1.65 added USB media keys. The version query arrived
        // in 0.1.67, so unversioned boards retain the legacy host policy.
        self.health.firmware_auto_pause = match rpc.firmware_version() {
            Ok(v) => (v.major, v.minor, v.patch) >= (0, 1, 65),
            Err(error) if error == crate::dongle_rpc::UNSUPPORTED_FEATURE => false,
            Err(_) => return,
        };
        self.ear_transport_known = true;
    }
    fn probe_reconnect_policy(&mut self, rpc: &mut Session) {
        if self.reconnect_policy_unsupported {
            return;
        }
        match rpc.feature(&[feature::RECONNECT_POLICY]) {
            Ok(bytes) => {
                if let Ok(automatic) = crate::dongle_features::reconnect_policy(&bytes) {
                    self.health.reconnect_automatically = Some(automatic);
                }
            }
            Err(error) => {
                if error == crate::dongle_rpc::UNSUPPORTED_FEATURE {
                    self.reconnect_policy_unsupported = true;
                    self.health.reconnect_automatically = None;
                }
            }
        }
    }
    fn refresh_nearby(&mut self, rpc: &mut Session) -> Result<(), String> {
        let revision = self.health.nearby_finder.revision.wrapping_add(1);
        self.health.nearby_finder = rpc.read_finder(revision)?;
        Ok(())
    }
    fn poll_nearby(&mut self, ctx: &Ctx, rpc: &mut Session) {
        let (owned, waiting) = {
            let search = ctx.dongle_health.finder.lock().unwrap();
            let selected = search.selected.is_some_and(|(target, _)| {
                target.session == self.target.session && target.pair == self.target.pair
            });
            (selected && search.selected == search.started, selected && search.started.is_none())
        };
        // Probe identity availability before the first search. Once a view closes,
        // an uncertain Stop must expire rather than being renewed by background polling.
        if owned || waiting
            || (!self.health.nearby_finder.available_identity && !self.health.nearby_finder.active)
        {
            // A control reconnect can discard a queued Start while the same
            // pair still owns the view. Never retry a Start that reached Commit.
            if self.refresh_nearby(rpc).is_ok() && waiting && !busy(ctx)
                && self.health.nearby_finder.available_identity
            {
                let _ = self.start_nearby(rpc);
            }
        }
    }
    fn start_nearby(&mut self, rpc: &mut Session) -> Result<(), String> {
        let revision = self.health.nearby_finder.revision.wrapping_add(1);
        self.health.nearby_finder = crate::dongle_features::nearby(
            &rpc.feature(&[feature::START_NEARBY_FINDER])?,
            revision,
        )?;
        Ok(())
    }
    fn audio_profile(
        &mut self,
        rpc: &mut Session,
        ctx: &Ctx,
        request: &[u8; 7],
    ) -> Result<(), String> {
        let outcome = rpc
            .feature(request)
            .and_then(|bytes| crate::dongle_features::audio(&bytes));
        self.health.audio = Some(match outcome {
            Ok(state) => state,
            Err(original) => {
                // A profile can restart AACP before its receipt is read. Query the same pair;
                // never replay the uncertain write or confuse a saved policy with ready audio.
                let deadline = Instant::now() + Duration::from_secs(2);
                loop {
                    let d = ctx.state.lock().unwrap().dongle.clone();
                    if d.session != self.target.session
                        || d.pair_token != self.target.pair
                        || !d.present
                        || d.ambiguous
                        || ctx.shutting_down.load(Ordering::Acquire)
                    {
                        return Err(original);
                    }
                    if let Ok(mut current) =
                        Session::open_local(ctx.clone(), d.session, d.generation)
                    {
                        if let Ok(state) = current
                            .feature(&[feature::READ_AUDIO_PROFILE])
                            .and_then(|bytes| crate::dongle_features::audio(&bytes))
                        {
                            if profile_matches(request, &state) {
                                break state;
                            }
                        }
                    }
                    if Instant::now() >= deadline {
                        return Err(original);
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
        });
        self.audio_read = Some(Instant::now());
        Ok(())
    }
    fn run_feature(
        &mut self,
        rpc: &mut Session,
        guard: &Guard<'_>,
        command: &Command,
    ) -> Result<(), String> {
        guard.check()?;
        if !rpc.extended() {
            return Err("Update the dongle firmware to use this control.".into());
        }
        let profile = |codec, variable, bitrate| {
            crate::dongle_features::audio_request(codec, variable, bitrate)
        };
        let request = match command {
            Command::SetDongleAudioProfile {
                codec,
                variable,
                bitrate,
            } => Some(profile(*codec, *variable, *bitrate)?),
            Command::SetPlaybackMode { mode } => Some(match mode {
                ntpods_ipc::PlaybackMode::Aac => profile(2, false, 220000)?,
                ntpods_ipc::PlaybackMode::AacEld => profile(3, false, 256000)?,
                ntpods_ipc::PlaybackMode::Windows => profile(0, false, 0)?,
            }),
            Command::SetPlaybackBitrate {
                mode,
                best_effort,
                kbps,
                variable,
            } => {
                self.refresh_audio(rpc)?;
                self.publish(guard.ctx);
                let codec = match mode {
                    ntpods_ipc::PlaybackMode::Aac => 2,
                    ntpods_ipc::PlaybackMode::AacEld => 3,
                    _ => return Err("Choose AAC or AAC-ELD before changing bitrate.".into()),
                };
                if self
                    .health
                    .audio
                    .as_ref()
                    .is_none_or(|audio| audio.codec != codec)
                {
                    return Err("The active codec changed. Try your change again.".into());
                }
                let bitrate = if *best_effort {
                    if codec == 2 {
                        220000
                    } else {
                        256000
                    }
                } else {
                    kbps.checked_mul(1000).ok_or("Unsupported bitrate.")?
                };
                Some(profile(codec, *variable, bitrate)?)
            }
            _ => None,
        };
        if let Some(request) = request {
            let d = guard.ctx.state.lock().unwrap().dongle.clone();
            if d.usb_playback || d.streaming || microphone_busy(&d) || d.phone_connected {
                return Err("Pause playback and stop recording or calls before changing the output profile.".into());
            }
            return self.audio_profile(rpc, guard.ctx, &request);
        }
        match command {
            Command::SetDongleReconnectPolicy { automatic } => {
                let d = guard.ctx.state.lock().unwrap().dongle.clone();
                if d.usb_playback || d.streaming || microphone_busy(&d) || d.phone_connected {
                    return Err("Stop playback, recording and phone audio before changing automatic connection.".into());
                }
                crate::dongle_features::set_reconnect_policy(
                    &mut self.health.reconnect_automatically,
                    *automatic,
                    |payload| {
                        guard.check()?;
                        rpc.feature(payload)
                    },
                )?;
            }
            Command::SetPlaybackGameMode { enabled } => {
                let reply = rpc.feature(&[feature::SET_GAME_MODE, u8::from(*enabled)])
                    .and_then(|bytes| crate::dongle_features::audio(&bytes));
                match reply {
                    Ok(audio) if audio.game_mode_requested == *enabled => {
                        self.health.audio = Some(audio);
                        self.audio_read = Some(Instant::now());
                    }
                    other => {
                        // A lost USB reply can follow an accepted change. Read the
                        // current intent on this same connection without toggling again.
                        let error = other.err().unwrap_or_else(|| "Game Mode did not match the request.".into());
                        guard.check()?;
                        if self.refresh_audio(rpc).is_err()
                            || !self.health.audio.as_ref().is_some_and(|v| v.game_mode_requested == *enabled)
                        {
                            return Err(error);
                        }
                    }
                }
                self.health
                    .device_settings_error
                    .clone_from(&self.settings.device_settings_error);
            }
            Command::GetDonglePerformance => {
                self.health.motion_status = None;
                self.health.performance = Some(crate::dongle_features::performance(
                    &rpc.feature(&[feature::READ_PERFORMANCE])?,
                )?);
                // Optional on older Pico firmware. A failed motion read cannot invalidate playback counts.
                self.health.motion_status = rpc.feature(&[crate::dongle_reports::MOTION_FEATURE]).ok()
                    .and_then(|bytes| crate::dongle_features::motion(&bytes));
            }
            Command::ReadDongleReport { request_id } => {
                let deadline = Instant::now() + Duration::from_secs(20);
                let report = crate::dongle_reports::collect(rpc.peer(), self.target.generation, |request| {
                    if request[1] == 5 {
                        return rpc.feature_until(request, Instant::now() + Duration::from_millis(500));
                    }
                    guard.check()?;
                    {
                        let s = guard.ctx.state.lock().unwrap();
                        let d = &s.dongle;
                        if !d.selected || !d.connected || !d.controls_ready || d.usb_playback || d.streaming
                            || microphone_busy(d) || d.phone_connected || Instant::now() >= deadline {
                            return Err("The AirPods report needs an idle, connected dongle.".into());
                        }
                    }
                    rpc.feature_until(request, deadline)
                })?;
                guard.check()?;
                if !rpc.current() {
                    return Err("Dongle connection changed.".into());
                }
                guard.ctx.send_event(&Event::DongleReport {
                    request_id: *request_id, session: self.target.session,
                    generation: self.target.generation, report,
                });
            }
            Command::StartNearbyFinder { .. } => self.start_nearby(rpc)?,
            Command::StopNearbyFinder { .. } => {
                if !rpc.feature(&[feature::STOP_NEARBY_FINDER])?.is_empty() {
                    return Err("Unsupported finder response.".into());
                }
                self.refresh_nearby(rpc)?;
            }
            _ => return Err("Unsupported dongle feature.".into()),
        }
        Ok(())
    }
    // The preflight refresh can discover a stem press or another host's edit.
    // Don't replay an old selection or overwrite the other half of a shared control.
    fn setting_basis(&self, id: u8) -> Option<u32> {
        let basis = match id {
            0x0D | 0x2E => 0x0D,
            0x16 | 0x1A | 0x37 => id,
            _ => return None,
        };
        let raw = self.settings.device_controls.get(&basis)?;
        crate::device_settings::current_control_value(basis, *raw)
    }

    fn write_setting(
        &mut self,
        rpc: &mut Session,
        guard: &Guard<'_>,
        id: u8,
        value: u32,
    ) -> Result<(), String> {
        guard.check()?;
        if !rpc.extended() || !device_models::control(&self.settings, id, value) {
            return Err("This setting is not available on the dongle's reported AirPods.".into());
        }
        let choice = device_models::unreported_choice(&self.settings, id, value);
        let token = self
            .setting_writes
            .begin_control(&mut self.settings, id, value, choice);
        self.sync_settings();
        self.publish(guard.ctx);
        let request = crate::dongle_features::setting_request(id, value)?;
        let sent = rpc.feature(&request).and_then(|reply| {
            if reply.is_empty() {
                Ok(())
            } else {
                Err("Unsupported setting acknowledgement.".into())
            }
        });
        self.setting_writes
            .finish_control(&mut self.settings, id, value, token, sent.is_ok());
        self.sync_settings();
        sent?;
        self.refresh_settings(rpc)
    }
    fn poll_ears(&mut self, ctx: &Ctx, rpc: &mut Session) -> Result<(), String> {
        let packet = rpc.cached(5)?;
        let action = self.ear_actions.observe(packet.as_ref());
        if action.is_err() {
            self.paused = None;
            return Ok(());
        }
        // A paused PC is USB-idle; phone ownership can change between audio refreshes.
        if self.paused.is_some() {
            self.health.audio = None;
            if !rpc.extended() || self.refresh_audio(rpc).is_err() || !rpc.current()
                || self.health.audio.as_ref().is_some_and(|audio| audio.microphone_active)
            {
                self.paused = None;
                return Ok(());
            }
        }
        let d = ctx.state.lock().unwrap().dongle.clone();
        let native = ctx.state.lock().unwrap().connected;
        let route = !native
            && self.target.matches(&d)
            && d.connected
            && d.controls_ready
            && self
                .health
                .audio
                .as_ref()
                .is_none_or(|audio| audio.input != input_ownership::PHONE)
            && (d.usb_playback || self.paused.is_some())
            && !microphone_busy(&d);
        let policy = ctx.auto_pause.lock().unwrap();
        let Some(permission) = policy.permission(route) else {
            self.paused = None;
            return Ok(());
        };
        match action.unwrap() {
            Some(crate::dongle_features::EarAction::Pause)
                if self.paused.is_none() && d.usb_playback =>
            {
                self.paused = d.serial.map(|serial| {
                    (permission, crate::media::SelectedPause::start_dongle(serial))
                });
            }
            Some(crate::dongle_features::EarAction::Resume) => {
                if let Some((recorded, mut paused)) = self.paused.take() {
                    if recorded == permission {
                        let current = ctx.clone();
                        let target = self.target;
                        let routing = d.capabilities & capability::EXPLICIT_ROUTING_HANDOVER != 0;
                        let control_session = self.ownership_session;
                        paused.resume(move || {
                            let owns_audio =
                                Session::open(current.clone(), target.session, target.generation)
                                    .and_then(|mut rpc| {
                                        if !rpc.extended() {
                                            return Err(
                                                "Dongle audio ownership is unavailable.".into()
                                            );
                                        }
                                        let audio = crate::dongle_features::audio(
                                            &rpc.feature(&[feature::READ_AUDIO_PROFILE])?,
                                        )?;
                                        if audio.input == input_ownership::PHONE || audio.microphone_active {
                                            return Ok(false);
                                        }
                                        // Idle input also occurs after a direct handoff to another host.
                                        if routing {
                                            let bytes = rpc.feature_until(&[feature::READ_ROUTING_STATUS],
                                                Instant::now() + Duration::from_millis(100))?;
                                            let owner = crate::dongle_features::audio_owner(&bytes, rpc.peer());
                                            if !matches!(owner, Some((session, true))
                                                if control_session.is_none_or(|expected| expected == session)) {
                                                return Ok(false);
                                            }
                                        }
                                        Ok(rpc.current())
                                    })
                                    .unwrap_or(false);
                            let state = current.state.lock().unwrap();
                            let valid = owns_audio
                                && !state.connected
                                && target.matches(&state.dongle)
                                && state.dongle.selected
                                && state.dongle.connected
                                && state.dongle.controls_ready
                                && !state.dongle.pending
                                && !microphone_busy(&state.dongle)
                                && !current.shutting_down.load(Ordering::Acquire);
                            drop(state);
                            current.auto_pause.lock().unwrap().permission(valid) == Some(recorded)
                        });
                        // The ticket must remain alive until its asynchronous resume finishes.
                        self.paused = Some((recorded, paused));
                    }
                }
            }
            _ => (),
        }
        if self.paused.as_ref().is_some_and(|(_, ticket)| {
            matches!(
                ticket.poll(),
                Some(
                    crate::media::PauseReceipt::Quiet
                        | crate::media::PauseReceipt::Failed
                        | crate::media::PauseReceipt::Resumed(_)
                )
            )
        }) {
            self.paused = None;
        }
        Ok(())
    }
    fn check_active(&self) -> bool {
        self.check
            .as_ref()
            .is_some_and(|check| check.coordinator.is_active())
    }
    fn hearing_supported(&self) -> bool {
        device_models::find(&self.health.model).is_some_and(|profile| profile.hearing_aid)
    }

    fn invalidate_hearing(&mut self) {
        self.sent_hearing = None;
        self.health.hearing_aid_requested = None;
        self.health.hearing_boost_requested = None;
        self.health.hearing_aid_editable = false;
        self.health.hearing_aid_settings = None;
        self.health.transparency = None;
        self.accommodations_edits.clear();
        self.health.headphone_accommodations = None;
        self.settings.device_controls_requested.remove(&gain_swipe::ID);
        self.health.device_controls_requested.remove(&gain_swipe::ID);
        for index in [0, 5] {
            self.initial_reads &= !(1 << index);
            self.initial_attempts[index] = 0;
            self.initial_retry_at[index] = None;
        }
    }

    fn publish_fitting(&mut self, settings: ntpods_ipc::HearingAidSettings, editable: bool) {
        if self.health.hearing_aid_settings != Some(settings) {
            self.health.hearing_boost_requested = None;
        }
        self.health.hearing_aid_settings = Some(settings);
        self.health.hearing_aid_editable = editable && self.fitting_mode_known();
    }

    fn fitting_mode_known(&self) -> bool {
        let mode = self.modes.state();
        mode.hearing_enrolled == Some(true)
            && ((mode.hearing_enabled.is_some() && mode.media_enabled.is_some())
                || self.sent_hearing.as_ref().is_some_and(|sent| {
                    sent.toggle_basis(&self.modes, self.mode_fences).is_some()
                }))
    }

    fn transparency_supported(&self) -> bool {
        device_models::find(&self.health.model).is_some_and(|profile| profile.custom_transparency)
    }

    fn next_initial_read(&self, d: &DongleState) -> Option<Command> {
        if !self.target.matches(d)
            || !d.selected
            || !d.connected
            || !d.controls_ready
            || d.pending
            || microphone_busy(d)
            || d.capabilities & 8 == 0
            || self.check_active()
            || !self.health.available
        {
            return None;
        }
        [
            Command::GetHearingAid,
            Command::GetHardwareDiagnostics,
            Command::GetHearingMetadata {
                device_id: self.target.id(),
            },
            Command::GetTransparency,
        ]
        .into_iter()
        .find(|command| {
            let index = feature(command);
            // Reading the stored fitting cannot confirm a silent mode write.
            // Wait for the corresponding mode reports before refreshing it.
            if index == 0 && self.mode_fences.iter().any(Option::is_some) {
                return false;
            }
            (if index == 5 {
                self.transparency_supported()
            } else {
                self.hearing_supported()
            }) && self.initial_reads & (1 << index) == 0
                && self.initial_attempts[index] < 3
                && self.initial_retry_at[index].is_none_or(|at| Instant::now() >= at)
        })
    }

    fn initial_read_finished(&mut self, command: &Command, succeeded: bool, now: Instant) {
        let index = feature(command);
        if succeeded {
            self.initial_reads |= 1 << index;
        } else {
            self.initial_attempts[index] = self.initial_attempts[index].saturating_add(1);
            self.initial_retry_at[index] =
                Some(now + Duration::from_secs(1 << self.initial_attempts[index].min(3)));
        }
    }

    fn initialize_read(&mut self, ctx: &Ctx, d: &DongleState) {
        let Some(command) = self.next_initial_read(d) else {
            return;
        };
        {
            // Foreground requests reserve the next turn while this read finishes.
            // Check both queues under the same lock used to admit those requests.
            let state = ctx.state.lock().unwrap();
            if busy(ctx) || state.dongle.pending || !self.target.matches(&state.dongle) {
                return;
            }
            ctx.dongle_health.initializing.store(true, Ordering::Release);
        }
        let guard = Guard {
            ctx,
            target: self.target,
            epoch: ctx.dongle_health.epoch.load(Ordering::Acquire),
            deadline: Instant::now() + Duration::from_secs(8),
            local: false,
        };
        let result = guard
            .check()
            .and_then(|_| Session::open(ctx.clone(), self.target.session, self.target.generation))
            .and_then(|mut rpc| {
                guard.check()?;
                // Automatic initialization only reads existing device data.
                pending(&mut self.health, &command, true, None);
                self.run(&mut rpc, &guard, &command)
            });
        // A foreground request or microphone transition can interrupt a healthy read.
        if result.is_err() && (busy(ctx) || {
            let state = ctx.state.lock().unwrap();
            state.dongle.pending || microphone_busy(&state.dongle)
        }) {
            pending(&mut self.health, &command, false, None);
        } else {
            self.initial_read_finished(&command, result.is_ok(), Instant::now());
            pending(&mut self.health, &command, false, result.err());
        }
        ctx.dongle_health.initializing.store(false, Ordering::Release);
    }

    fn accommodations(
        &mut self,
        rpc: &mut Session,
        guard: &Guard<'_>,
        command: &Command,
    ) -> Result<(), String> {
        guard.check()?;
        let Command::SetHeadphoneAccommodations {
            session,
            revision,
            edit_version,
            phone,
            media,
            preset,
            audiogram,
            ..
        } = command
        else {
            self.modes.accommodations_received(
                self.target.pair,
                u64::from(self.mode_revisions[2].unwrap_or(0)),
            )?;
            return Ok(());
        };
        if *audiogram && self.modes.state().hearing_enrolled != Some(true) {
            return Err("A saved, enrolled hearing profile is required for Audiogram.".into());
        }
        let original = self.modes.accommodations_report(
            self.target.pair,
            u64::from(self.mode_revisions[2].unwrap_or(0)),
        )?;
        if *session != original.session() || *revision != original.revision() {
            return Err("Headphone Accommodations changed. Try your change again.".into());
        }
        let owner = self.accommodations_owner();
        let edit = self.accommodations_edits.prepare(
            owner,
            &original,
            *edit_version,
            *phone,
            *media,
            preset.map(accommodations_control::preset),
        )?;
        let deadline = Instant::now() + Duration::from_secs(15);
        if let Some(write) = &mut rpc.write_guard {
            write.deadline = write.deadline.min(deadline);
        }
        let pair_token = self.target.pair;
        let current = || {
            Instant::now() < deadline
                && guard.check().is_ok()
                && pair_token != 0
                && guard.ctx.state.lock().unwrap().dongle.pair_token == pair_token
        };
        let rpc = std::cell::RefCell::new(rpc);
        let io_started = std::cell::Cell::new(false);
        let revisions = self.cached_revisions;
        let sent_pme = std::cell::RefCell::new(None);
        let change = accommodations_control::execute_edit(
            &edit,
            preset.map(accommodations_control::preset),
            *audiogram,
            &current,
            |_| {
                self.refresh_modes(&mut rpc.borrow_mut())?;
                let report = self.modes.accommodations_report(
                    self.target.pair,
                    u64::from(self.mode_revisions[2].unwrap_or(0)),
                )?;
                if !self.accommodations_edits.current(
                    &edit,
                    self.accommodations_owner(),
                    Some(&report),
                ) || self.cached_revisions != revisions {
                    return Err("Headphone Accommodations changed before sending.".into());
                }
                rpc.borrow_mut().expect_modes(revisions);
                Ok(())
            },
            |packet| {
                if !current() {
                    return Err("The dongle's paired AirPods changed before sending.".into());
                }
                rpc.borrow_mut().send_aacp_observed(packet, || io_started.set(true))?;
                let mut echo = packet.to_vec();
                // Command enrollment is always 2, the received value is opaque.
                echo[9] = original.packet()[9];
                sent_pme.replace(Some(echo));
                guard.check()
            },
            &mut |request| {
                if !current() {
                    return Err("The dongle's paired AirPods changed.".into());
                }
                let mut rpc = rpc.borrow_mut();
                if matches!(request.first(), Some(0x12 | 0x52)) {
                    if let Some(echo) = sent_pme.borrow().as_ref() {
                        // The curve write follows the PME send and another ATT
                        // read. Allow only the old report or our own exact echo.
                        let report = rpc.cached(4)?.ok_or("Headphone Accommodations changed.")?;
                        if Some(report.revision) != revisions[2] && report.packet != *echo {
                            return Err("Headphone Accommodations changed before the preset write.".into());
                        }
                        rpc.expect_modes([revisions[0], revisions[1], Some(report.revision)]);
                    }
                    io_started.set(true);
                }
                let response = guard.exchange(&mut rpc, request)?;
                if !current() {
                    return Err("The dongle's paired AirPods changed.".into());
                }
                Ok(response)
            },
        );
        let rpc = rpc.into_inner();
        let outcome = change.and_then(|change| {
            let transparency =
                change.verify_sent(&current, &mut |request| guard.exchange(rpc, request))?;
            guard.check()?;
            let result = self.accommodations_edits.complete(&edit, &change)?;
            if let Some(transparency) = transparency {
                self.health.transparency = Some(transparency);
            }
            self.health
                .headphone_accommodations
                .get_or_insert_with(Default::default)
                .result = Some(result);
            Ok(())
        });
        if outcome.is_err() && io_started.get() {
            self.accommodations_edits.fail(&edit);
        }
        self.sync_modes();
        outcome
    }
    fn mode(
        &mut self,
        rpc: &mut Session,
        guard: &Guard<'_>,
        change: ModeChange,
        on: bool,
    ) -> Result<(), String> {
        guard.check()?;
        // A shortcut has just loaded the baseline under this settings lease.
        if rpc.stem.is_none() {
            self.refresh_modes(rpc)?;
        }
        let initial = self.modes.state();
        let was_editable = self.health.hearing_aid_editable;
        let (mode, toggle) = match change {
            ModeChange::HearingToggle => (hearing::Mode::HearingAid, true),
            ModeChange::RequireReport(mode) => (mode, false),
        };
        let requested = if toggle {
            self.sent_hearing.as_ref().and_then(|sent| sent.toggle_basis(&self.modes, self.mode_fences))
        } else {
            None
        };
        let basis = requested.as_ref().unwrap_or(&self.modes);
        if rpc.stem.is_some() && (basis.state().hearing_enabled != Some(!on)
            || basis.state().hearing_enrolled != Some(true))
        {
            return Err("The Hearing Aid state changed before the triple press.".into());
        }
        if requested.is_some() && basis.state().hearing_enabled == Some(on) {
            return Ok(());
        }
        let plan = hearing::mode_plan(basis, mode, on)?;
        let original = if on {
            Some(hearing::read_settings_for_enable(
                &mut |request| guard.exchange(rpc, request),
                mode == hearing::Mode::MediaAssist || initial.hearing_enabled != Some(true),
            )?)
        } else {
            None
        };
        if on || rpc.stem.is_none() {
            self.refresh_modes(rpc)?;
        }
        if self.modes.state() != initial {
            return Err(
                "Hearing modes changed before the request started. Try your change again.".into(),
            );
        }
        for packet in &plan.packets {
            let slot = match (packet[4], packet[6]) {
                (9, 0x2c) => Some(2),
                (9, 0x33) => Some(3),
                (0x53, _) => Some(4),
                _ => None,
            };
            if let Some(slot) = slot {
                let index = usize::from(slot - 2);
                let revision = self.mode_revisions[index]
                    .ok_or("The current hearing modes have not loaded yet.")?;
                guard.check()?;
                let mut attempted = false;
                let result = rpc.send_aacp_observed(packet, || attempted = true);
                // A failed receipt can hide a successful write. A rejected
                // preflight cannot, and must leave the next press usable.
                if attempted {
                    self.sent_hearing = None;
                    self.health.hearing_aid_editable = false;
                    self.mode_fences[index] = Some(revision);
                    self.modes.invalidate_report(slot);
                    self.sync_modes();
                }
                result?;
                if toggle && slot == 2 && rpc.stem.is_some() {
                    // This is the last required Hearing Aid control. The shared
                    // gate (if needed) has already succeeded. Keep the requested
                    // direction even if Transparency or a later read fails.
                    // A missing commit receipt never reaches this point.
                    self.sent_hearing = Some(plan.clone());
                    self.sync_modes();
                }
                guard.check()?;
            } else {
                guard.send(rpc, packet)?;
            }
        }
        if !plan.packets.is_empty() && rpc.stem.is_none() {
            // This requests reports; it does not substitute for readback.
            guard.send(rpc, &[4, 0, 4, 0, 0x0f, 0, 0xff, 0xff, 0xff, 0xff])?;
        }
        // A toggle can complete without an echo. Profile edits and other modes
        // still need the actual reports before they can proceed.
        let deadline = Instant::now() + Duration::from_secs(15);
        // A stem toggle has already fenced both reports. Check them once
        // after verifying the fitting instead of polling before and after.
        while rpc.stem.is_none() {
            guard.check()?;
            self.refresh_modes(rpc)?;
            if hearing::mode_confirmed(&plan, &self.modes) || toggle {
                break;
            }
            if Instant::now() >= deadline {
                return Err("The mode request was sent, but the AirPods did not confirm it. Reconnect them before trying again.".into());
            }
            thread::sleep(Duration::from_millis(100));
        }
        let verified = original.as_ref().map(|original| {
            hearing::verify_profile(original, |request| guard.exchange(rpc, request))
        }).transpose()?;
        if rpc.stem.is_some() || verified.is_some() {
            self.refresh_modes(rpc)?;
        }
        guard.check()?;
        let confirmed = hearing::mode_confirmed(&plan, &self.modes);
        if !confirmed {
            if !toggle || plan.toggle_basis(&self.modes, self.mode_fences).is_none() {
                return Err("Hearing modes changed before the request finished. Try your change again.".into());
            }
            self.sent_hearing = Some(plan);
            self.sync_modes();
        }
        if let Some((settings, editable)) = verified {
            self.publish_fitting(settings, editable);
            if confirmed {
                self.initial_read_finished(&Command::GetHearingAid, true, Instant::now());
            }
        } else if toggle && was_editable {
            self.health.hearing_aid_editable = self.fitting_mode_known();
        }
        Ok(())
    }
    fn edit(
        &mut self,
        rpc: &mut Session,
        guard: &Guard<'_>,
        expected: ntpods_ipc::HearingAidSettings,
        requested: ntpods_ipc::HearingAidSettings,
        expected_boost_request: Option<bool>,
    ) -> Result<(), String> {
        let modes = self.modes.state();
        if !expected.is_valid()
            || !requested.is_valid()
            || !self.health.hearing_aid_editable
            || self.health.hearing_aid_settings != Some(expected)
            || self.health.hearing_boost_requested != expected_boost_request
            || !self.fitting_mode_known()
        {
            return Err(
                "Hearing settings changed or are not editable. Try your change again.".into(),
            );
        }
        // Editing the saved fitting must not change the active hearing modes.
        self.health.hearing_aid_editable = false;
        rpc.expect_modes(self.cached_revisions);
        let (characteristic, preserved, _) =
            hearing::read_settings(&mut |request| guard.exchange(rpc, request))?;
        if !hearing::editable_value(&preserved, characteristic) {
            return Err("These hearing settings can be read but not edited yet.".into());
        }
        let confirmed = hearing::edit_dongle_fitting(
            |request| guard.exchange(rpc, request),
            characteristic,
            preserved,
            &expected,
            &requested,
            expected_boost_request,
            thread::sleep,
        )?;
        self.refresh_modes(rpc)?;
        guard.check()?;
        if self.modes.state() != modes {
            return Err("Hearing modes changed. Read the settings again.".into());
        }
        self.health.hearing_aid_settings = Some(confirmed.settings);
        self.health.hearing_boost_requested = confirmed.sent_boost;
        self.health.hearing_aid_editable = true;
        self.accommodations_edits.fitting_edited(
            self.accommodations_owner(), self.target.pair, confirmed.value,
        );
        self.sync_modes();
        Ok(())
    }
    fn run(
        &mut self,
        rpc: &mut Session,
        guard: &Guard<'_>,
        command: &Command,
    ) -> Result<(), String> {
        guard.check()?;
        // The Game Mode receipt contains the audio profile. Keep the peer guard, skip unrelated reads.
        if local_request(command) || matches!(command, Command::SetPlaybackGameMode { .. } | Command::ReadDongleReport { .. }) {
            return self.run_feature(rpc, guard, command);
        }
        rpc.write_guard = Some(WriteGuard {
            target: guard.target, epoch: guard.epoch, deadline: guard.deadline,
        });
        if let Command::DongleLoudSoundReduction { pair_token, on } = *command {
            let allowed = guard.settings_permission(rpc, move |d| loud_sound_permitted(d, pair_token, on));
            let value = rpc.loud_sound_reduction(
                allowed.clone(), &self.health.model, &self.health.firmware, on,
            )?;
            if !allowed() || on.is_some_and(|requested| requested != value.enabled) {
                return Err("Loud Sound Reduction was not confirmed. Read it again before retrying.".into());
            }
            self.health.loud_sound_reduction = Some(value.enabled);
            self.health.loud_sound_reduction_writable = value.writable;
            return Ok(());
        }
        if let Command::SetDongleEq { expected, requested, pair_token, .. } = command {
            return self.write_eq(rpc, guard, *expected, *requested, *pair_token);
        }
        if !is_settings(command) {
            // Cached mode baselines must belong to the same lease as later writes and cleanup.
            rpc.acquire_settings_lease()?;
            guard.check()?;
        }
        let hearing = matches!(feature(command), 0 | 4 | 5)
            || setting(command).is_some_and(|(id, _)| id == gain_swipe::ID);
        if !hearing {
            return self.run_current(rpc, guard, command);
        }
        let primary = rpc.pin_primary()?;
        if self.primary.is_some() && self.primary != primary {
            self.invalidate_hearing();
            if primary.is_none() {
                return Err("The dongle stopped reporting the primary AirPod.".into());
            }
            self.primary = primary;
            if !matches!(command, Command::GetHearingAid | Command::GetTransparency
                | Command::GetHeadphoneAccommodations { .. })
            {
                return Err("The primary AirPod changed. Read the settings again.".into());
            }
        }
        self.primary = primary;
        let result = self.run_current(rpc, guard, command);
        if let Err(error) = rpc.confirm_primary() {
            self.invalidate_hearing();
            return Err(error);
        }
        result
    }
    fn run_current(
        &mut self,
        rpc: &mut Session,
        guard: &Guard<'_>,
        command: &Command,
    ) -> Result<(), String> {
        let previous_modes = self.modes.state();
        let previous_setting = setting(command).and_then(|(id, _)| self.setting_basis(id));
        if matches!(command, Command::RefreshDeviceSettings) && rpc.extended() {
            let _ = self.refresh_audio(rpc);
        }
        if rpc.stem.is_some() && matches!(command, Command::SetHearingAidMode { .. }) {
            // No ear-state, ANC or general settings reads on the gesture path.
            self.refresh_hearing(rpc)?;
        } else {
            self.refresh(rpc)?;
        }
        if rpc.stem.is_some_and(|action| !action.matches(self, command)) {
            return Err("The AirPods settings changed before the triple press.".into());
        }
        if matches!(command, Command::EditDongleFitting { .. }) && previous_modes != self.modes.state() {
            return Err("Hearing modes changed. Read the settings again.".into());
        }
        // A verified fitting can be edited independently. Other workflows
        // still need fresh reports for both clinical modes.
        if self.sent_hearing.is_some() && matches!(command,
            Command::SetMediaAssist { .. }
                | Command::SetHeadphoneAccommodations { .. } | Command::SetTransparency { .. })
        {
            return Err("Read the current hearing settings before editing them.".into());
        }
        if let Some((id, value)) = setting(command) {
            if self.setting_basis(id) != previous_setting {
                return Err("The AirPods setting changed. Try your change again.".into());
            }
            if id == gain_swipe::ID {
                if explicit_target(command) != Some(self.target.id().as_str()) {
                    return Err("Select the connected AirPods before changing stem swipes.".into());
                }
                if self.health.hearing_aid_enrolled != Some(true)
                    || self.health.hearing_aid_requested.or(self.health.hearing_aid_enabled) != Some(true)
                {
                    return Err("Turn on Hearing Aid before changing stem swipes.".into());
                }
                rpc.expect_modes(self.cached_revisions);
            }
            return self.write_setting(rpc, guard, id, value);
        }
        if matches!(command, Command::RefreshDeviceSettings) {
            return Ok(());
        }
        if is_settings(command) {
            return self.run_feature(rpc, guard, command);
        }
        if matches!(
            command,
            Command::GetHeadphoneAccommodations { .. } | Command::SetHeadphoneAccommodations { .. }
        ) {
            return self.accommodations(rpc, guard, command);
        }
        if matches!(
            command,
            Command::GetTransparency | Command::SetTransparency { .. }
        ) {
            if !self.transparency_supported() {
                return Err("Custom Transparency is not supported by this reported model.".into());
            }
            let (requested, expected) = match command {
                Command::SetTransparency { settings, expected } => {
                    (Some(settings), expected.as_ref())
                }
                _ => (None, None),
            };
            let modes = self.modes.state();
            if requested.is_some_and(|settings| settings.enabled)
                && self.hearing_supported()
                && (modes.hearing_enabled != Some(false) || modes.assist_enabled != Some(false)
                    || modes.media_enabled != Some(false))
            {
                return Err("Turn off hearing assistance before enabling Custom Transparency. Reconnect if it is already off.".into());
            }
            if requested.is_some() && self.hearing_supported() {
                rpc.expect_modes(self.cached_revisions);
            }
            self.health.transparency =
                crate::transparency::transaction(requested, expected, |request| {
                    guard.exchange(rpc, request)
                })?;
            return self
                .health
                .transparency
                .as_ref()
                .map(|_| ())
                .ok_or("Custom Transparency is not available on these AirPods.".into());
        }
        if !self.hearing_supported() {
            return Err(
                "Hearing assistance and hardware checks are not supported by this reported model."
                    .into(),
            );
        }
        match command {
            Command::GetHearingAid => {
                self.health.hearing_aid_editable = false;
                let (characteristic, value, settings) =
                    hearing::read_settings(&mut |request| guard.exchange(rpc, request))?;
                self.publish_fitting(settings, hearing::editable_value(&value, characteristic));
                if self.modes.state().hearing_enrolled == Some(true) {
                    let _ = self.accommodations_edits.record_source(
                        self.accommodations_owner(),
                        self.target.pair,
                        value,
                    );
                    self.sync_modes();
                }
                Ok(())
            }
            Command::SetHearingAidMode { on, .. } => {
                self.mode(rpc, guard, ModeChange::HearingToggle, *on)
            }
            Command::SetMediaAssist { on, .. } => {
                self.mode(rpc, guard, ModeChange::RequireReport(hearing::Mode::MediaAssist), *on)
            }
            Command::SetHearingAid { on: false, .. } => {
                self.mode(rpc, guard, ModeChange::RequireReport(hearing::Mode::HearingAid), false)
            }
            Command::SetHearingAid { on: true, .. } =>
                Err("Use the hearing settings editor to change a saved fitting.".into()),
            Command::EditDongleFitting { expected, settings, expected_boost_request, .. } =>
                self.edit(rpc, guard, *expected, *settings, *expected_boost_request),
            Command::GetHardwareDiagnostics => {
                self.health.hardware_diagnostics =
                    hardware_diagnostics::transaction(&self.health.model, |request| {
                        guard.exchange(rpc, request)
                    })?;
                self.health
                    .hardware_diagnostics
                    .ok_or("Saved hardware checks are not available on these AirPods.")?;
                Ok(())
            }
            Command::GetHearingMetadata { .. } => {
                self.health.hearing_metadata = Some(hearing_metadata::transaction(
                    || guard.check().is_ok(),
                    |request| guard.exchange(rpc, request),
                )?);
                Ok(())
            }
            Command::StartHardwareCheck {
                request_id,
                buds_in_case_confirmed,
                ..
            } => self.start_check(rpc, guard, *request_id, *buds_in_case_confirmed),
            _ => Err("This command is not available through the dongle.".into()),
        }
    }
    fn safe_check(&self, guard: &Guard<'_>, confirmed: bool) -> Result<(), String> {
        guard.check()?;
        let age = self
            .ears
            .map(|(time, age)| u64::from(age).saturating_add(time.elapsed().as_millis() as u64));
        let d = guard.ctx.state.lock().unwrap().dongle.clone();
        check_gate(&self.health, age, &d, confirmed)
    }
    fn start_check(
        &mut self,
        rpc: &mut Session,
        guard: &Guard<'_>,
        id: u64,
        confirmed: bool,
    ) -> Result<(), String> {
        if id == 0 {
            return Err("The hardware-check request has no identity.".into());
        }
        self.safe_check(guard, confirmed)?;
        let baseline = hardware_diagnostics::transaction(&self.health.model, |request| {
            guard.exchange(rpc, request)
        })?
        .ok_or("Saved hardware results have not loaded yet.")?;
        self.refresh(rpc)?;
        self.safe_check(guard, confirmed)?;
        let target = guard.target.id();
        let mut coordinator = hardware_check::Coordinator::start(id, target.clone(), baseline, 0)?;
        if !coordinator.claim_trigger(id, &target, 0) {
            return Err("The hardware-check request was already sent.".into());
        }
        self.health.hardware_diagnostics = Some(baseline);
        self.health.hardware_check = Some(coordinator.status());
        self.publish(guard.ctx);
        let outcome = hardware_check::transaction(|request| {
            if request.first() == Some(&0x12) {
                self.refresh_ears(rpc)?;
            }
            self.safe_check(guard, confirmed)?;
            guard.exchange(rpc, request)
        });
        match outcome {
            Ok(()) => {}
            Err(error) => {
                coordinator.fail(id, &target, error.clone(), 0);
                self.health.hardware_check = Some(coordinator.status());
                return Err(error);
            }
        }
        self.check = Some(Check {
            coordinator,
            session: guard.target.session,
            peer: rpc.peer(),
            target,
            id,
            epoch: guard.epoch,
            started: Instant::now(),
            last_read: Instant::now(),
        });
        guard
            .ctx
            .dongle_health
            .checking
            .store(true, Ordering::Release);
        self.health.hardware_check = self.check.as_ref().map(|check| check.coordinator.status());
        Ok(())
    }
    fn poll_check(&mut self, ctx: &Ctx, rpc: Option<&mut Session>) {
        let Some(check) = self.check.as_mut() else {
            return;
        };
        let now = check.started.elapsed().as_millis() as u64;
        if !ctx.state.lock().unwrap().dongle.connected {
            check
                .coordinator
                .waiting_for_result(check.id, &check.target, now);
        }
        if ctx.dongle_health.epoch.load(Ordering::Acquire) != check.epoch {
            check.coordinator.cancel(check.id, &check.target);
        }
        check.coordinator.tick(now);
        if check.coordinator.is_active() && check.last_read.elapsed() >= Duration::from_secs(2) {
            if let Some(rpc) = rpc {
                check.last_read = Instant::now();
                if rpc.peer() != check.peer {
                    check.coordinator.cancel(check.id, &check.target);
                } else {
                    let guard = Guard {
                        ctx,
                        target: self.target,
                        epoch: check.epoch,
                        deadline: Instant::now() + Duration::from_secs(15),
                        local: false,
                    };
                    if guard.check().is_ok() {
                        match hardware_diagnostics::transaction(&self.health.model, |request| {
                            guard.exchange(rpc, request)
                        }) {
                            Ok(Some(record)) => {
                                check
                                    .coordinator
                                    .observe(check.id, &check.target, &record, now);
                                self.health.hardware_diagnostics = Some(record);
                            }
                            Err(error) if rpc.current() => {
                                check.coordinator.fail(check.id, &check.target, error, now)
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        self.health.hardware_check = Some(check.coordinator.status());
    }
}

fn profile_matches(request: &[u8; 7], state: &ntpods_ipc::DongleAudioState) -> bool {
    state.requested_codec == request[1]
        && state.variable == (request[2] != 0)
        && state.requested_bitrate == u32::from_le_bytes(request[3..7].try_into().unwrap())
}

fn check_gate(
    h: &DongleHealthState,
    ear_age: Option<u64>,
    d: &DongleState,
    confirmed: bool,
) -> Result<(), String> {
    if !matches!(h.model.as_str(), "A3063" | "A3064" | "A3065") || h.firmware != "9A348" {
        Err("In-case checks have not been verified on this model and firmware.".into())
    } else if !confirmed
        || h.earbuds_in_case != Some(true)
        || !ear_age.is_some_and(|age| age <= 30_000)
    {
        Err("Keep both AirPods inside the open case and out of your ears before starting.".into())
    } else if microphone_busy(d) || d.usb_playback || d.streaming || d.phone_connected {
        Err("Pause playback and recording, and disconnect phone audio before starting an in-case check.".into())
    } else {
        Ok(())
    }
}

pub fn start(ctx: Ctx) {
    thread::spawn(move || {
        crate::media::init();
        let mut worker = Worker::default();
        let mut last_refresh = Instant::now() - Duration::from_secs(3);
        let mut last_ears = Instant::now() - Duration::from_secs(1);
        let mut last_local = Instant::now() - Duration::from_secs(3);
        while !ctx.shutting_down.load(Ordering::Acquire) {
            let d = ctx.state.lock().unwrap().dongle.clone();
            if worker.target != Target::of(&d) {
                last_local = Instant::now() - Duration::from_secs(3);
                last_refresh = last_local;
            }
            worker.select(&d);
            let stop = ctx.dongle_health.finder.lock().unwrap().needs_stop(&d);
            if stop && worker.health.nearby_finder.active {
                // Retire the reading even if Stop or the following status read times out.
                let finder = &mut worker.health.nearby_finder;
                *finder = ntpods_ipc::NearbyFinderState {
                    revision: finder.revision.wrapping_add(1),
                    available_identity: finder.available_identity,
                    ..Default::default()
                };
            }
            if stop && !d.pending
                && d.capabilities & capability::TYPED_FEATURES != 0
            {
                let _ = Session::open_local(ctx.clone(), d.session, d.generation).and_then(|mut rpc| {
                    rpc.feature(&[feature::STOP_NEARBY_FINDER])?;
                    worker.refresh_nearby(&mut rpc)
                });
            }
            if !d.connected
                || !d.controls_ready
                || ctx.state.lock().unwrap().connected
                || microphone_busy(&d)
            {
                worker.paused = None;
                worker.ear_actions = Default::default();
            }
            let notices = std::mem::take(&mut *ctx.dongle_health.notices.lock().unwrap());
            for notice in notices.into_iter().flatten() {
                worker.reject(notice);
            }
            let job = ctx.dongle_health.queued.lock().unwrap().take();
            if let Some(job) = job {
                worker.stop_stems(&ctx);
                if worker.target == job.target {
                    pending(&mut worker.health, &job.command, true, None);
                    worker.publish(&ctx);
                    let guard = Guard {
                        ctx: &ctx,
                        target: job.target,
                        epoch: job.epoch,
                        deadline: Instant::now() + Duration::from_secs(60),
                        local: local_request(&job.command),
                    };
                    let outcome = guard
                        .check()
                        .and_then(|_| {
                            if local_request(&job.command) {
                                Session::open_local(
                                    ctx.clone(),
                                    job.target.session,
                                    job.target.generation,
                                )
                            } else {
                                Session::open(
                                    ctx.clone(),
                                    job.target.session,
                                    job.target.generation,
                                )
                            }
                        })
                        .and_then(|mut rpc| worker.run(&mut rpc, &guard, &job.command));
                    let error = outcome.err();
                    worker.finished[feature(&job.command)] = Some(Instant::now());
                    if error.is_some()
                        && matches!(
                            job.command,
                            Command::GetHearingAid
                                | Command::SetHearingAid { .. }
                                | Command::EditDongleFitting { .. }
                                | Command::SetHearingAidMode { .. }
                                | Command::SetMediaAssist { .. }
                        )
                    {
                        worker.health.hearing_aid_editable = false;
                    }
                    pending(&mut worker.health, &job.command, false, error.clone());
                    result(&ctx, &job.command, error);
                } else {
                    result(
                        &ctx,
                        &job.command,
                        Some("Dongle connection changed. Try your change again.".into()),
                    );
                }
                ctx.dongle_health.busy.store(false, Ordering::Release);
                last_refresh = Instant::now();
                worker.publish(&ctx);
            }
            worker.poll_ownership(&ctx);
            // A queued gesture has only 1.5 s. Handle it before opportunistic
            // status, finder and profile reads can spend that window.
            worker.poll_stems(&ctx);
            worker.poll_case_finder(&ctx);
            // Audio and Finder are board-local. Missing AirPods metadata must
            // never suppress the next Game Mode read or its restore result.
            if last_local.elapsed() >= Duration::from_secs(2)
                && d.present
                && !d.ambiguous
                && d.capabilities & capability::TYPED_FEATURES != 0
                && !d.pending
                && !ctx.dongle_health.busy.load(Ordering::Acquire)
            {
                last_local = Instant::now();
                if let Ok(mut rpc) = Session::open_local(ctx.clone(), d.session, d.generation) {
                    let _ = worker.refresh_audio(&mut rpc);
                    worker.publish(&ctx);
                    worker.probe_ear_transport(&mut rpc);
                    worker.probe_reconnect_policy(&mut rpc);
                    worker.poll_nearby(&ctx, &mut rpc);
                } else {
                    worker.health.audio = None;
                }
                worker.publish(&ctx);
            }
            if last_refresh.elapsed() >= Duration::from_secs(2)
                && d.present
                && !d.ambiguous
                && d.connected
                && !d.pending
                && d.controls_ready
                && d.capabilities & 8 != 0
                && !ctx.dongle_health.busy.load(Ordering::Acquire)
            {
                last_refresh = Instant::now();
                match Session::open(ctx.clone(), d.session, d.generation) {
                    Ok(mut rpc) => {
                        if worker.refresh(&mut rpc).is_err() {
                            worker.health.available = false;
                        }
                        worker.probe_heart_rate(&ctx, &mut rpc);
                        worker.poll_check(&ctx, Some(&mut rpc));
                    }
                    Err(_) => worker.health.available = false,
                }
            }
            if !ctx.dongle_health.busy.load(Ordering::Acquire) {
                worker.initialize_read(&ctx, &d);
            }
            // New dongles handle wear transitions themselves. Keep the
            // case check in refresh(), but never issue a second player action.
            if last_ears.elapsed() >= Duration::from_millis(250)
                && !worker.health.firmware_auto_pause
                && (worker.ear_transport_known || d.capabilities & capability::TYPED_FEATURES == 0)
                && d.present
                && !d.ambiguous
                && d.connected
                && d.controls_ready
                && !microphone_busy(&d)
                && !worker.check_active()
                && !ctx.dongle_health.busy.load(Ordering::Acquire)
                && {
                    // A Connect click can arrive during the initial read above.
                    let state = ctx.state.lock().unwrap();
                    !state.dongle.pending && !microphone_busy(&state.dongle)
                        && worker.target.matches(&state.dongle)
                }
            {
                last_ears = Instant::now();
                if let Ok(mut rpc) = Session::open(ctx.clone(), d.session, d.generation) {
                    if worker.poll_ears(&ctx, &mut rpc).is_err() {
                        worker.paused = None;
                    }
                } else {
                    worker.paused = None;
                }
            }
            // Settings snapshots can fail for longer than the confirmation window.
            worker.expire_settings(Instant::now());
            worker.poll_check(&ctx, None);
            ctx.dongle_health
                .checking
                .store(worker.check_active(), Ordering::Release);
            worker.publish(&ctx);
            worker.poll_stems(&ctx);
            thread::sleep(Duration::from_millis(100));
        }
        ctx.dongle_health.queued.lock().unwrap().take();
        ctx.dongle_health.busy.store(false, Ordering::Release);
        ctx.dongle_health.checking.store(false, Ordering::Release);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usb_loud_sound_reduction_requires_this_pair_and_current_write_permission() {
        let mut d = DongleState {
            present: true, session: 8, generation: 1, pair_token: 7, connected: true,
            selected: true, controls_ready: true, capabilities: 0x38,
            health: DongleHealthState { available: true, ..Default::default() },
            ..Default::default()
        };
        let command = Command::DongleLoudSoundReduction { pair_token: 7, on: Some(true) };
        assert!(supported(&command));
        for model in ["A3454", "A2084", "A3063 ", "a3063", ""] {
            d.health.model = model.into();
            assert!(!loud_sound_permitted(&d, 7, None));
        }
        for model in ["A2931", "A2699", "A2698", "A3047", "A3048", "A3049", "A3063", "A3064", "A3065"] {
            d.health.model = model.into();
            assert!(loud_sound_permitted(&d, 7, None));
        }
        for missing in [8, 16, 32] {
            d.capabilities = 0x38 ^ missing;
            assert!(!loud_sound_permitted(&d, 7, None));
        }
        d.capabilities = 0x38;
        d.health.loud_sound_reduction = Some(false);
        assert!(!loud_sound_permitted(&d, 7, Some(true)));
        d.health.loud_sound_reduction_writable = true;
        assert!(!loud_sound_permitted(&d, 6, Some(true)));
        assert!(!loud_sound_permitted(&d, 7, Some(false)));
        assert!(loud_sound_permitted(&d, 7, Some(true)));
        pending(&mut d.health, &command, true, None);
        assert!(is_pending(&d.health, &command) && !d.health.hearing_aid_pending);
        assert_eq!(d.health.loud_sound_reduction, Some(false));
        pending(&mut d.health, &command, false, Some("readback unavailable".into()));
        assert!(d.health.loud_sound_reduction.is_none() && !d.health.loud_sound_reduction_writable);
        assert!(!loud_sound_permitted(&d, 7, Some(true)));
    }

    #[test]
    fn handoff_returns_wait_for_one_ownership_recheck_on_a_conflicting_start() {
        for confirmed in [Some(true), Some(false), None] {
            let mut worker = Worker { ownership_streaming: true, ..Default::default() };
            worker.record_ownership(true, false, Some((8, false)));
            assert_eq!(worker.health.audio_owned, None);
            assert!(worker.ownership_retry.take().is_some());
            worker.record_ownership(false, false, confirmed.map(|owned| (8, owned)));
            assert_eq!(worker.health.audio_owned, confirmed);
            assert!(worker.ownership_retry.is_none());
        }
        let mut worker = Worker { ownership_streaming: true, ..Default::default() };
        worker.record_ownership(true, false, Some((8, true)));
        assert_eq!(worker.health.audio_owned, Some(true));
        assert!(worker.ownership_retry.is_none());
        worker.ownership_streaming = false;
        worker.record_ownership(true, true, Some((8, true)));
        assert!(worker.ownership_retry.take().is_some());
        worker.record_ownership(false, false, Some((9, false)));
        assert_eq!(worker.health.audio_owned, None);
        assert!(worker.ownership_retry.is_none());
    }

    #[test]
    fn ownership_survives_phone_presence_but_never_an_unverified_route_change() {
        let ctx = Ctx::for_test();
        let mut d = DongleState {
            present: true, selected: true, connected: true, controls_ready: true,
            capabilities: capability::TYPED_FEATURES | capability::EXPLICIT_ROUTING_HANDOVER,
            session: 8, generation: 1, pair_token: 7, streaming: true,
            ..Default::default()
        };
        d.health.audio_owned = Some(true);
        let mut phone = DongleState { phone_connected: true, ..d.clone() };
        observe_route(&ctx, &d, &mut phone);
        assert_eq!(phone.health.audio_owned, Some(true));
        assert!(!ctx.dongle_health.ownership_due.load(Ordering::Acquire));
        let mut worker = Worker::default();
        worker.select(&d);
        worker.health.audio_owned = Some(true);
        for mut next in [
            DongleState { connected: false, ..d.clone() },
            DongleState { controls_ready: false, ..d.clone() },
            DongleState { streaming: false, ..d.clone() },
            DongleState { microphone_active: true, ..d.clone() },
            DongleState { generation: 2, ..d.clone() },
            DongleState { pair_token: 5, ..d.clone() },
            DongleState { session: 9, ..d.clone() },
            DongleState { capabilities: capability::TYPED_FEATURES, ..d.clone() },
        ] {
            observe_route(&ctx, &d, &mut next);
            assert_eq!(next.health.audio_owned, None);
            ctx.state.lock().unwrap().dongle = next;
            // An older health exchange can return after the newer status report.
            worker.publish(&ctx);
            assert_eq!(ctx.state.lock().unwrap().dongle.health.audio_owned, None);
            assert!(ctx.dongle_health.ownership_due.swap(false, Ordering::AcqRel));
        }
    }

    #[test]
    fn microphone_request_and_recovery_each_block_settings_on_the_same_stream() {
        let ctx = Ctx::for_test();
        let mut d = DongleState {
            present: true, selected: true, connected: true, controls_ready: true,
            streaming: true, usb_playback: true, session: 8, generation: 1, pair_token: 7,
            capabilities: capability::TYPED_FEATURES | capability::SETTINGS_TRANSPORT,
            ..Default::default()
        };
        let target = Target::of(&d);
        let mut worker = Worker::default();
        worker.select(&d);
        worker.health.available = true;
        worker.health.model = "A3063".into();
        let guard = WriteGuard {
            target, epoch: 0, deadline: Instant::now() + Duration::from_secs(8),
        };
        for (basic, profile, allowed) in [
            (false, true, false), (true, true, false), (true, false, false),
            (false, true, false), (false, false, true),
        ] {
            d.microphone_active = basic;
            d.health.audio = Some(ntpods_ipc::DongleAudioState {
                microphone_active: profile, ..Default::default()
            });
            ctx.state.lock().unwrap().dongle = d.clone();
            assert_eq!(guard.check(&ctx).is_ok(), allowed);
            assert_eq!(worker.next_initial_read(&d).is_some(), allowed);
        }
    }

    #[test]
    fn stale_audio_is_hidden_even_while_hearing_data_blocks_the_worker() {
        let ctx = Ctx::for_test();
        let mut d = DongleState {
            present: true,
            session: 8,
            generation: 1,
            pair_token: 7,
            ..Default::default()
        };
        let mut worker = Worker::default();
        worker.select(&d);
        worker.health.audio = Some(ntpods_ipc::DongleAudioState {
            microphone_active: true, ..Default::default()
        });
        worker.audio_read = Some(Instant::now());
        ctx.state.lock().unwrap().dongle = d.clone();
        worker.publish(&ctx);
        d = ctx.state.lock().unwrap().dongle.clone();
        assert!(d.health.audio.is_some());
        assert!(microphone_busy(&d));
        let stale = Instant::now() - Duration::from_secs(6);
        *ctx.dongle_health.audio_read.lock().unwrap() = Some(stale);
        expire_audio(&ctx, &mut d.health);
        assert!(d.health.audio.is_none());
        assert!(!microphone_busy(&d));
        worker.audio_read = Some(stale);
        worker.publish(&ctx);
        assert!(ctx.state.lock().unwrap().dongle.health.audio.is_none());
    }

    #[test]
    fn clinical_mode_changes_reload_the_saved_audiogram_after_it_was_invalidated() {
        let mut worker = Worker::default();
        let d = DongleState {
            present: true,
            selected: true,
            connected: true,
            controls_ready: true,
            capabilities: 8,
            session: 7,
            generation: 3,
            pair_token: 11,
            ..Default::default()
        };
        worker.select(&d);
        worker.health.available = true;
        worker.health.model = "A3063".into();
        let packet = |packet: Vec<u8>, revision| {
            Some(Cached {
                packet,
                revision,
                age_ms: 0,
            })
        };
        worker.observe_mode(2, packet(vec![4, 0, 4, 0, 9, 0, 0x2c, 1, 2, 0, 0], 1));
        worker.observe_mode(3, packet(vec![4, 0, 4, 0, 9, 0, 0x33, 2, 0, 0, 0], 1));
        let mut pme = vec![0; 140];
        pme[..12].copy_from_slice(&[4, 0, 4, 0, 0x53, 0, 0x84, 0, 2, 2, 2, 2]);
        pme[12..].copy_from_slice(crate::accommodations::Preset::ALL[0].curves());
        worker.observe_mode(4, packet(pme, 1));
        worker.sync_modes();
        let mut source = vec![0; 104];
        source[..4].copy_from_slice(&[2, 2, 0x60, 0]);
        source[100..104].copy_from_slice(&0.5f32.to_le_bytes());
        worker
            .accommodations_edits
            .record_source(worker.accommodations_owner(), 11, source)
            .unwrap();
        worker.sync_modes();
        assert!(
            worker
                .health
                .headphone_accommodations
                .as_ref()
                .unwrap()
                .audiogram_available
        );
        worker.observe_mode(2, packet(vec![4, 0, 4, 0, 9, 0, 0x2c, 1, 1, 0, 0], 2));
        worker.sync_modes();
        assert!(
            !worker
                .health
                .headphone_accommodations
                .as_ref()
                .unwrap()
                .audiogram_available
        );
        worker.initial_reads = u8::MAX;
        worker.initial_attempts[0] = 3;
        worker.initial_retry_at[0] = Some(Instant::now() + Duration::from_secs(60));
        worker.observe_mode(2, packet(vec![4, 0, 4, 0, 9, 0, 0x2c, 1, 2, 0, 0], 3));
        worker.sync_modes();
        assert!(matches!(
            worker.next_initial_read(&d),
            Some(Command::GetHearingAid)
        ));
        assert_eq!(worker.initial_reads & !1, u8::MAX & !1);
    }

    #[test]
    fn automatic_reads_retry_transient_failures_with_a_bound_and_reset_for_a_new_target() {
        let mut worker = Worker::default();
        let mut d = DongleState {
            present: true,
            selected: true,
            connected: true,
            controls_ready: true,
            capabilities: 8,
            session: 7,
            generation: 3,
            pair_token: 11,
            ..Default::default()
        };
        worker.select(&d);
        worker.health.available = true;
        worker.health.model = "A3063".into();
        let command = Command::GetHearingAid;
        worker.initial_read_finished(&command, false, Instant::now());
        assert!(matches!(
            worker.next_initial_read(&d),
            Some(Command::GetHardwareDiagnostics)
        ));
        assert_eq!(worker.initial_reads & 1, 0);
        worker.initial_retry_at[0] = None;
        assert!(matches!(
            worker.next_initial_read(&d),
            Some(Command::GetHearingAid)
        ));
        worker.initial_read_finished(&command, true, Instant::now());
        assert_eq!(worker.initial_reads & 1, 1);
        d.generation += 1;
        worker.select(&d);
        worker.health.available = true;
        worker.health.model = "A3063".into();
        for _ in 0..3 {
            worker.initial_read_finished(&command, false, Instant::now());
        }
        worker.initial_retry_at[0] = None;
        assert!(matches!(
            worker.next_initial_read(&d),
            Some(Command::GetHardwareDiagnostics)
        ));
        d.generation += 1;
        worker.select(&d);
        assert_eq!(worker.initial_attempts, [0; 6]);
    }

    #[test]
    fn initial_reads_are_read_only_once_per_pair_and_wait_for_supported_idle_target() {
        let mut worker = Worker::default();
        let mut d = DongleState {
            present: true,
            selected: true,
            connected: true,
            controls_ready: true,
            capabilities: 8,
            session: 7,
            generation: 3,
            pair_token: 11,
            ..Default::default()
        };
        worker.select(&d);
        worker.health.available = true;
        worker.health.model = "A3063".into();
        assert!(matches!(
            worker.next_initial_read(&d),
            Some(Command::GetHearingAid)
        ));
        d.microphone_active = true;
        assert!(worker.next_initial_read(&d).is_none());
        d.microphone_active = false;
        for expected in [0, 1, 2, 5] {
            let command = worker.next_initial_read(&d).unwrap();
            assert_eq!(feature(&command), expected);
            assert!(matches!(
                command,
                Command::GetHearingAid
                    | Command::GetHardwareDiagnostics
                    | Command::GetHearingMetadata { .. }
                    | Command::GetTransparency
            ));
            worker.initial_reads |= 1 << feature(&command);
        }
        assert!(worker.next_initial_read(&d).is_none());
        d.generation += 1;
        worker.select(&d);
        worker.health.available = true;
        worker.health.model = "A2084".into();
        assert!(matches!(
            worker.next_initial_read(&d),
            Some(Command::GetTransparency)
        ));
        worker.health.model = "A3063".into();
        assert!(matches!(
            worker.next_initial_read(&d),
            Some(Command::GetHearingAid)
        ));
        d.selected = false;
        assert!(worker.next_initial_read(&d).is_none());
    }

    #[test]
    fn accommodations_dongle_zero_requires_clinical_off_and_rejects_stale_slots() {
        let mut worker = Worker {
            target: Target {
                session: 17,
                generation: 3,
                pair: 29,
            },
            ..Default::default()
        };
        let mut pme = vec![0; 140];
        pme[..12].copy_from_slice(&[4, 0, 4, 0, 0x53, 0, 0x84, 0, 2, 0, 2, 1]);
        pme[12..].copy_from_slice(crate::accommodations::Preset::ALL[8].curves());
        let packet = |packet: Vec<u8>, revision| {
            Some(Cached {
                packet,
                revision,
                age_ms: 0,
            })
        };
        worker.observe_mode(4, packet(pme.clone(), 5));
        worker.sync_modes();
        let view = worker.health.headphone_accommodations.as_ref().unwrap();
        assert_eq!(
            (view.session, view.revision, view.phone, view.media),
            (29, 5, Some(false), Some(true))
        );
        assert!(view.preset.is_some());
        assert_eq!(
            view.result,
            Some(ntpods_ipc::AccommodationsResult::Reported)
        );
        assert!(!view.editable && !view.pending && view.error.is_none());
        assert!(worker.modes.accommodations_report(29, 5).is_err());
        worker.observe_mode(2, packet(vec![4, 0, 4, 0, 9, 0, 0x2c, 1, 2, 0, 0], 1));
        worker.observe_mode(3, packet(vec![4, 0, 4, 0, 9, 0, 0x33, 2, 0, 0, 0], 1));
        worker.sync_modes();
        assert!(
            worker
                .health
                .headphone_accommodations
                .as_ref()
                .unwrap()
                .editable
        );
        assert_eq!(
            worker.modes.accommodations_report(29, 5).unwrap().packet()[9],
            0
        );
        worker.mode_fences[2] = Some(5);
        worker.modes.invalidate_report(4);
        worker.observe_mode(4, packet(pme.clone(), 5));
        worker.sync_modes();
        assert!(worker
            .health
            .headphone_accommodations
            .as_ref()
            .unwrap()
            .phone
            .is_none());
        worker.observe_mode(4, packet(pme.clone(), 6));
        worker.sync_modes();
        assert_eq!(
            worker
                .health
                .headphone_accommodations
                .as_ref()
                .unwrap()
                .revision,
            6
        );
        worker.observe_mode(4, packet(pme, 0));
        worker.sync_modes();
        assert!(worker
            .health
            .headphone_accommodations
            .as_ref()
            .unwrap()
            .phone
            .is_none());
        worker.select(&DongleState {
            present: true,
            session: 18,
            generation: 3,
            ..Default::default()
        });
        assert!(worker.health.headphone_accommodations.is_none());
    }

    #[test]
    fn accommodations_cache_requires_fresh_slot_revision_and_resets_with_usb_target() {
        let mut worker = Worker {
            target: Target {
                session: 17,
                generation: 3,
                pair: 29,
            },
            ..Default::default()
        };
        let mut pme = vec![0; 140];
        pme[..12].copy_from_slice(&[4, 0, 4, 0, 0x53, 0, 0x84, 0, 2, 2, 1, 2]);
        pme[12..].copy_from_slice(crate::accommodations::Preset::ALL[0].curves());
        let packet = |packet: Vec<u8>, revision| {
            Some(Cached {
                packet,
                revision,
                age_ms: 0,
            })
        };
        worker.observe_mode(2, packet(vec![4, 0, 4, 0, 9, 0, 0x2c, 2, 0, 0, 0], 1));
        worker.observe_mode(3, packet(vec![4, 0, 4, 0, 9, 0, 0x33, 2, 0, 0, 0], 1));
        worker.observe_mode(4, packet(pme.clone(), 5));
        worker.sync_modes();
        let view = worker.health.headphone_accommodations.as_ref().unwrap();
        assert_eq!(
            (view.session, view.revision, view.phone, view.media),
            (29, 5, Some(true), Some(false))
        );
        assert!(view.editable);
        worker.mode_fences[2] = Some(5);
        worker.modes.invalidate_report(4);
        worker.observe_mode(4, packet(pme.clone(), 5));
        worker.sync_modes();
        assert!(worker
            .health
            .headphone_accommodations
            .as_ref()
            .unwrap()
            .phone
            .is_none());
        worker.observe_mode(4, packet(pme, 6));
        worker.sync_modes();
        assert_eq!(
            worker
                .health
                .headphone_accommodations
                .as_ref()
                .unwrap()
                .revision,
            6
        );
        worker.select(&DongleState {
            present: true,
            session: 17,
            generation: 4,
            ..Default::default()
        });
        assert!(worker.health.headphone_accommodations.is_none());
    }
    #[test]
    fn terminal_hardware_checks_do_not_block_ear_polling_or_lose_their_status() {
        let ear = ntpods_ipc::HardwareDiagnosticEar {
            measured_at_unix_seconds: 1,
            first_use_unix_seconds: None,
            general: 0,
            measurement: 0,
            component_failures: None,
            unknown_bits: 0,
        };
        let baseline = ntpods_ipc::HardwareDiagnostics {
            read_at_unix_seconds: 2,
            left: ear,
            right: ear,
        };
        for phase in ["completed", "cancelled", "error", "timed_out"] {
            let target = Target {
                session: 1,
                generation: 2,
                pair: 0,
            };
            let mut worker = Worker {
                target,
                check: Some(Check {
                    coordinator: hardware_check::Coordinator::start(8, target.id(), baseline, 0)
                        .unwrap(),
                    session: 1,
                    peer: [1, 2, 3, 4, 5, 6],
                    target: target.id(),
                    id: 8,
                    epoch: 0,
                    started: Instant::now(),
                    last_read: Instant::now(),
                }),
                ..Default::default()
            };
            assert!(worker.check_active());
            let check = worker.check.as_mut().unwrap();
            match phase {
                "completed" => {
                    assert!(check.coordinator.claim_trigger(8, &check.target, 1));
                    let mut record = baseline;
                    record.left.measured_at_unix_seconds += 1;
                    record.right.measured_at_unix_seconds += 1;
                    check.coordinator.observe(8, &check.target, &record, 2);
                }
                "cancelled" => check.coordinator.cancel(8, &check.target),
                "error" => check
                    .coordinator
                    .fail(8, &check.target, "Read failed.".into(), 2),
                "timed_out" => check.coordinator.tick(120_000),
                _ => unreachable!(),
            }
            worker.health.hardware_check = Some(check.coordinator.status());
            assert!(!worker.check_active(), "{phase}");
            assert!(worker.check.is_some());
            assert_eq!(worker.health.hardware_check.as_ref().unwrap().phase, phase);
        }
    }
    #[test]
    fn profile_reconciliation_checks_saved_policy_not_active_transport() {
        let request = crate::dongle_features::audio_request(3, true, 174000).unwrap();
        let mut state = ntpods_ipc::DongleAudioState {
            requested_codec: 3,
            variable: true,
            requested_bitrate: 174000,
            codec: 0,
            bitrate: 173600,
            pending: true,
            ..Default::default()
        };
        assert!(profile_matches(&request, &state));
        assert!(state.pending && !state.streaming);
        state.requested_bitrate = 173600;
        assert!(!profile_matches(&request, &state));
        state.requested_bitrate = 174000;
        state.variable = false;
        assert!(!profile_matches(&request, &state));
    }
    #[test]
    fn fresh_reports_invalidate_only_dependent_settings() {
        let mut worker = Worker::default();
        let records = |revision, mode, actions, mask| {
            [(0x0D, mode), (0x16, actions), (0x1A, mask), (0x2E, 50)]
                .into_iter().map(|(id, value)| (id, crate::dongle_features::Setting {
                    age_ms: 0, revision, value,
                })).collect()
        };
        worker.observe_settings(records(10, 4, 0x0501, 7));
        assert_eq!(worker.setting_basis(0x2E), Some(4));
        let hold = worker.setting_basis(0x16);
        worker.observe_settings(records(10, 3, 0x0105, 6));
        assert_eq!(worker.setting_basis(0x0D), Some(4), "ignore a cached revision");
        worker.observe_settings(records(11, 3, 0x01050501, 6));
        assert_eq!(worker.setting_basis(0x2E), Some(3));
        assert_eq!(worker.setting_basis(0x1A), Some(6));
        assert_eq!(worker.setting_basis(0x16), hold, "previous actions only");
        worker.observe_settings(records(12, 3, 0x0105, 6));
        assert_ne!(worker.setting_basis(0x16), hold);
        assert_eq!(worker.setting_basis(0x28), None);
    }

    #[test]
    fn usb_eq_needs_a_supported_model_and_a_fresh_report_after_a_gap() {
        let mut worker = Worker::default();
        let eq = Equalizer { mode: 2, low: 0, mid: 50, high: 100 };
        let report = |revision, eq| Some(Cached {
            age_ms: 0, revision, packet: aap::eq_command(eq).to_vec(),
        });
        for (model, firmware) in [("A3063", "8B34"), ("unknown", "9A348")] {
            worker.observe_metadata(Some((model.into(), firmware.into(), String::new())));
            worker.observe_eq(report(1, eq));
            assert_eq!(worker.health.eq, None);
        }
        worker.observe_metadata(Some(("A3063".into(), "9A348".into(), String::new())));
        worker.observe_eq(report(u32::MAX, eq));
        assert_eq!(worker.health.eq, Some(eq));
        worker.observe_eq(None);
        worker.observe_eq(report(u32::MAX, eq));
        assert_eq!(worker.health.eq, None);
        worker.observe_eq(report(1, eq));
        assert_eq!(worker.health.eq, Some(eq));
        worker.observe_eq(report(2, Equalizer { mid: 101, ..eq }));
        assert_eq!(worker.health.eq, None);
        worker.observe_eq(report(3, eq));
        worker.observe_metadata(None);
        assert_eq!(worker.health.eq, None);
        assert_eq!(worker.eq_revision, None);
    }

    #[test]
    fn settings_timeout_does_not_depend_on_another_successful_read() {
        let mut worker = Worker::default();
        let token = worker.setting_writes.begin_control(&mut worker.settings, 0x23, 2, false);
        worker.setting_writes.finish_control(&mut worker.settings, 0x23, 2, token, true);
        worker.sync_settings();
        let now = Instant::now();
        worker.expire_settings(now);
        assert_eq!(worker.health.device_controls_pending.get(&0x23), Some(&2));
        worker.expire_settings(now + Duration::from_secs(11));
        assert!(worker.health.device_controls_pending.is_empty());
        assert!(worker.health.device_settings_error.is_some());
    }
    #[test]
    fn setting_readback_requires_a_new_revision_and_discards_missing_values() {
        let mut worker = Worker::default();
        let records = |revision, value| {
            BTreeMap::from([(
                0x23,
                crate::dongle_features::Setting {
                    age_ms: 60000,
                    revision,
                    value,
                },
            )])
        };
        worker.observe_settings(records(10, 0));
        let token = worker
            .setting_writes
            .begin_control(&mut worker.settings, 0x23, 2, false);
        worker
            .setting_writes
            .finish_control(&mut worker.settings, 0x23, 2, token, true);
        worker.observe_settings(records(10, 2));
        assert_eq!(worker.health.device_controls.get(&0x23), Some(&0));
        assert_eq!(worker.health.device_controls_pending.get(&0x23), Some(&2));
        worker.observe_settings(records(9, 2));
        assert_eq!(worker.health.device_controls_pending.get(&0x23), Some(&2));
        worker.observe_settings(records(11, 2));
        assert_eq!(worker.health.device_controls.get(&0x23), Some(&2));
        assert!(!worker.health.device_controls_pending.contains_key(&0x23));
        worker.observe_settings(BTreeMap::new());
        assert!(worker.health.device_controls.is_empty());
    }
    #[test]
    fn en352_needs_a_new_report_after_a_gap_even_after_a_silent_edit() {
        let control = |device_id| Command::SetDeviceControl { id: 0x37, value: 1, device_id };
        assert!(!supported(&control(None)));
        assert!(!supported(&Command::SetFeature { feature: 0x37, on: true }));
        assert!(supported(&control(Some("dongle:1:2".into()))));
        let mut worker = Worker::default();
        worker.observe_metadata(Some(("A3063".into(), "9B47".into(), "serial".into())));
        let report = |revision| BTreeMap::from([(
            0x37,
            crate::dongle_features::Setting { age_ms: 0, revision, value: 2 },
        )]);
        worker.observe_settings(report(7));
        assert_eq!(worker.setting_basis(0x37), Some(2));
        assert!(device_models::control(&worker.settings, 0x37, 1));
        let token = worker.setting_writes.begin_control(&mut worker.settings, 0x37, 1, false);
        worker.setting_writes.finish_control(&mut worker.settings, 0x37, 1, token, true);
        worker.observe_settings(report(7));
        assert_eq!(worker.health.device_controls_requested.get(&0x37), Some(&1));
        assert_eq!(worker.health.device_controls.get(&0x37), Some(&2));
        worker.observe_settings(BTreeMap::new());
        assert_eq!(worker.setting_basis(0x37), None);
        assert!(!worker.health.device_controls_requested.contains_key(&0x37));
        for revision in [6, 7] {
            worker.observe_settings(report(revision));
            assert!(!device_models::control(&worker.settings, 0x37, 1));
        }
        worker.observe_settings(report(8));
        assert!(device_models::control(&worker.settings, 0x37, 1));
    }
    #[test]
    fn gain_swipe_does_not_reappear_from_an_old_snapshot_after_a_gap() {
        let mut worker = Worker::default();
        let report = |revision, value| BTreeMap::from([(
            gain_swipe::ID,
            crate::dongle_features::Setting { age_ms: 0, revision, value },
        )]);
        worker.observe_settings(report(7, gain_swipe::OFF));
        worker.observe_settings(BTreeMap::new());
        for revision in [6, 7] {
            worker.observe_settings(report(revision, gain_swipe::ON));
            assert!(!worker.health.device_controls.contains_key(&gain_swipe::ID));
        }
        worker.observe_settings(report(8, gain_swipe::ON));
        assert_eq!(worker.health.device_controls.get(&gain_swipe::ID), Some(&gain_swipe::ON));
    }
    #[test]
    fn mixed_raw_settings_reach_health_without_enabling_unsupported_legacy_writes() {
        let mut worker = Worker::default();
        worker.observe_metadata(Some(("A3063".into(), "9A348".into(), "serial".into())));
        let mut snapshot = vec![1, 3];
        for (id, value) in [(0x24, 0x00022301u32), (0x16, 0x01050501), (0x28, 1)] {
            snapshot.push(id);
            snapshot.extend(0u32.to_le_bytes());
            snapshot.extend(1u32.to_le_bytes());
            snapshot.extend(value.to_le_bytes());
        }
        worker.observe_settings(crate::dongle_features::settings(&snapshot).unwrap());
        assert_eq!(worker.health.device_controls.len(), 3);
        assert_eq!(worker.health.device_controls[&0x24], 0x00022301);
        assert_eq!(worker.health.device_controls[&0x16], 0x01050501);
        assert_eq!(worker.health.device_controls[&0x28], 1);
        assert!(!device_models::control(&worker.settings, 0x24, 0x0200));
        assert!(!device_models::control(&worker.settings, 0x24, 0x0300));
        assert!(device_models::control(&worker.settings, 0x16, 0x0105));
        assert!(device_models::control(&worker.settings, 0x28, 2));
    }
    #[test]
    fn finder_survives_aacp_reconnect_but_never_pair_or_usb_replacement() {
        let mut worker = Worker::default();
        let mut d = DongleState {
            present: true,
            session: 10,
            pair_token: 20,
            generation: 1,
            ..Default::default()
        };
        let target = FinderTarget::of(&d);
        worker.select(&d);
        worker.health.nearby_finder.active = true;
        worker.health.nearby_finder.revision = 8;
        worker.health.case_finder.revision = 11;
        d.generation = 2;
        d.connected = false;
        assert!(target.matches(&d));
        worker.select(&d);
        assert!(worker.health.nearby_finder.active);
        assert_eq!(worker.health.nearby_finder.revision, 8);
        assert_eq!(worker.health.case_finder.revision, 11);
        d.pair_token = 21;
        assert!(!target.matches(&d));
        worker.select(&d);
        assert!(!worker.health.nearby_finder.active);
        assert_eq!(worker.health.case_finder.revision, 0);
        d.session = 11;
        assert!(!target.matches(&d));
    }
    #[test]
    fn mode_confirmation_waits_for_a_new_device_report_not_cached_bytes() {
        let mut worker = Worker::default();
        let report = |revision| {
            Some(Cached {
                age_ms: 0,
                revision,
                packet: vec![4, 0, 4, 0, 9, 0, 0x2c, 1, 1, 0, 0],
            })
        };
        worker.observe_mode(2, report(7));
        assert_eq!(worker.modes.state().hearing_enabled, Some(true));
        worker.mode_fences[0] = Some(7);
        worker.observe_mode(2, report(7));
        assert_eq!(worker.modes.state().hearing_enabled, None);
        worker.observe_mode(2, report(6));
        assert_eq!(worker.modes.state().hearing_enabled, None);
        worker.observe_mode(2, None);
        assert_eq!(worker.modes.state().hearing_enabled, None);
        worker.observe_mode(2, report(8));
        assert_eq!(worker.modes.state().hearing_enabled, Some(true));
        assert!(worker.mode_fences[0].is_none());
        worker.mode_fences[0] = Some(u32::MAX);
        worker.observe_mode(2, report(1));
        assert_eq!(worker.modes.state().hearing_enabled, Some(true));
    }
    #[test]
    fn confirmed_hearing_mode_resists_delayed_reports_until_a_new_connection() {
        let mut worker = Worker::default();
        let report = |revision, enabled| Some(Cached {
            age_ms: 0, revision,
            packet: vec![4, 0, 4, 0, 9, 0, 0x2c, 1, enabled, 0, 0],
        });
        worker.observe_mode(2, report(7, 2));
        worker.mode_fences[0] = Some(7);
        worker.observe_mode(2, report(8, 1));
        worker.sync_modes();
        assert_eq!(worker.health.hearing_aid_enabled, Some(true));
        let confirmed = worker.health.hearing_aid_revision;
        for revision in [7, 8, 0x8000_0008] {
            worker.observe_mode(2, report(revision, 2));
            worker.sync_modes();
            assert_eq!(worker.health.hearing_aid_enabled, Some(true));
            assert_eq!(worker.health.hearing_aid_revision, confirmed);
            assert_eq!(worker.mode_revisions[0], Some(8));
            assert_eq!(worker.cached_revisions[0], Some(8));
        }
        worker.observe_mode(2, None);
        worker.observe_mode(2, report(7, 2));
        assert_eq!(worker.modes.state().hearing_enabled, None);
        assert_eq!(worker.cached_revisions[0], None);
        worker.observe_mode(2, report(9, 2));
        assert_eq!(worker.modes.state().hearing_enabled, Some(false));
        worker.select(&DongleState { session: 1, generation: 1, ..Default::default() });
        worker.observe_mode(2, report(1, 1));
        assert_eq!(worker.modes.state().hearing_enabled, Some(true));
    }
    #[test]
    fn a_different_cache_slot_cannot_supply_a_missing_hearing_report() {
        let mut worker = Worker::default();
        worker.mode_fences[0] = Some(7);
        worker.observe_mode(2, None);
        worker.observe_mode(3, Some(Cached {
            age_ms: 0, revision: 8,
            packet: vec![4, 0, 4, 0, 9, 0, 0x2c, 1, 1, 0, 0],
        }));
        assert_eq!(worker.modes.state().hearing_enabled, None);
        assert_eq!(worker.mode_fences[0], Some(7));
    }
    #[test]
    fn hardware_wait_survives_case_disconnect_but_not_pair_or_usb_replacement() {
        let target = Target {
            session: 4,
            generation: 10,
            pair: 0,
        };
        let ear = ntpods_ipc::HardwareDiagnosticEar {
            measured_at_unix_seconds: 1,
            first_use_unix_seconds: None,
            general: 0,
            measurement: 0,
            component_failures: None,
            unknown_bits: 0,
        };
        let baseline = ntpods_ipc::HardwareDiagnostics {
            read_at_unix_seconds: 2,
            left: ear,
            right: ear,
        };
        for same_board in [false, true] {
            let check = Check {
                coordinator: hardware_check::Coordinator::start(8, target.id(), baseline, 0).unwrap(),
                session: 4,
                peer: [1, 2, 3, 4, 5, 6],
                target: target.id(),
                id: 8,
                epoch: 0,
                started: Instant::now(),
                last_read: Instant::now(),
            };
            let mut worker = Worker {
                target,
                check: Some(check),
                ..Default::default()
            };
            let d = DongleState {
                present: true,
                session: 4,
                generation: 11,
                ..Default::default()
            };
            worker.select(&d);
            assert!(worker.check.as_ref().unwrap().coordinator.is_active());
            assert_eq!(worker.check.as_ref().unwrap().peer, [1, 2, 3, 4, 5, 6]);
            assert_eq!(worker.target.generation, 11);
            let mut changed = d;
            if same_board {
                changed.pair_token = 91;
                changed.paired_device_id = crate::dongle_protocol::paired_device_id([9; 6]);
            } else {
                changed.session += 1;
            }
            worker.select(&changed);
            assert!(worker.check.is_none());
        }
    }
    #[test]
    fn operation_guard_stops_stale_cancelled_timed_out_and_competing_work() {
        let target = Target {
            session: 1,
            generation: 2,
            pair: 0,
        };
        let d = DongleState {
            present: true,
            connected: true,
            controls_ready: true,
            session: 1,
            generation: 2,
            ..Default::default()
        };
        assert!(request_gate(&d, target, false, false).is_ok());
        assert!(request_gate(&d, target, true, false)
            .unwrap_err()
            .contains("cancelled"));
        assert!(request_gate(&d, target, false, true)
            .unwrap_err()
            .contains("timed out"));
        for changed in [
            DongleState {
                generation: 3,
                ..d.clone()
            },
            DongleState {
                microphone_active: true,
                ..d.clone()
            },
            DongleState {
                pending: true,
                ..d.clone()
            },
            DongleState {
                connected: false,
                ..d.clone()
            },
        ] {
            assert!(request_gate(&changed, target, false, false).is_err());
        }
    }
    #[test]
    fn rejected_reads_persist_but_cannot_replace_a_later_completion() {
        let target = Target {
            session: 1,
            generation: 2,
            pair: 0,
        };
        let mut worker = Worker {
            target,
            ..Default::default()
        };
        let rejected = Instant::now();
        worker.reject(Notice {
            target,
            command: Command::GetHearingAid,
            error: "Stop recording first.".into(),
            at: rejected,
        });
        assert_eq!(
            worker.health.hearing_aid_error.as_deref(),
            Some("Stop recording first.")
        );
        pending(&mut worker.health, &Command::GetHearingAid, false, None);
        worker.finished[0] = Some(rejected + Duration::from_millis(1));
        worker.reject(Notice {
            target,
            command: Command::GetHearingAid,
            error: "Old busy error.".into(),
            at: rejected,
        });
        assert!(worker.health.hearing_aid_error.is_none());
    }
    #[test]
    fn missing_or_changed_metadata_invalidates_cached_edit_permission() {
        let mut worker = Worker::default();
        worker.observe_metadata(Some((
            "A3063".into(),
            "9A348".into(),
            "private serial".into(),
        )));
        worker.health.hearing_aid_editable = true;
        worker.observe_metadata(None);
        assert!(worker.health.model.is_empty());
        assert!(worker.health.firmware.is_empty());
        assert!(!worker.health.hearing_aid_editable);
        assert!(!worker.hearing_supported());
    }
    #[test]
    fn session_and_generation_reject_old_or_ambiguous_targets() {
        let target = Target {
            session: 5,
            generation: 3,
            pair: 0,
        };
        let mut d = DongleState {
            present: true,
            session: 5,
            generation: 3,
            ..Default::default()
        };
        assert!(target.matches(&d));
        d.generation += 1;
        assert!(!target.matches(&d));
        d.generation = 3;
        d.session += 1;
        assert!(!target.matches(&d));
        d.session = 5;
        d.ambiguous = true;
        assert!(!target.matches(&d));
    }
    #[test]
    fn self_check_requires_exact_firmware_fresh_case_and_idle_routes() {
        let h = DongleHealthState {
            model: "A3063".into(),
            firmware: "9A348".into(),
            earbuds_in_case: Some(true),
            ..Default::default()
        };
        let d = DongleState::default();
        assert!(check_gate(&h, Some(30_000), &d, true).is_ok());
        for age in [None, Some(30_001)] {
            assert!(check_gate(&h, age, &d, true).is_err());
        }
        assert!(check_gate(&h, Some(0), &d, false).is_err());
        for state in [
            DongleState {
                microphone_active: true,
                ..d.clone()
            },
            DongleState {
                usb_playback: true,
                ..d.clone()
            },
            DongleState {
                streaming: true,
                ..d.clone()
            },
            DongleState {
                phone_connected: true,
                ..d.clone()
            },
        ] {
            assert!(check_gate(&h, Some(0), &state, true).is_err());
        }
        for changed in [
            DongleHealthState {
                model: "unknown".into(),
                ..h.clone()
            },
            DongleHealthState {
                firmware: "9A999".into(),
                ..h.clone()
            },
            DongleHealthState {
                earbuds_in_case: None,
                ..h.clone()
            },
            DongleHealthState {
                earbuds_in_case: Some(false),
                ..h.clone()
            },
        ] {
            assert!(check_gate(&changed, Some(0), &d, true).is_err());
        }
    }
    #[test]
    fn target_change_discards_profiles_and_mode_reports() {
        let mut worker = Worker::default();
        let d = DongleState {
            present: true,
            session: 1,
            generation: 3,
            ..Default::default()
        };
        worker.select(&d);
        worker.health.model = "A3063".into();
        worker.health.hearing_aid_editable = true;
        worker.modes.observe(&[4, 0, 4, 0, 9, 0, 0x2c, 1, 1, 0, 0]);
        worker.select(&DongleState { generation: 4, ..d });
        assert!(worker.health.model.is_empty());
        assert!(!worker.health.hearing_aid_editable);
        assert!(worker.modes.state().hearing_enabled.is_none());
    }
    #[test]
    fn nested_or_unrelated_commands_are_not_forwarded() {
        assert!(!supported(&Command::GetLoudSoundReduction));
        assert!(!supported(&Command::DongleControl {
            session: 1,
            generation: 2,
            opcode: 1,
            argument: 0
        }));
        assert!(supported(&Command::GetHardwareDiagnostics));
    }
}
