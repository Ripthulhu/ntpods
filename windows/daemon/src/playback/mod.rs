//! AAC and Apple AAC-ELD playback through the AirPods AudioSink driver.
mod aac_protocol;
mod adaptive;
mod buffer;
mod capabilities;
mod codec;
mod continuity;
mod coordination;
mod encoder;
mod engine_period;
mod fractional;
mod link;
mod pcm;
pub(crate) mod phone_return;
mod protocol;
mod render;
mod scheduling;
mod selection;
mod session;
mod settings;
mod spatial;
mod spatial_path;
mod swipe_idle;
mod timing;
mod wifi;

use crate::{bt, driver::Driver, Ctx};
pub use buffer::{
    begin_automatic_pause, feedback_requested, set as set_buffer, stop as stop_buffer,
    Active as BufferActive, AutomaticPause,
};
use codec::{AudioEncoder, EldRtpClock, MediaPackets, Mode};
use link::LinkBudget;
use ntpods_ipc::{PlaybackBitrate, PlaybackLinkSettings, PlaybackMode};
#[cfg(test)]
use pcm::MAX_READ_BYTES;
use pcm::{FrameAssembler, FrameClock};
use render::Render;
pub use selection::{load as load_selection, Selection};
use selection::{MicRestart, RestartOutcome, RestartOwner};
use session::Session;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

struct Reset(SyncSender<io::Result<()>>);
struct Control {
    address: u64,
    intent: u64,
    reset: SyncSender<Reset>,
    stop: Arc<AtomicBool>,
    windows_suspended: bool,
    companion_return: Option<Instant>,
}
static CONTROL: Mutex<Option<Control>> = Mutex::new(None);
static NATIVE_ADDRESS: AtomicU64 = AtomicU64::new(0);
static STARTUP_REPAIR: Mutex<Option<StartupRepair>> = Mutex::new(None);

#[derive(Clone, Copy, PartialEq, Eq)]
enum StartupRepairPhase {
    Pending,
    Draining,
    Ready,
    Finished,
}

struct StartupRepair {
    address: u64,
    intent: u64,
    phase: StartupRepairPhase,
}

fn queue_startup_repair(
    repair: &mut Option<StartupRepair>,
    address: u64,
    intent: u64,
    current: bool,
) -> bool {
    if !current
        || intent & 1 == 0
        || repair
            .as_ref()
            .is_some_and(|repair| repair.address == address && repair.intent == intent)
    {
        return false;
    }
    *repair = Some(StartupRepair {
        address,
        intent,
        phase: StartupRepairPhase::Pending,
    });
    true
}

fn transition_startup_repair(
    repair: &mut Option<StartupRepair>,
    address: u64,
    intent: u64,
    current: bool,
    from: StartupRepairPhase,
    to: StartupRepairPhase,
) -> bool {
    let Some(repair) = repair.as_mut() else {
        return false;
    };
    if !current || repair.address != address || repair.intent != intent || repair.phase != from {
        return false;
    }
    repair.phase = to;
    true
}

pub fn startup_repair_pending(address: u64, intent: u64) -> bool {
    STARTUP_REPAIR
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|repair| {
            repair.address == address
                && repair.intent == intent
                && matches!(
                    repair.phase,
                    StartupRepairPhase::Pending | StartupRepairPhase::Draining
                )
        })
}

pub fn take_startup_repair(address: u64, intent: u64) -> bool {
    transition_startup_repair(
        &mut STARTUP_REPAIR.lock().unwrap(),
        address,
        intent,
        bt::audio_request_is_current(intent),
        StartupRepairPhase::Pending,
        StartupRepairPhase::Draining,
    )
}

/// Reopen playback only after the control owner has closed the previous session.
pub fn finish_startup_repair(address: u64, intent: u64, closed: bool) {
    transition_startup_repair(
        &mut STARTUP_REPAIR.lock().unwrap(),
        address,
        intent,
        closed && bt::audio_request_is_current(intent),
        StartupRepairPhase::Draining,
        StartupRepairPhase::Ready,
    );
}

pub fn active_address() -> Option<u64> {
    let address = NATIVE_ADDRESS.load(Ordering::Acquire);
    (address != 0).then_some(address)
}

pub fn windows_audio_suspended(address: u64) -> bool {
    CONTROL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|control| control.address == address && control.windows_suspended)
}

pub(crate) fn route_hold(ctx: &Ctx) -> Option<Instant> {
    ctx.auto_pause.lock().unwrap().phone_return.held_since()
}

pub(crate) fn companion_acquired(address: u64, intent: u64) {
    if let Some(control) = CONTROL.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        if control.address == address && control.intent == intent && !control.windows_suspended {
            control.companion_return = Some(Instant::now());
        }
    }
}

struct VolumeWatch<'a> {
    render: &'a Render,
    generation: u32,
    companion: bool,
    returned: Instant,
    deadline: Instant,
}

impl Drop for VolumeWatch<'_> {
    fn drop(&mut self) {
        // Stream exit and a second takeover can precede the private GET.
        if Instant::now() <= self.deadline {
            self.render.cancel_return_volume(self.generation);
        }
    }
}

fn refresh_return_volume<'a>(
    ctx: &Ctx,
    address: u64,
    intent: u64,
    render: &'a Render,
    generation: u32,
    pending: &mut Option<render::ReturnVolume>,
) -> Option<VolumeWatch<'a>> {
    let current = pending.take_if(|p| p.due(Instant::now()))?;
    let companion = current.companion;
    let returned = current.returned;
    let mut next = Some(current);
    let request = render.return_volume_request(&mut next, generation);
    let guards = return_volume_guards(ctx, address, intent, companion, returned)?;
    *pending = next;
    let accepted = render.submit_return_volume(&request?, guards);
    let watch = accepted.then(|| VolumeWatch {
        render, generation, companion, returned, deadline: Instant::now() + Duration::from_millis(250),
    });
    crate::log(&format!("playback: phone return volume refresh accepted={accepted}"));
    watch
}

fn return_volume_guards(
    ctx: &Ctx, address: u64, intent: u64, companion: bool, returned: Instant,
) -> Option<impl Sized + '_> {
    // These checks run on the audio thread. Contention with a control change
    // forfeits the refresh rather than delaying playback or guessing ownership.
    let actions = ctx.companion_actions.try_lock().ok()?;
    let mic = ctx.mic_preference.try_lock().ok()?;
    let duck = ctx.conv_duck.try_lock().ok()?;
    let state = ctx.state.try_lock().ok()?;
    let route = ctx.auto_pause.try_lock().ok()?;
    let peer = ctx.companion.try_lock().ok()?;
    if address != 0 && ctx.mac() == address && active_address() == Some(address)
        && ctx.connect_requested.audio_requested() && bt::audio_request_is_current(intent)
        && !ctx.shutting_down.load(Ordering::Acquire) && !ctx.user_disconnected.load(Ordering::Acquire)
        && state.connected && !state.link_stale && state.playback_native_driver
        && state.playback_state == "ready" && state.playback_mode != PlaybackMode::Windows
        && !state.dongle.selected && !state.conversation_ducking && !duck.in_progress()
        && !ctx.capture_active.load(Ordering::Acquire) && !ctx.mic_on.load(Ordering::Acquire)
        && ctx.hq_mic_quiet.load(Ordering::Acquire)
        && !state.mic_capture_active && !state.mic_uplink_active
        && !matches!(state.mic_state.as_str(), "starting" | "capturing" | "stopping" | "recovering")
        && route.phone_return.volume_current(returned)
        && route.allows_return_volume(companion) && peer.allows_windows_audio(address)
    {
        return Some((actions, mic, duck, state, route, peer));
    }
    None
}

fn set_windows_suspended(address: u64, intent: u64, suspended: bool) {
    if let Some(control) = CONTROL.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        if control.address == address && control.intent == intent {
            control.windows_suspended = suspended;
        }
    }
}

pub fn owns_sink(address: u64) -> bool {
    address != 0
        && (NATIVE_ADDRESS.load(Ordering::Acquire) == address
            || crate::driver::native_audio_bound(address))
}

pub fn start(ctx: Ctx) {
    let bound = crate::driver::native_audio_bound(ctx.mac());
    {
        let mut selected = ctx.playback_selection.lock().unwrap();
        selected.bitrates = selection::load_bitrates();
        selected.link = selection::load_link();
        selected.game_mode = selection::load_game_mode();
        let mut state = ctx.state.lock().unwrap();
        state.playback_available = bound;
        state.playback_native_driver = bound;
        state.playback_preferred_mode = Some(selected.mode);
        state.playback_aac_bitrate = selected.bitrates[0];
        state.playback_aac_eld_bitrate = selected.bitrates[1];
        state.playback_link = Some(selected.link);
        selected.game_mode.publish(&mut state);
    }
    thread::spawn(move || {
        manage(&ctx);
        ctx.playback_done.store(true, Ordering::Release);
    });
}

pub fn set_bitrate(
    ctx: &Ctx,
    mode: PlaybackMode,
    bitrate: PlaybackBitrate,
    expected: (u64, u64, [PlaybackBitrate; 2]),
) {
    {
        let _preference = ctx.mic_preference.lock().unwrap();
        let mut selected = ctx.playback_selection.lock().unwrap();
        let mut state = ctx.state.lock().unwrap();
        if ctx.shutting_down.load(Ordering::Acquire)
            || bt::playback_intent() != expected.0
            || selected.revision != expected.1
            || selected.bitrates != expected.2
        {
            return;
        }
        let busy = selection::microphone_busy(
            &state,
            ctx.capture_active.load(Ordering::Acquire),
            ctx.mic_on.load(Ordering::Acquire),
        );
        let active = (state.playback_state == "ready").then_some(state.playback_mode);
        let affects_playback = selected.uses_bitrate(mode, active);
        match if state.playback_buffer_target_ms.is_some() {
            Err(io::Error::other(
                "Restore the buffer trial before changing playback.",
            ))
        } else {
            selected.change_bitrate(mode, bitrate, active, busy, selection::save_bitrates)
        } {
            Ok(changed) => {
                state.playback_aac_bitrate = selected.bitrates[0];
                state.playback_aac_eld_bitrate = selected.bitrates[1];
                if changed && affects_playback {
                    state.playback_error = None;
                    state.playback_bitrate_kbps = None;
                    state.playback_state = if selected.cancel.is_some() {
                        "stopping"
                    } else if state.connected && ctx.connect_requested.audio_requested() {
                        "starting"
                    } else {
                        "disconnected"
                    }
                    .into();
                }
            }
            Err(error) => state.playback_error = Some(error.to_string()),
        }
    }
    ctx.push_state();
}

pub fn set_link(
    ctx: &Ctx,
    settings: PlaybackLinkSettings,
    expected: (u64, u64, [PlaybackBitrate; 2]),
) {
    {
        let _preference = ctx.mic_preference.lock().unwrap();
        let mut selected = ctx.playback_selection.lock().unwrap();
        let mut state = ctx.state.lock().unwrap();
        if ctx.shutting_down.load(Ordering::Acquire)
            || bt::playback_intent() != expected.0
            || selected.revision != expected.1
            || selected.bitrates != expected.2
        {
            return;
        }
        let active = (state.playback_state == "ready").then_some(state.playback_mode);
        let affects_playback = selected.uses_link(active);
        let busy = selection::microphone_busy(
            &state,
            ctx.capture_active.load(Ordering::Acquire),
            ctx.mic_on.load(Ordering::Acquire),
        );
        let result = if state.playback_buffer_target_ms.is_some() {
            Err(io::Error::other(
                "Restore the buffer trial before changing playback.",
            ))
        } else {
            selected.change_link(settings, active, busy, selection::save_link)
        };
        match result {
            Ok(changed) => {
                state.playback_link = Some(selected.link);
                if changed && affects_playback {
                    state.playback_error = None;
                    state.playback_bitrate_kbps = None;
                    state.playback_state = if selected.cancel.is_some() {
                        "stopping"
                    } else if state.connected && ctx.connect_requested.audio_requested() {
                        "starting"
                    } else {
                        "disconnected"
                    }
                    .into();
                }
            }
            Err(error) => state.playback_error = Some(error.to_string()),
        }
    }
    ctx.push_state();
}

pub fn set_game_mode(
    ctx: &Ctx,
    enabled: bool,
    target_ms: Option<u16>,
    adaptive: Option<bool>,
    expected: (u64, u64, [PlaybackBitrate; 2]),
) {
    {
        let _preference = ctx.mic_preference.lock().unwrap();
        let mut selected = ctx.playback_selection.lock().unwrap();
        let mut state = ctx.state.lock().unwrap();
        if ctx.shutting_down.load(Ordering::Acquire)
            || bt::playback_intent() != expected.0
            || selected.revision != expected.1
            || selected.bitrates != expected.2
        {
            return;
        }
        let busy = selection::microphone_busy(
            &state,
            ctx.capture_active.load(Ordering::Acquire),
            ctx.mic_on.load(Ordering::Acquire),
        );
        let result = if state.playback_buffer_target_ms.is_some() {
            Err(io::Error::other(
                "Restore the buffer trial before changing playback.",
            ))
        } else {
            selected.change_game_mode(
                enabled,
                target_ms,
                adaptive,
                busy,
                selection::save_game_mode,
            )
        };
        match result {
            Ok(changed) => {
                selected.game_mode.publish(&mut state);
                if changed {
                    state.playback_error = None;
                }
            }
            Err(error) => state.playback_error = Some(error.to_string()),
        }
    }
    ctx.push_state();
}

pub fn set_mode(ctx: &Ctx, mode: Option<PlaybackMode>, expected: (u64, u64, [PlaybackBitrate; 2])) {
    let result = {
        let _preference = ctx.mic_preference.lock().unwrap();
        let mut selected = ctx.playback_selection.lock().unwrap();
        let mut state = ctx.state.lock().unwrap();
        if ctx.shutting_down.load(Ordering::Acquire)
            || bt::playback_intent() != expected.0
            || selected.revision != expected.1
            || selected.bitrates != expected.2
        {
            return;
        }
        let retry = mode.is_none()
            || state.playback_state == "error"
            || mode.is_some_and(|mode| mode != state.playback_mode);
        let mode = mode.unwrap_or(selected.mode);
        let busy = selection::microphone_busy(
            &state,
            ctx.capture_active.load(Ordering::Acquire),
            ctx.mic_on.load(Ordering::Acquire),
        );
        match if !state.playback_native_driver {
            Err(io::Error::other(
                "The NTPods playback driver is not installed for these AirPods.",
            ))
        } else if state.playback_buffer_target_ms.is_some() {
            Err(io::Error::other(
                "Restore the buffer trial before changing playback.",
            ))
        } else {
            selected.change(mode, retry, busy, selection::save)
        } {
            Ok(true) => {
                state.playback_mode = mode;
                state.playback_preferred_mode = Some(mode);
                state.playback_error = None;
                state.playback_state = if selected.cancel.is_some() {
                    "stopping"
                } else if state.connected && ctx.connect_requested.audio_requested() {
                    "starting"
                } else {
                    "disconnected"
                }
                .into();
                Ok(())
            }
            Ok(false) => Ok(()),
            Err(error) => {
                state.playback_error = Some(error.to_string());
                Err(error)
            }
        }
    };
    ctx.push_state();
    if let Err(error) = result {
        crate::log(&format!("playback selection: {error}"));
    }
}

fn publication_current(
    current_revision: u64,
    revision: u64,
    current_address: u64,
    address: u64,
    current_intent: bool,
) -> bool {
    current_revision == revision && current_address == address && current_intent
}

fn publish(
    ctx: &Ctx,
    address: u64,
    revision: u64,
    intent: u64,
    name: &str,
    error: Option<String>,
    active: Option<(Mode, Option<u32>)>,
) {
    let current = {
        let selected = ctx.playback_selection.lock().unwrap();
        let mut state = ctx.state.lock().unwrap();
        if !publication_current(
            selected.revision,
            revision,
            ctx.mac(),
            address,
            bt::audio_request_is_current(intent),
        ) {
            false
        } else {
            state.playback_state = name.into();
            state.playback_error = error;
            state.playback_bitrate_kbps = active.and_then(|(_, bitrate)| bitrate);
            if name != "ready" {
                state.playback_delay_reporting = false;
                state.playback_delay_tenths_ms = None;
            }
            if let Some((mode, _)) = active {
                state.playback_mode = mode.selection();
            }
            if name == "ready" && ctx.connect_requested.audio_requested() {
                ctx.case_return.lock().unwrap().record_owned_playback(
                    address,
                    ctx.connect_requested.snapshot(),
                    ctx.mic_clock.elapsed().as_millis() as u64,
                );
            }
            true
        }
    };
    if current {
        ctx.push_state();
    }
}

fn publish_delay(
    ctx: &Ctx,
    address: u64,
    revision: u64,
    intent: u64,
    reporting: bool,
    delay: Option<u16>,
) {
    let changed = {
        let selected = ctx.playback_selection.lock().unwrap();
        let mut state = ctx.state.lock().unwrap();
        if !publication_current(
            selected.revision,
            revision,
            ctx.mac(),
            address,
            bt::audio_request_is_current(intent),
        ) {
            return;
        }
        let changed =
            state.playback_delay_reporting != reporting || state.playback_delay_tenths_ms != delay;
        state.playback_delay_reporting = reporting;
        state.playback_delay_tenths_ms = delay;
        changed
    };
    if changed {
        ctx.push_state();
    }
}

fn availability(ctx: &Ctx, address: u64, bound: bool) {
    let changed = {
        let mut state = ctx.state.lock().unwrap();
        if ctx.mac() != address {
            return;
        }
        let changed = state.playback_available != bound || state.playback_native_driver != bound;
        state.playback_available = bound;
        state.playback_native_driver = bound;
        if !bound {
            state.playback_state = "unavailable".into();
        }
        changed
    };
    if changed {
        ctx.push_state();
    }
}

fn connection_poll_due(now: Instant, next_poll: Instant, intent: u64, polled_intent: u64) -> bool {
    now >= next_poll || intent != polled_intent
}

fn playback_link_ready(
    connected: bool,
    audio_requested: bool,
    user_disconnected: bool,
    release: impl FnOnce(),
) -> bool {
    if !audio_requested || user_disconnected {
        release();
        return false;
    }
    // A failed poll already released the reader. A session retry also waits for
    // a fresh poll, but keeps the muted reader open for existing WASAPI clients.
    connected
}

fn retry_playback(error: &io::Error, release: impl FnOnce()) -> bool {
    let recovery = playback_recovery(error);
    if error.kind() != io::ErrorKind::Interrupted && recovery != Some(PlaybackRecovery::Session) {
        release();
    }
    recovery.is_some()
}

fn local_stall(result: &io::Result<()>) -> bool {
    matches!(
        result.as_ref().err().and_then(io::Error::get_ref)
            .and_then(|error| error.downcast_ref::<PlaybackStall>()),
        Some(PlaybackStall::PcmOverrun | PlaybackStall::DeadlineMiss)
    )
}

impl RestartOwner {
    fn current(self, ctx: &Ctx, revision: u64) -> bool {
        self.address == ctx.mac() && self.revision == revision
            && bt::audio_request_is_current(self.intent)
            && ctx.connect_requested.is_current(self.connection)
            && ctx.connect_requested.audio_requested()
            && !ctx.shutting_down.load(Ordering::Acquire)
            && !ctx.user_disconnected.load(Ordering::Acquire)
    }
}

impl MicRestart {
    fn request(&mut self, mic: &crate::mic_lifecycle::Lifecycle) -> Option<Receiver<RestartOutcome>> {
        if !mic.drained_for_playback_reset() || self.ready.is_some() {
            return None;
        }
        let (ready, receipt) = mpsc::sync_channel(1);
        self.ready = Some(ready);
        Some(receipt)
    }

    fn admits(&self, owner: RestartOwner) -> bool {
        self.owner == owner && self.ready.is_some()
    }

    fn suspend(ready: &mut Option<SyncSender<RestartOutcome>>) {
        // The Windows suspend barrier needs the receiver to keep draining.
        if let Some(ready) = ready.take() {
            let _ = ready.try_send(RestartOutcome::Suspended);
        }
    }

    fn confirm(
        ready: &mut Option<SyncSender<RestartOutcome>>,
        streams: u32,
        active: bool,
        current: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        // A live producer also needs an accepted START and a successful prime.
        if streams == 0 || active {
            if let Some(ready) = ready.take() {
                current()?;
                let _ = ready.try_send(RestartOutcome::Ready);
            }
        }
        Ok(())
    }
}

impl RestartOutcome {
    pub(crate) fn apply(self, mic: &mut crate::mic_lifecycle::Lifecycle, now: u64) {
        match self {
            Self::Suspended => mic.set_windows_suspended(true),
            Self::Ready => mic.reset_completed(now, true),
            Self::Failed => mic.reset_completed(now, false),
        }
    }
}

pub(crate) fn mic_restart_pending(ctx: &Ctx, selected: &Selection) -> bool {
    selected.mic_restart.as_ref()
        .is_some_and(|restart| restart.owner.current(ctx, selected.revision))
}

// Only the next session for this selection may replace the lost reset handler.
// Wait without holding the playback or microphone locks, just as for an in-place reset.
pub(crate) fn reset_after_stall(ctx: &Ctx, mic: &crate::mic_lifecycle::Lifecycle) -> Option<RestartOutcome> {
    let (owner, receipt) = {
        let mut selected = ctx.playback_selection.lock().unwrap();
        let revision = selected.revision;
        let restart = selected.mic_restart.as_mut()?;
        if !restart.owner.current(ctx, revision) {
            selected.mic_restart = None;
            return Some(RestartOutcome::Failed);
        }
        let Some(receipt) = restart.request(mic) else {
            selected.mic_restart = None;
            return Some(RestartOutcome::Failed);
        };
        (restart.owner, receipt)
    };
    let outcome = receipt.recv_timeout(Duration::from_secs(8)).unwrap_or(RestartOutcome::Failed);
    let mut selected = ctx.playback_selection.lock().unwrap();
    if selected.mic_restart.as_ref().is_some_and(|restart| restart.owner == owner) {
        selected.mic_restart = None;
    }
    Some(if owner.current(ctx, selected.revision)
        && ctx.state.lock().unwrap().playback_state == "ready"
    {
        outcome
    } else {
        RestartOutcome::Failed
    })
}

#[test]
fn session_retry_keeps_the_reader_until_the_link_is_rechecked() {
    let now = Instant::now();
    let next_poll = now + Duration::from_secs(1);
    for stall in [
        PlaybackStall::PcmOverrun,
        PlaybackStall::DeadlineMiss,
        PlaybackStall::LinkUnconfirmed,
    ] {
        let mut released = false;
        let mut release = || released = true;
        assert!(retry_playback(&io::Error::other(stall), &mut release));
        for tick in 0..20 {
            let now = now + Duration::from_millis(tick * 50);
            assert!(!connection_poll_due(now, next_poll, 3, 3));
            assert!(!playback_link_ready(false, true, false, &mut release));
        }
        assert!(connection_poll_due(next_poll, next_poll, 3, 3));
        assert!(playback_link_ready(true, true, false, release));
        assert!(!released);
    }
}

#[test]
fn cancellation_during_retry_and_endpoint_loss_release_the_reader() {
    for (requested, disconnected) in [(false, false), (true, true)] {
        let mut released = false;
        assert!(!playback_link_ready(false, requested, disconnected, || {
            released = true
        }));
        assert!(released);
    }
    for kind in [io::ErrorKind::NotConnected, io::ErrorKind::ConnectionReset] {
        let mut released = false;
        assert!(retry_playback(&io::Error::from(kind), || released = true));
        assert!(released);
    }
}

fn manage(ctx: &Ctx) {
    let mut address = 0;
    let mut render: Option<Render> = None;
    let mut attempted = None;
    let mut next_poll = Instant::now();
    let mut polled_intent = bt::playback_intent();
    let mut connected = false;
    while !ctx.shutting_down.load(Ordering::Acquire) {
        if ctx.mac() != address {
            release_render(&mut render);
            address = ctx.mac();
            attempted = None;
            next_poll = Instant::now();
        }
        let intent = bt::playback_intent();
        if transition_startup_repair(
            &mut STARTUP_REPAIR.lock().unwrap(),
            address,
            intent,
            bt::audio_request_is_current(intent),
            StartupRepairPhase::Ready,
            StartupRepairPhase::Finished,
        ) {
            attempted = None;
            next_poll = Instant::now();
        }
        if connection_poll_due(Instant::now(), next_poll, intent, polled_intent) {
            // A new request must not wait on the previous request's cached link state.
            polled_intent = intent;
            if render
                .as_ref()
                .is_some_and(|render| render.status().is_err())
            {
                release_render(&mut render);
                attempted = None;
            }
            let bound = address != 0 && crate::driver::native_audio_bound(address);
            availability(ctx, address, bound);
            connected = bound
                && ctx.connect_requested.audio_requested()
                && !ctx.user_disconnected.load(Ordering::Acquire)
                && bt::is_connected(address);
            if !connected {
                release_render(&mut render);
                attempted = None;
                if bound {
                    let revision = ctx.playback_selection.lock().unwrap().revision;
                    publish(
                        ctx,
                        address,
                        revision,
                        bt::playback_intent(),
                        "disconnected",
                        None,
                        None,
                    );
                }
            }
            next_poll = Instant::now() + Duration::from_secs(1);
        }
        if !playback_link_ready(
            connected,
            ctx.connect_requested.audio_requested(),
            ctx.user_disconnected.load(Ordering::Acquire),
            || release_render(&mut render),
        ) {
            connected = false;
            thread::sleep(Duration::from_millis(50));
            continue;
        }
        // A phone can start between passive adoption and the playback worker
        // opening signaling. Defer without consuming this selection's retry.
        if !ctx.connect_requested.explicit() && !crate::automatic_route_available(ctx, address) {
            thread::sleep(Duration::from_millis(100));
            continue;
        }
        let request = {
            let _preference = ctx.mic_preference.lock().unwrap();
            let mut selected = ctx.playback_selection.lock().unwrap();
            let mut state = ctx.state.lock().unwrap();
            let intent = bt::playback_intent();
            let owner = RestartOwner {
                address, intent, revision: selected.revision,
                connection: ctx.connect_requested.snapshot(),
            };
            let drained_restart = selected.mic_restart.as_ref()
                .is_some_and(|restart| restart.admits(owner));
            if ctx.mac() != address
                || startup_repair_pending(address, intent)
                || ctx
                    .pending_audio_disconnect
                    .lock()
                    .unwrap()
                    .blocks_playback()
                || !selected.should_attempt(
                    selection::attempted_revision(attempted, intent),
                    ctx.shutting_down.load(Ordering::Acquire),
                    &state,
                    drained_restart,
                    ctx.mic_on.load(Ordering::Acquire),
                    ctx.connect_requested.audio_requested(),
                )
            {
                None
            } else {
                let cancel = Arc::new(AtomicBool::new(false));
                selected.cancel = Some(cancel.clone());
                attempted = Some((selected.revision, intent));
                state.playback_state = "starting".into();
                state.playback_error = None;
                state.playback_mode = selected.mode;
                state.playback_bitrate_kbps = None;
                let mic_ready = if drained_restart {
                    selected.mic_restart.as_mut().and_then(|restart| restart.ready.take())
                } else {
                    selected.mic_restart = None;
                    None
                };
                Some((
                    selected.mode,
                    selected.bitrates,
                    selected.link,
                    cancel,
                    owner,
                    mic_ready,
                ))
            }
        };
        let Some((mode, bitrates, link_settings, cancel, owner, mic_ready)) = request else {
            thread::sleep(Duration::from_millis(50));
            continue;
        };
        let RestartOwner { intent, revision, .. } = owner;
        ctx.push_state();
        let result = (|| {
            if render.is_none() {
                render = Some(Render::open(address)?);
            }
            let render = render.as_ref().unwrap();
            NATIVE_ADDRESS.store(address, Ordering::Release);
            let driver = ctx.shared_driver.open(address)?;
            let mode = Mode::from_selection(mode)
                .ok_or_else(|| io::Error::other("Select AAC or AAC-ELD."))?;
            run(
                ctx,
                driver,
                address,
                render,
                cancel,
                mode,
                bitrates,
                link_settings,
                intent,
                mic_ready,
                |mode, kbps| {
                    publish(
                        ctx,
                        address,
                        revision,
                        intent,
                        if kbps.is_some() { "ready" } else { "starting" },
                        None,
                        Some((mode, kbps)),
                    );
                },
                |reporting, delay| publish_delay(ctx, address, revision, intent, reporting, delay),
                |stalled| {
                    if stalled {
                        let mut selected = ctx.playback_selection.lock().unwrap();
                        let state = ctx.state.lock().unwrap();
                        if owner.current(ctx, selected.revision)
                            && (state.mic_uplink_active || state.mic_state == "starting")
                        {
                            selected.mic_restart = Some(MicRestart { owner, ready: None });
                        }
                    }
                    publish(ctx, address, revision, intent, "stopping", None, None);
                },
            )
        })();
        // This single manager owns the publication; a closed stream is no longer an output.
        NATIVE_ADDRESS.store(0, Ordering::Release);
        ctx.push_state();
        {
            let mut selected = ctx.playback_selection.lock().unwrap();
            selected.cancel = None;
            if !local_stall(&result) {
                selected.mic_restart = None;
            }
        }
        if result
            .as_ref()
            .is_err_and(session::initial_signaling_rejected)
        {
            let _preference = ctx.mic_preference.lock().unwrap();
            let selected = ctx.playback_selection.lock().unwrap();
            let state = ctx.state.lock().unwrap();
            let current = ctx.mac() == address
                && bt::audio_request_is_current(intent)
                && selected.revision == revision
                && ctx.connect_requested.audio_requested()
                && !ctx.user_disconnected.load(Ordering::Acquire)
                && !ctx.shutting_down.load(Ordering::Acquire)
                && !selection::microphone_busy(
                    &state,
                    ctx.capture_active.load(Ordering::Acquire),
                    ctx.mic_on.load(Ordering::Acquire),
                );
            if queue_startup_repair(
                &mut STARTUP_REPAIR.lock().unwrap(),
                address,
                intent,
                current,
            ) {
                crate::log(
                    "playback: initial channel rejected; requesting one control-session repair",
                );
            }
        }
        if result
            .as_ref()
            .is_err_and(|error| retry_playback(error, || release_render(&mut render)))
        {
            attempted = None;
            connected = false;
            next_poll = Instant::now() + Duration::from_secs(1);
        }
        let (name, error) = match result {
            Err(error) if error.kind() != io::ErrorKind::Interrupted => {
                crate::log(&format!("playback: {error}"));
                ("error", Some(error.to_string()))
            }
            _ => ("disconnected", None),
        };
        publish(ctx, address, revision, intent, name, error, None);
    }
    release_render(&mut render);
}

fn release_render(render: &mut Option<Render>) {
    render.take();
    NATIVE_ADDRESS.store(0, Ordering::Release);
}

#[derive(Debug)]
enum PlaybackStall {
    PcmOverrun,
    DeadlineMiss,
    LinkUnconfirmed,
}

impl std::fmt::Display for PlaybackStall {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::PcmOverrun => "Playback reader fell behind the Windows audio clock",
            Self::DeadlineMiss => "Playback processing missed its audio deadline",
            Self::LinkUnconfirmed => "Windows could not confirm the Bluetooth connection",
        })
    }
}

impl std::error::Error for PlaybackStall {}

#[derive(Debug, PartialEq, Eq)]
enum PlaybackRecovery {
    Session,
    Endpoint,
}

fn playback_recovery(error: &io::Error) -> Option<PlaybackRecovery> {
    if error
        .get_ref()
        .is_some_and(|error| error.is::<PlaybackStall>())
    {
        // Restart after the retry delay without invalidating existing WASAPI clients.
        Some(PlaybackRecovery::Session)
    } else if matches!(
        error.kind(),
        io::ErrorKind::NotConnected | io::ErrorKind::ConnectionReset
    ) {
        Some(PlaybackRecovery::Endpoint)
    } else {
        None
    }
}

struct Registration;
impl Drop for Registration {
    fn drop(&mut self) {
        CONTROL.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

/// Native playback resets its transport without removing the AudioSink devnode.
pub fn reset_if_active(address: u64, intent: u64, reconnecting: bool) -> Option<(u32, u32)> {
    reset_if_active_with(address, intent, reconnecting, || {
        intent & 1 != 0 && bt::audio_request_is_current(intent)
    })
}

fn reset_if_active_with(
    address: u64,
    intent: u64,
    reconnecting: bool,
    current: impl FnOnce() -> bool,
) -> Option<(u32, u32)> {
    let (sender, stop) = {
        let active = CONTROL.lock().unwrap_or_else(|e| e.into_inner());
        let Some(control) = active.as_ref() else {
            return reset_without_session(
                owns_sink(address),
                reconnecting,
                || bt::is_connected(address),
                current,
            );
        };
        // A newer connection may have registered since the worker checked its intent.
        // Keep CONTROL locked across this check and the choice of which owner to stop.
        if !current() {
            return Some((1223, 1223));
        }
        if control.intent != intent {
            control.stop.store(true, Ordering::Release);
            return Some((1223, 1223));
        }
        if control.address != address {
            return Some((1223, 1223));
        }
        (control.reset.clone(), control.stop.clone())
    };
    let (reply, response) = mpsc::sync_channel(1);
    if sender.try_send(Reset(reply)).is_ok()
        && matches!(response.recv_timeout(Duration::from_secs(8)), Ok(Ok(())))
    {
        Some((0, 0))
    } else {
        stop.store(true, Ordering::Release);
        Some((1460, 1460))
    }
}

fn reset_without_session(
    native: bool,
    reconnecting: bool,
    connected: impl FnOnce() -> bool,
    current: impl FnOnce() -> bool,
) -> Option<(u32, u32)> {
    if !native {
        return None;
    }
    let needs_reset = !reconnecting && connected();
    Some(if !current() {
        (1223, 1223)
    } else if needs_reset {
        (1167, 1167)
    } else {
        // A deferred Connect opens a fresh session; mic recovery still needs a reset.
        (0, 0)
    })
}

fn shutdown_complete(shutting_down: bool, receiver_done: bool) -> bool {
    // Microphone cleanup still needs the native transport's reset handler.
    shutting_down && receiver_done
}

fn run(
    ctx: &Ctx,
    driver: Driver,
    address: u64,
    render: &Render,
    stop: Arc<AtomicBool>,
    mode: Mode,
    bitrates: [PlaybackBitrate; 2],
    link_settings: PlaybackLinkSettings,
    intent: u64,
    mic_ready: Option<SyncSender<RestartOutcome>>,
    report_codec: impl Fn(Mode, Option<u32>),
    report_delay: impl Fn(bool, Option<u16>),
    stopping: impl FnOnce(bool),
) -> io::Result<()> {
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let startup = Instant::now();
    let settings = settings::Settings::load()?;
    let startup_current = || {
        !stop.load(Ordering::Acquire) && !ctx.shutting_down.load(Ordering::Acquire)
            && ctx.connect_requested.audio_requested() && !ctx.user_disconnected.load(Ordering::Acquire)
            && ctx.mac() == address && bt::audio_request_is_current(intent)
    };
    let generation = {
        let _action = ctx.companion_actions.lock().unwrap();
        if !startup_current() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Playback request superseded"));
        }
        if !ctx.connect_requested.explicit() && !crate::automatic_route_available(ctx, address) {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "Automatic playback deferred for another source"));
        }
        driver.listen_playback(address, intent)?;
        session::driver_ready(&driver, address, intent)?
    };
    render.set_ready(false)?;
    let session_ctx = ctx.clone();
    let close_ctx = ctx.clone();
    let close_serial = crate::companion::native_started(ctx, address, intent);
    let buffer_driver = driver.clone();
    let mut session = Session::open(
        driver,
        address,
        generation,
        mode,
        settings.eld_aus,
        bitrates,
        stop.clone(),
        move || {
            shutdown_complete(
                session_ctx.shutting_down.load(Ordering::Acquire),
                session_ctx.receiver_done.load(Ordering::Acquire),
            ) || !session_ctx.connect_requested.audio_requested()
                || session_ctx.user_disconnected.load(Ordering::Acquire)
                || session_ctx.mac() != address
                || !bt::audio_request_is_current(intent)
        },
        |mode| report_codec(mode, None),
        move |closed| crate::companion::native_closed(&close_ctx, address, intent, close_serial, closed),
    )?;
    let mut buffer = buffer::Stream::new(
        ctx, address, intent, buffer_driver,
        settings.fractional && settings.eld_rtp_clock == EldRtpClock::Samples48000,
    );
    let mode = session.mode;
    let reserve = settings.reserve(mode)?;
    crate::log(&format!(
        "playback: ELD AUs per packet={}, source reserve={} ms",
        settings.eld_aus,
        reserve.as_millis()
    ));
    if mode == Mode::Eld {
        crate::log(&format!(
            "playback: AAC-ELD RTP clock={}, SSRC={:#010x}",
            settings.eld_rtp_clock, settings.eld_rtp_ssrc
        ));
    }
    session.suspend()?;
    let handsfree_started = Instant::now();
    let handsfree = crate::hfp_endpoints::connect_control(address, || {
        if !startup_current() {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Hands-free connection was superseded",
            ))
        } else {
            Ok(())
        }
    });
    match handsfree {
        Ok(status) => crate::log(&format!(
            "playback startup: hands-free request_acknowledged={} jack_ready={} elapsed_ms={}",
            status.request_acknowledged,
            status.jack_ready,
            handsfree_started.elapsed().as_millis()
        )),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::Interrupted | io::ErrorKind::ConnectionReset
            ) =>
        {
            return Err(error);
        }
        Err(error) => crate::log(&format!(
            "playback startup: hands-free connection unavailable after {} ms: {error}",
            handsfree_started.elapsed().as_millis()
        )),
    }
    session.enable_coordination()?;
    let encoder_started = Instant::now();
    let mut link = LinkBudget::for_settings(link_settings, mode, session.variable);
    let budget = link.refresh(
        mode,
        session.bitrate,
        session.variable,
        wifi::connected_24ghz,
    );
    let mut encoder = AudioEncoder::new_with_budget(
        mode,
        session.bitrate,
        session.variable,
        render.format()?,
        budget,
    )?;
    crate::log(&format!(
        "playback startup: encoder ready in {} ms",
        encoder_started.elapsed().as_millis()
    ));
    let (reset, requests) = mpsc::sync_channel(1);
    {
        let mut active = CONTROL.lock().unwrap_or_else(|e| e.into_inner());
        if active.is_some() {
            return Err(io::Error::other("Playback is already running"));
        }
        *active = Some(Control {
            address,
            intent,
            reset,
            stop: stop.clone(),
            windows_suspended: !session.coordination_allows_playback(),
            companion_return: None,
        });
    }
    let _registered = Registration;
    let link_watch = LinkWatch::start(move || bt::is_connected(address), Duration::from_secs(1))?;
    let provider_started = Instant::now();
    {
        // A disconnect or a handoff can win while signaling or building the encoder.
        let _action = ctx.companion_actions.lock().unwrap();
        if !startup_current() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Playback startup cancelled"));
        }
        render.set_ready(true)?;
    }
    crate::log(&format!(
        "playback startup: provider ready in {} ms",
        provider_started.elapsed().as_millis()
    ));
    report_codec(mode, Some(session.bitrate / 1000));
    report_delay(session.delay_reporting, session.delay_report);
    let mut timing = timing::Timing::new(mode, session.eld_aus);
    crate::log(&format!(
        "playback startup: entering PCM loop after {} ms",
        startup.elapsed().as_millis()
    ));
    let result = stream(
        ctx,
        &mut session,
        &mut buffer,
        render,
        address,
        &mut encoder,
        &stop,
        intent,
        &requests,
        mic_ready,
        mode,
        reserve,
        settings.startup_silence,
        &mut link,
        settings.eld_rtp_clock,
        settings.eld_rtp_ssrc,
        &mut timing,
        &report_delay,
        || crate::microphone_quiet_for_windows(&ctx.mic_preference, &ctx.mic_on, &ctx.hq_mic_quiet),
        || {
            ctx.state.try_lock().is_ok_and(|state| swipe_idle::enabled(&state))
                && swipe_idle::hearing_active(crate::hearing::display_mode_state())
                && crate::media::audio_owned(ctx)
        },
        &link_watch,
    );
    stopping(local_stall(&result));
    let restored = buffer.cleanup(render);
    let muted = render.set_ready(false);
    if let Some(summary) = timing.summary() {
        crate::log(&format!("playback timing {}: {summary}", mode.name()));
    }
    finish_stream(result, restored.and(muted))
}

fn finish_stream(result: io::Result<()>, cleanup: io::Result<()>) -> io::Result<()> {
    // A failed restore must not be hidden by a recoverable stream error.
    cleanup.map_err(|error| io::Error::other(format!("Playback cleanup failed: {error}")))?;
    result
}

#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(period: u32) -> u32;
    fn timeEndPeriod(period: u32) -> u32;
}
struct TimerResolution;
impl TimerResolution {
    fn acquire() -> io::Result<Self> {
        if unsafe { timeBeginPeriod(1) } != 0 {
            return Err(io::Error::other("Playback timer is unavailable"));
        }
        Ok(Self)
    }
}
impl Drop for TimerResolution {
    fn drop(&mut self) {
        unsafe {
            timeEndPeriod(1);
        }
    }
}

#[derive(Default)]
struct PcmStartup {
    started: Option<Instant>,
    zero_frames: u64,
}

impl PcmStartup {
    fn start(&mut self, now: Instant) {
        self.started = Some(now);
        self.zero_frames = 0;
    }

    fn written(&mut self, nonzero: bool, now: Instant) -> Option<(Duration, u64)> {
        let started = self.started?;
        if !nonzero {
            self.zero_frames = self.zero_frames.saturating_add(1);
            return None;
        }
        self.started = None;
        Some((now.saturating_duration_since(started), self.zero_frames))
    }
}

struct PcmTail {
    mode: Mode,
    generation: u32,
    deadline: Instant,
    padding: u8,
}

impl PcmTail {
    // FFmpeg buffers one input and emits a priming access unit before the
    // first source unit. N source frames need N+1 outputs from N+2 inputs.
    const AAC_PADDING: u8 = 2;

    fn just_stopped(generation: u32, status: [u32; 4]) -> bool {
        // The driver increments once per Run/Stop. A later stopped generation
        // can hide a complete intervening producer while a send was blocked.
        status[0] == 0 && status[3] == generation.wrapping_add(1)
    }

    fn new(mode: Mode, generation: u32, started: Instant) -> Self {
        Self {
            mode,
            generation,
            deadline: started + Duration::from_millis(250),
            padding: 0,
        }
    }

    fn complete(&self, buffered_pcm: bool, outstanding: usize, pending_units: usize) -> bool {
        !buffered_pcm
            && pending_units == 0
            && match self.mode {
                Mode::Aac => {
                    outstanding == 0 || (self.padding == Self::AAC_PADDING && outstanding == 1)
                }
                Mode::Eld => self.padding != 0 && outstanding == 0,
            }
    }

    fn expired(&self, now: Instant) -> bool {
        now >= self.deadline
    }

    fn end_if_late(&mut self, error: &io::Error, now: Instant) -> bool {
        if matches!(error.get_ref().and_then(|e| e.downcast_ref::<PlaybackStall>()),
            Some(PlaybackStall::DeadlineMiss))
        {
            self.deadline = now;
            return true;
        }
        false
    }

    fn interrupted(&self, streams: u32, generation: u32, now: Instant) -> bool {
        streams != 0 || generation != self.generation || self.expired(now)
    }

    fn pad(&mut self, outstanding: usize, pending_units: usize) -> bool {
        // Wait for queued output before feeding each zero block. FDK returns
        // one AU per input but delays 240 samples, even at a packet boundary.
        let needed = match self.mode {
            Mode::Aac => outstanding == 1 && self.padding < Self::AAC_PADDING,
            Mode::Eld => outstanding == 0 && (self.padding == 0 || pending_units != 0),
        };
        if needed {
            self.padding += 1;
        }
        needed
    }
}

fn prime_output(
    samples: usize,
    reserve: Duration,
    begin: impl FnOnce() -> io::Result<()>,
    mut read: impl FnMut() -> io::Result<Vec<u8>>,
) -> io::Result<FrameClock> {
    begin()?;
    // Negotiation can outlast the ring's 100 ms. Discard that audio before priming.
    for _ in 0..16 {
        if read()?.is_empty() {
            return FrameClock::new(samples, Instant::now() + reserve);
        }
    }
    Err(io::Error::other("Could not clear queued playback"))
}

fn primed_status(
    generation: u32,
    clock: &mut FrameClock,
    reserve: Duration,
    status: [u32; 4],
    read_clock: impl FnOnce() -> io::Result<Option<render::ClockStatus>>,
) -> io::Result<Option<[u32; 4]>> {
    // Pause can replace the producer during START or between these two reads.
    // Keep the original generation so the stream loop suspends the old START.
    if status[0] == 0 || status[3] != generation {
        return Ok(None);
    }
    if let Some(snapshot) = read_clock()? {
        if snapshot.generation != generation {
            return Ok(None);
        }
        clock.use_driver_clock(snapshot.virtual_hns, reserve);
    }
    Ok(Some(status))
}

fn pcm_overrun(status: [u32; 4], generation: u32, dropped: u32) -> bool {
    // Drops are cumulative. A clean Stop has advanced the generation and
    // flushed the ring. Its final count cannot invalidate already-owned PCM.
    status[3] == generation && status[2] != dropped
}

fn parked_onset_current(parked: &mut bool, before: [u32; 4], after: [u32; 4]) -> bool {
    // A replacement needs a normal start. A gap during the read only invalidates
    // this block, so stay parked and wait for the next signal from this producer.
    *parked = after[0] != 0 && after[3] == before[3];
    *parked && before[2] == after[2]
}

fn parked_backlog(
    status: [u32; 4],
    dropped: u32,
    reserve: Duration,
    pcm: &mut FrameAssembler,
    onset: &mut Option<Vec<u8>>,
) -> bool {
    // The retained onset skips one ring read. Leave another ELD frame
    // of headroom in case the first read runs late.
    if status[2] == dropped && status[1] + reserve.as_millis() as u32 * 48 + 2 * 480 < 4_800 {
        return false;
    }
    // Never splice a short onset to samples across a negotiation gap.
    if onset.is_none() {
        *onset = pcm.finish();
    }
    true
}

fn pcm_read_status(status: [u32; 4], generation: u32, dropped: u32) -> io::Result<pcm::ReadStatus> {
    if PcmTail::just_stopped(generation, status) {
        return Ok(pcm::ReadStatus::Stopped);
    }
    if status[3] != generation || status[0] == 0 {
        return Ok(pcm::ReadStatus::Replaced);
    }
    // The ring can overrun during a destructive read, including between two
    // pieces of one AAC frame. Don't splice across a missing block.
    if pcm_overrun(status, generation, dropped) {
        return Err(io::Error::other(PlaybackStall::PcmOverrun));
    }
    Ok(pcm::ReadStatus::Current)
}

// BluetoothFindFirstDevice can block behind other profile activity. Keep that
// work off the media thread. Dropping this session wakes the waiting worker.
struct LinkWatch {
    _cancel: mpsc::Sender<()>,
    worker: thread::JoinHandle<()>,
}

impl LinkWatch {
    fn start(
        mut connected: impl FnMut() -> bool + Send + 'static,
        interval: Duration,
    ) -> io::Result<Self> {
        let (cancel, stopped) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("playback-link".into())
            .spawn(move || {
                while matches!(stopped.recv_timeout(interval), Err(mpsc::RecvTimeoutError::Timeout)) {
                    if !connected() {
                        break;
                    }
                }
            })?;
        Ok(Self { _cancel: cancel, worker })
    }

    fn check_stream(&self, request: io::Result<()>) -> io::Result<()> {
        // Cancellation wins if Windows reports a missing link at the same time.
        request?;
        if self.worker.is_finished() {
            return Err(io::Error::other(PlaybackStall::LinkUnconfirmed));
        }
        Ok(())
    }
}

fn can_reprime(
    error: &io::Error,
    attempted: bool,
    outstanding: usize,
    status: [u32; 4],
    generation: u32,
) -> bool {
    !attempted
        && playback_recovery(error) == Some(PlaybackRecovery::Session)
        && outstanding < timing::ENCODER_INPUT_CAPACITY
        && status[0] != 0
        && status[3] == generation
}

fn playback_wait(
    notified: bool,
    adjusting: bool,
    control_wait: Duration,
    frame_wait: Option<Duration>,
) -> Duration {
    let wait = frame_wait.map_or(control_wait, |frame| frame.min(control_wait));
    if !notified || adjusting {
        wait.min(Duration::from_millis(1))
    } else {
        wait
    }
}

fn short_primer(mode: Mode, units: usize, game: Option<bool>, target: Option<u16>) -> bool {
    mode == Mode::Eld && units == 1 && game == Some(true) && matches!(target, Some(15 | 30 | 60))
}

fn stream(
    ctx: &Ctx,
    session: &mut Session,
    buffer: &mut buffer::Stream,
    render: &Render,
    address: u64,
    encoder: &mut AudioEncoder,
    stop: &AtomicBool,
    intent: u64,
    requests: &Receiver<Reset>,
    mut mic_ready: Option<SyncSender<RestartOutcome>>,
    mode: Mode,
    reserve: Duration,
    startup_silence: Duration,
    link: &mut LinkBudget,
    eld_rtp_clock: EldRtpClock,
    eld_rtp_ssrc: u32,
    timing: &mut timing::Timing,
    report_delay: impl Fn(bool, Option<u16>),
    microphone_quiet: impl Fn() -> io::Result<bool>,
    swipe_enabled: impl Fn() -> bool,
    link_watch: &LinkWatch,
) -> io::Result<()> {
    let setup_started = Instant::now();
    let _timer = TimerResolution::acquire()?;
    let _scheduling = scheduling::AudioScheduling::acquire();
    let mut packets = MediaPackets::new(encoder, session.eld_aus, eld_rtp_clock, eld_rtp_ssrc)?;
    let samples = mode.frame_samples();
    let format = render.format()?;
    let read_bytes = format.read_bytes();
    let mut pcm = FrameAssembler::new_with_format(samples, format)?;
    let mut room = spatial_path::Room::new(ctx, address, format);
    let mut pcm_startup = PcmStartup::default();
    let mut startup_priming = pcm::StartupPriming::new(startup_silence, samples, format)?;
    // Sample the preference at START only. Changing a live queue would skip or
    // repeat samples. Microphone resets keep the full primer.
    let start_primer = |primer: &mut pcm::StartupPriming, units| {
        let short = {
            let state = ctx.state.lock().unwrap();
            short_primer(mode, units, state.playback_game_mode, state.playback_game_target_ms)
        };
        if short {
            primer.start_low_latency_eld(format);
        } else {
            primer.start();
        }
    };
    let mut active = false;
    let mut silence = swipe_idle::Silence::default();
    let mut parked = false;
    let mut park_declined = false;
    let mut onset = None;
    let mut draining: Option<PcmTail> = None;
    let mut encoder_fresh = true;
    let (bitrate, variable) = (session.bitrate, session.variable);
    let mut prepare_encoder = |encoder: &mut AudioEncoder, reusable| {
        link.prepare_encoder(mode, bitrate, variable, reusable, wifi::connected_24ghz, |budget| {
            *encoder = AudioEncoder::new_with_budget(mode, bitrate, variable, format, budget)?;
            Ok(())
        })
    };
    let mut clock = FrameClock::new(samples, Instant::now())?;
    let mut next_poll = Instant::now();
    let initial = render.status()?;
    let producer_wait_started = Instant::now();
    let mut waiting_for_first_producer = initial[0] == 0;
    let mut producer_wait_loops = 0u64;
    let mut slow_poll_reported = false;
    let mut slow_status_reported = false;
    let mut dropped = initial[2];
    let mut generation = initial[3];
    let mut outstanding = 0usize;
    let mut continuity = continuity::Continuity::default();
    let mut engine_period = engine_period::Lease::default();
    let mut suspend_barrier = coordination::SuspendBarrier::default();
    let mut phone: Option<phone_return::Hold> = None;
    let mut return_volume = None;
    let notifications = match render.notifications(thread::current()) {
        Ok(notifications) => notifications,
        Err(error) => {
            crate::log(&format!("playback: PCM notifications unavailable: {error}"));
            None
        }
    };
    let driver_clock = match render.clock() {
        Ok(_) => true,
        Err(error) if matches!(error.raw_os_error(), Some(1 | 50)) => false,
        Err(error) => return Err(error),
    };
    let finish_priming = |generation, clock: &mut FrameClock| {
        primed_status(generation, clock, reserve, render.status()?, || {
            driver_clock.then(|| render.clock()).transpose()
        })
    };
    crate::log(&format!(
        "playback startup: PCM status/notifications/clock ready in {} ms, initial streams={}, generation={}",
        setup_started.elapsed().as_millis(), initial[0], initial[3]
    ));
    if !waiting_for_first_producer {
        crate::log("playback startup: first producer active during setup, idle_ms=0, poll_loops=0");
    }
    let mut volume_watch: Option<VolumeWatch<'_>> = None;
    'stream: loop {
        link_watch.check_stream(session.check_cancelled())?;
        if waiting_for_first_producer {
            producer_wait_loops = producer_wait_loops.saturating_add(1);
        }
        if let Ok(Reset(reply)) = requests.try_recv() {
            return_volume = None;
            volume_watch = None;
            if phone.is_some() || session.peer_pause.is_some() || route_hold(ctx).is_some() {
                // The peer has already stopped media. A reset must not page it back.
                let _ = reply.send(Ok(()));
                continue;
            }
            parked = false;
            onset = None;
            silence = swipe_idle::Silence::default();
            let result = buffer.cleanup_before(render, || {
                session.restore_media_timeout()?;
                session.suspend()?;
                packets.clear();
                let before_reset = render.status()?;
                active = active && session.coordination_allows_playback() && before_reset[0] != 0;
                startup_priming.reset();
                draining = None;
                clock = prime_output(
                    samples,
                    reserve,
                    || {
                        prepare_encoder(encoder, false)?;
                        if active {
                            session.poll()?;
                            active =
                                session.coordination_allows_playback() && render.status()?[0] != 0;
                        }
                        encoder_fresh = !active;
                        if active {
                            packets.start(Instant::now());
                            timing.start();
                            continuity.reset();
                            active = session.start(ctx)?;
                            if !active {
                                return Ok(());
                            }
                            pcm_startup.start(Instant::now());
                            startup_priming.start();
                            render.begin_startup_diagnostics();
                        }
                        Ok(())
                    },
                    || render.read_current(read_bytes, before_reset[3]),
                )?;
                pcm.reset();
                room.reset();
                outstanding = 0;
                generation = before_reset[3];
                if let Some(status) = finish_priming(generation, &mut clock)? {
                    dropped = status[2];
                }
                Ok(())
            });
            let failed = result.is_err();
            if !failed && active {
                buffer.started(render)?;
            }
            let _ = reply.send(result);
            if failed {
                return Err(io::Error::other("Playback stream restart failed"));
            }
        }
        let now = Instant::now();
        if now >= next_poll {
            let started = waiting_for_first_producer.then(Instant::now);
            let polled = session.poll();
            if let Some(started) = started {
                let elapsed = started.elapsed();
                if !slow_poll_reported && elapsed >= Duration::from_millis(250) {
                    slow_poll_reported = true;
                    crate::log(&format!(
                        "playback startup: signaling poll while awaiting producer took {} ms",
                        elapsed.as_millis()
                    ));
                }
            }
            polled?;
            if let Some(at) = CONTROL.try_lock().ok().and_then(|mut slot| {
                slot.as_mut()?.companion_return.take()
            }) {
                return_volume = Some(render::ReturnVolume::new(at, true));
            }
            report_delay(session.delay_reporting, session.delay_report);
            next_poll = now + Duration::from_millis(20);
        }
        if volume_watch.as_ref().is_some_and(|watch| {
            Instant::now() > watch.deadline || !session.peer_started()
                || !session.coordination_allows_playback()
                || return_volume_guards(ctx, address, intent, watch.companion, watch.returned).is_none()
        }) {
            volume_watch = None;
        }
        if let Some(at) = session.peer_start.take() {
            ctx.auto_pause.lock().unwrap().phone_return.peer_start(at);
        }
        if phone.is_none() || session.peer_started() {
            session.check_route(ctx)?;
        }
        if let Some(since) = session.peer_pause.take() {
            return_volume = None;
            volume_watch = None;
            set_windows_suspended(address, intent, true);
            MicRestart::suspend(&mut mic_ready);
            ctx.auto_pause.lock().unwrap().cancel_pending();
            if let Some(wait) = &mut phone {
                wait.pause_again(route_hold(ctx).unwrap_or(since));
            } else {
                // A short alert can finish before its SUSPEND arrives.
                phone = Some(phone_return::Hold::new(route_hold(ctx).unwrap_or(since)));
            }
            engine_period.settled(None);
            // Cancel clock steering and drop the previous producer's tail. Restoring
            // the flush timeout here would CLOSE the very channel we're retaining.
            buffer.cleanup(render)?;
            active = false;
            parked = false;
            onset = None;
            silence = swipe_idle::Silence::default();
            packets.clear();
            pcm.reset();
            room.reset();
            startup_priming.reset();
            draining = None;
            outstanding = 0;
            encoder_fresh = false;
            next_poll = Instant::now();
            crate::log("playback: yielding to peer, keeping stereo open");
            continue;
        }
        let started = waiting_for_first_producer.then(Instant::now);
        let queried = render.status();
        if let Some(started) = started {
            let elapsed = started.elapsed();
            if !slow_status_reported && elapsed >= Duration::from_millis(250) {
                slow_status_reported = true;
                crate::log(&format!(
                    "playback startup: render status while awaiting producer took {} ms",
                    elapsed.as_millis()
                ));
            }
        }
        let mut status = queried?;
        if waiting_for_first_producer && status[0] != 0 {
            waiting_for_first_producer = false;
            crate::log(&format!(
                "playback startup: first producer active, idle_ms={}, poll_loops={producer_wait_loops}, streams={}, generation={}",
                producer_wait_started.elapsed().as_millis(), status[0], status[3]
            ));
        }
        if let Some(request) = session.coordination_request() {
            // Windows' Bluetooth suspension applies to the HQ uplink too.
            let complete = if request.suspend {
                return_volume = None;
                volume_watch = None;
                set_windows_suspended(address, intent, true);
                MicRestart::suspend(&mut mic_ready);
                if suspend_barrier.begin(request.sequence, Instant::now()) {
                    parked = false;
                    onset = None;
                    silence = swipe_idle::Silence::default();
                    if phone.is_none() {
                        buffer.cleanup_before(render, || {
                            session.restore_media_timeout()?;
                            session.suspend()
                        })?;
                    }
                    active = false;
                    packets.clear();
                    pcm.reset();
                    room.reset();
                    startup_priming.reset();
                    draining = None;
                    outstanding = 0;
                }
                let quiet = microphone_quiet()?;
                suspend_barrier.ready(request.sequence, Instant::now(), quiet)?
            } else {
                suspend_barrier.clear();
                true
            };
            if complete {
                session.check_cancelled()?;
                // Resume policy alone never starts audio without a Windows producer.
                session.report_coordination(request.suspend, status[0] != 0, request.sequence)?;
                set_windows_suspended(address, intent, phone.is_some() || !session.coordination_allows_playback());
                crate::log(if request.suspend {
                    "playback: suspended for Windows Bluetooth coordination"
                } else {
                    "playback: Windows Bluetooth suspension released"
                });
            }
        } else {
            session.report_coordination(session.coordination_suspended(), status[0] != 0, 0)?;
        }
        render.trace_startup_diagnostics(status[3]);
        let playback_allowed = session.coordination_allows_playback();
        if let Some(wait) = phone.as_mut() {
            use phone_return::Action;
            buffer.check_closing()?;
            // Keep the Windows jack available. Drain PCM during the handoff so
            // returning to the PC can never replay audio from before the pause.
            let producer = (status[0] != 0).then_some(status[3]);
            if let Some(generation) = producer {
                let (_, data) = render.read_spatial(read_bytes, generation)?;
                wait.observe(generation, format, &data, Instant::now());
            }
            if playback_allowed {
                let route = ctx.auto_pause.lock().unwrap().phone_return;
                let demand = producer.filter(|_| !ctx.capture_active.load(Ordering::Acquire));
                let action = wait.step(Instant::now(), route, demand, session.peer_started());
                let current_demand = || -> io::Result<Option<u32>> {
                    if !microphone_quiet()? || ctx.capture_active.load(Ordering::Acquire) {
                        return Ok(None);
                    }
                    let fresh = render.status()?;
                    Ok(demand.filter(|&generation| fresh[0] != 0 && fresh[3] == generation
                        && fresh[2] == status[2]))
                };
                let sent = match action {
                    Action::Resume => {
                        // A peer START bypasses prepare(). Finish the deferred timeout
                        // restore before releasing either playback or the microphone.
                        if !session.restore_after_phone(ctx)? || route_hold(ctx).is_some() {
                            continue;
                        }
                        buffer.check_closing()?;
                        crate::log(&format!("playback: peer released stereo after {} ms", wait.since.elapsed().as_millis()));
                        return_volume = route.volume_return(wait.since)
                            .map(|at| render::ReturnVolume::new(at, false));
                        phone = None;
                        set_windows_suspended(address, intent, false);
                        continue;
                    }
                    Action::Subscribe => session.route_control(&crate::aap::REQUEST_NOTIFS),
                    Action::Query => {
                        let sent = session.route_control(&crate::aap::REQUEST_SOURCE);
                        if sent.is_ok() && session.has_sent_media() {
                            wait.source_queried(demand, Instant::now());
                        }
                        sent
                    }
                    Action::Request => {
                        let Some(generation) = current_demand()? else {
                            thread::park_timeout(Duration::from_millis(5));
                            continue;
                        };
                        let fresh = ctx.auto_pause.lock().unwrap().phone_return;
                        if !wait.begin_request(route, fresh, Instant::now(), generation) {
                            continue;
                        }
                        let sent = session.route_control(&crate::aap::control_command(6, 1));
                        if sent.is_ok() && session.has_sent_media() {
                            wait.request_sent(generation, Instant::now());
                        }
                        sent
                    }
                    Action::TryStart => {
                        let started = session.try_return_start(|| {
                            let current = current_demand()?;
                            let fresh = ctx.auto_pause.lock().unwrap().phone_return;
                            Ok(wait.take_start(fresh, Instant::now(), current))
                        })?;
                        if started {
                            let fresh = render.status()?;
                            let interrupted = fresh[0] == 0 || Some(fresh[3]) != demand
                                || ctx.capture_active.load(Ordering::Acquire);
                            if interrupted || !session.coordination_allows_playback()
                                || !wait.accept_start(&mut ctx.auto_pause.lock().unwrap().phone_return, Instant::now())
                            {
                                session.suspend()?;
                                if interrupted && session.coordination_allows_playback() {
                                    let route = ctx.auto_pause.lock().unwrap().phone_return;
                                    wait.local_preemption(route, Instant::now());
                                }
                            } else {
                                crate::log("playback: retained PC stream accepted START after local idle");
                            }
                        }
                        thread::park_timeout(Duration::from_millis(5));
                        continue;
                    }
                    _ => {
                        thread::park_timeout(Duration::from_millis(5));
                        continue;
                    }
                };
                crate::log(&format!("playback: peer pause {action:?} sent={}", sent.is_ok()));
            }
            thread::park_timeout(Duration::from_millis(5));
            continue;
        }
        if engine_period.update(
            (status[0] != 0 && playback_allowed).then_some(status[3]),
            || {
                engine_period::EnginePeriod::acquire(address, || {
                    stop.load(Ordering::Acquire) || !bt::audio_request_is_current(intent)
                })
                .map_err(|error| {
                    crate::log(&format!(
                        "playback: automatic 5 ms period unavailable: {error}"
                    ))
                })
                .ok()
            },
        ) {
            // Changing the engine period can replace Windows' producer and its generation.
            status = render.status()?;
            engine_period.settled((status[0] != 0 && playback_allowed).then_some(status[3]));
            link_watch.check_stream(session.check_cancelled())?;
            session.report_coordination(session.coordination_suspended(), status[0] != 0, 0)?;
        }
        let playback_allowed = session.coordination_allows_playback();
        if active && !playback_allowed {
            continue;
        }
        if parked && (status[0] == 0 || status[3] != generation) {
            parked = false;
        }
        if parked && playback_allowed {
            // Hold the first real block, even a short read, across a Game Mode reopen.
            // Normal startup discards negotiation audio, including this onset.
            let (mask, data) = render.read_spatial(read_bytes, generation)?;
            if !swipe_idle::signal(format, &data) {
                if data.is_empty() {
                    thread::park_timeout(Duration::from_millis(5));
                }
                continue;
            }
            if !parked_onset_current(&mut parked, status, render.status()?) {
                continue;
            }
            if !session.peer_started() {
                buffer.prepare(session, render)?;
            }
            if !session.coordination_allows_playback() {
                continue;
            }
            prepare_encoder(encoder, true)?;
            dropped = status[2];
            let data = room.process(mask, data)?;
            onset = pcm.push(&data)?;
            packets.start(Instant::now());
            timing.start();
            continuity.reset();
            if !session.start(ctx)? {
                continue;
            }
            start_primer(&mut startup_priming, session.eld_aus);
            pcm_startup.start(Instant::now());
            clock = FrameClock::new(samples, Instant::now() + reserve)?;
            buffer.started(render)?;
            parked = false;
            active = true;
            // Reopening the Game Mode channel can outlast the entire ring.
            if let Some(current) = finish_priming(generation, &mut clock)? {
                if parked_backlog(current, dropped, reserve, &mut pcm, &mut onset) {
                    clock = prime_output(samples, reserve, || Ok(()), || render.read_current(read_bytes, generation))?;
                    if let Some(primed) = finish_priming(generation, &mut clock)? {
                        dropped = primed[2];
                    }
                }
            }
            continue;
        }
        let buffered_pcm = onset.is_some()
            || startup_priming.has_pending()
            || pcm.has_partial()
            || room.has_pending();
        if active
            && draining.is_none()
            && PcmTail::just_stopped(generation, status)
            && (buffered_pcm || clock.has_advanced())
        {
            // A stopped producer flushes its ring and clock generation. Finish only
            // already-owned samples; a new producer or generation cancels this tail.
            buffer.clear_feedback();
            draining = Some(PcmTail::new(mode, status[3], Instant::now()));
            clock = FrameClock::new(samples, Instant::now())?;
        }
        let tail_now = Instant::now();
        let tail_expired = draining.as_ref().is_some_and(|tail| tail.expired(tail_now));
        let tail_ended = draining.as_ref().is_some_and(|tail| {
            tail.interrupted(status[0], status[3], tail_now)
                || tail.complete(buffered_pcm, outstanding, packets.pending_units())
        });
        if active
            && (tail_ended || (draining.is_none() && (status[0] == 0 || status[3] != generation)))
        {
            if tail_expired {
                crate::log("playback: stopped PCM tail missed its deadline");
            }
            buffer.cleanup_before(render, || {
                session.restore_media_timeout()?;
                session.suspend()
            })?;
            active = false;
            onset = None;
            silence = swipe_idle::Silence::default();
            packets.clear();
            pcm.reset();
            room.reset();
            startup_priming.reset();
            draining = None;
            outstanding = 0;
        }
        let overrun = active && pcm_overrun(status, generation, dropped);
        if status[0] != 0 && !active && playback_allowed {
            if route_hold(ctx).is_some() {
                continue;
            }
            if !session.peer_started() {
                buffer.prepare(session, render)?;
            }
            if !session.coordination_allows_playback() {
                continue;
            }
            clock = prime_output(
                samples,
                reserve,
                || {
                    prepare_encoder(encoder, std::mem::take(&mut encoder_fresh))?;
                    packets.start(Instant::now());
                    timing.start();
                    continuity.reset();
                    active = session.start(ctx)?;
                    if !active {
                        return Ok(());
                    }
                    pcm_startup.start(Instant::now());
                    start_primer(&mut startup_priming, session.eld_aus);
                    render.begin_startup_diagnostics();
                    Ok(())
                },
                || render.read_current(read_bytes, status[3]),
            )?;
            if !active {
                continue;
            }
            generation = status[3];
            let primed = finish_priming(generation, &mut clock)?;
            buffer.started(render)?;
            let Some(current) = primed else { continue };
            status = current;
            dropped = status[2];
        }
        if mic_ready.is_some() && session.coordination_allows_playback() {
            MicRestart::confirm(&mut mic_ready, status[0], active, || session.check_cancelled())?;
        }
        let reopened = if !overrun && playback_allowed && draining.is_none() {
            let Some(reopened) = buffer.poll_for_playback(session, render)? else {
                continue;
            };
            reopened
        } else {
            false
        };
        let observed_at = Instant::now();
        let mut adjusting = false;
        let mut offset_hns = 0;
        let mut clock_reading = None;
        let host_time = if active && !reopened && driver_clock && draining.is_none() {
            let snapshot = render.clock()?;
            if snapshot.generation != generation {
                buffer.clear_feedback();
                continue;
            }
            adjusting = matches!(snapshot.phase, 1 | 2);
            offset_hns = snapshot.offset_hns();
            if !adjusting {
                clock_reading = Some((snapshot.real_hns, offset_hns));
            }
            Some(snapshot.virtual_hns)
        } else {
            None
        };
        let due = if active && !reopened {
            clock.lateness(Instant::now(), host_time)?
        } else {
            None
        };
        let admitted = if overrun {
            Err(io::Error::other(PlaybackStall::PcmOverrun))
        } else {
            timing.admit(due, outstanding)
        };
        let (lateness, restart) = match admitted {
            Ok(lateness) => (lateness, None),
            // A stopped producer has nothing to re-prime. Take the normal
            // suspend path on the next pass, after checking for a successor.
            Err(stall) if draining.as_mut().is_some_and(|tail| tail.end_if_late(&stall, Instant::now())) => continue,
            // Only a local discontinuity on a settled stream can use the
            // existing channels. Never replay a failed media submission.
            Err(stall) => {
                if !can_reprime(
                    &stall,
                    !continuity.can_reprime(Instant::now()),
                    outstanding,
                    status,
                    generation,
                )
                    || host_time.is_none()
                    || adjusting
                    || !microphone_quiet()?
                    || !buffer.ready_for_reprime(session, generation, protocol::StreamState::Streaming)?
                {
                    if !session.coordination_allows_playback() {
                        continue;
                    }
                    return Err(stall);
                }
                continuity.reprimed(Instant::now());
                crate::log(&format!(
                    "playback: {stall}, re-priming in place, dropped_frames={}, queued_frames={}, buffered_samples={}, encoder_frames={outstanding}, pending_units={}",
                    status[2].wrapping_sub(dropped), status[1],
                    pcm.buffered_samples() + startup_priming.buffered_samples(), packets.pending_units()
                ));
                buffer.reset_rate(render)?;
                session.suspend()?;
                (None, Some(stall))
            }
        };
        // Check explicit empty reports even while queued media catches up.
        let fixed_eld = if !adjusting && draining.is_none() && host_time.is_some() {
            buffer.fixed_eld_pacing(session, generation, observed_at)
        } else {
            None
        };
        let catch_up = fixed_eld == Some(30) && (due.is_some() || outstanding != 0);
        let delayed = continuity.take_refill(Instant::now(), catch_up);
        if active && !reopened && restart.is_none() && !adjusting && host_time.is_some()
            && buffer.refill_if_needed(session, render, generation, delayed, &microphone_quiet)?
        {
            continuity.reset();
            continue;
        }
        if reopened || restart.is_some() {
            onset = None;
            silence = swipe_idle::Silence::default();
            if !session.coordination_allows_playback() {
                active = false;
                packets.clear();
                pcm.reset();
                room.reset();
                startup_priming.reset();
                draining = None;
                outstanding = 0;
                continue;
            }
            if !active {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionReset,
                    "Playback stopped during the buffer trial",
                ));
            }
            let mut discarded = 0;
            clock = prime_output(
                samples,
                reserve,
                || {
                    prepare_encoder(encoder, false)?;
                    if let Some(stall) = restart {
                        if !microphone_quiet()?
                            || !buffer.ready_for_reprime(session, generation, protocol::StreamState::Open)?
                        {
                            return Err(stall);
                        }
                        let current = render.status()?;
                        let snapshot = render.clock()?;
                        if current[0] == 0
                            || current[3] != generation
                            || snapshot.generation != generation
                            || matches!(snapshot.phase, 1 | 2)
                        {
                            return Err(stall);
                        }
                    }
                    packets.start(Instant::now());
                    timing.start();
                    continuity.reset();
                    active = session.start(ctx)?;
                    if !active {
                        return Ok(());
                    }
                    pcm_startup.start(Instant::now());
                    // A full primer here would leave 80 ms of extra PCM
                    // queued for the rest of a recovered low-latency stream.
                    if (reopened && buffer.entering_game_with_short_primer(session))
                        || (!reopened && buffer.fixed_eld_pacing(session, generation, Instant::now()).is_some())
                    {
                        startup_priming.start_low_latency_eld(format);
                    } else {
                        startup_priming.start();
                    }
                    render.begin_startup_diagnostics();
                    Ok(())
                },
                || {
                    let data = render.read_current(read_bytes, status[3])?;
                    discarded += data.len() / format.frame_bytes();
                    Ok(data)
                },
            )?;
            pcm.reset();
            room.reset();
            outstanding = 0;
            if !active {
                continue;
            }
            let primed = finish_priming(generation, &mut clock)?;
            if !reopened && primed.is_some() {
                buffer.after_reprime(session, generation);
            }
            buffer.started(render)?;
            next_poll = Instant::now();
            let Some(primed) = primed else { continue };
            if !reopened {
                crate::log(&format!(
                    "playback: re-primed, discarded_samples={discarded}, additional_dropped_frames={}",
                    primed[2].wrapping_sub(status[2])
                ));
            }
            dropped = primed[2];
            continue;
        }
        // A delayed encoder may have published the previous unit while we
        // were checking control. Send it before processing the next due PCM
        // block, then recheck generation and ownership on the next pass.
        let ready = if fixed_eld.is_some() && lateness.is_some() && outstanding == 1 {
            encoder.read()?
        } else {
            None
        };
        let mut waiting_for_pcm = false;
        if let Some(lateness) = lateness.filter(|_| ready.is_none()) {
            let mut producer_changed = false;
            let frame = if onset.is_some() {
                onset.take()
            } else if draining.is_some() {
                room.drain_frame(&mut pcm)?
            } else {
                match pcm.read_processed(
                    |limit| render.read_spatial(limit, generation),
                    || {
                        let state = pcm_read_status(render.status()?, generation, dropped)?;
                        producer_changed = state != pcm::ReadStatus::Current;
                        Ok(state)
                    },
                    |(mask, data)| room.process(mask, data),
                ) {
                    // This destructive read crossed a drop. The unchanged counter
                    // routes the next pass through the same guarded overrun policy.
                    Err(error) if playback_recovery(&error) == Some(PlaybackRecovery::Session) => continue,
                    result => result?,
                }
            };
            if producer_changed {
                continue;
            }
            let frame = startup_priming
                .next_frame(&mut pcm, frame, draining.is_some())?
                .or_else(|| {
                    draining
                        .as_mut()
                        .is_some_and(|tail| tail.pad(outstanding, packets.pending_units()))
                        .then(|| vec![0; samples * format.frame_bytes()])
                });
            if let Some(frame) = frame {
                let nonzero = timing.observe_pcm(format, &frame);
                encoder.write(frame)?;
                if nonzero && return_volume.is_some() && session.has_sent_media() {
                    if draining.is_none() && session.peer_started()
                        && session.coordination_allows_playback() && session.check_cancelled().is_ok()
                    {
                        volume_watch = refresh_return_volume(
                            ctx, address, intent, render, generation, &mut return_volume,
                        );
                    } else {
                        return_volume = None;
                    }
                }
                if let Some((elapsed, zero_frames)) = pcm_startup.written(nonzero, Instant::now()) {
                    render.finish_startup_diagnostics();
                    crate::log(&format!(
                        "playback PCM: first nonzero frame {} ms after START, {zero_frames} preceding zero frames (source silence included), primer_queued_samples={}",
                        elapsed.as_millis(), startup_priming.buffered_samples()
                    ));
                }
                timing.frame(samples, status[1], lateness);
                outstanding += 1;
                clock.advance();
            } else {
                waiting_for_pcm = true;
            }
        }
        if active {
            let deferred_pcm = ready.is_some();
            let unit = match ready {
                Some(unit) => Some(unit),
                None => encoder.read()?,
            };
            if let Some(unit) = unit {
                outstanding = outstanding.saturating_sub(1);
                for mut packet in packets.push(unit, session.mtu)? {
                    if !session.check_route(ctx)? {
                        continue 'stream;
                    }
                    packets.stamp(&mut packet, Instant::now())?;
                    let packet_samples = timing.packet_samples(&packet);
                    let started = Instant::now();
                    let sent = session.media(&packet);
                    let finished = Instant::now();
                    let steady = !adjusting && draining.is_none()
                        && !ctx.capture_active.load(Ordering::Acquire)
                        && !ctx.mic_on.load(Ordering::Acquire);
                    if let Err(error) = sent {
                        timing.send(started, finished, false, packet_samples);
                        return Err(error);
                    }
                    timing.sample_render(finished, generation, || render.packet_counts(generation));
                    let debt = if let Some(target) = buffer.continuity_target(generation).filter(|_| steady) {
                        let exhausted = continuity.accepted(
                            finished,
                            packet_samples,
                            Duration::from_millis(target.into()),
                            offset_hns,
                        );
                        if mode == Mode::Eld && session.eld_aus == 1 && packet_samples == samples {
                            timing.sample_debt(continuity.debt_us());
                            buffer.accepted(session, generation, finished);
                        }
                        exhausted
                    } else {
                        continuity.reset();
                        buffer.reset_adaptive();
                        false
                    };
                    if mode == Mode::Eld {
                        let receiver = buffer.sample_receiver(
                            session, render, generation,
                            steady && host_time.is_some() && packet_samples == samples && !debt,
                        );
                        timing.sample_receiver(receiver, clock_reading);
                    }
                    timing.send(started, finished, true, packet_samples);
                }
                if mode == Mode::Eld && !deferred_pcm && !park_declined
                    && draining.is_none() && silence.due(Instant::now())
                {
                    let counts = if swipe_enabled() && microphone_quiet()? && buffer.can_park(generation) {
                        render.swipe_counts(generation)
                    } else {
                        None
                    };
                    let quiet = if silence.observe(Instant::now(), counts) && outstanding == 0
                        && packets.pending_units() == 0 && !pcm.has_partial() && !room.has_pending()
                    {
                        counts
                    } else {
                        None
                    };
                    if buffer.ready_for_park(session, render, generation, quiet)? {
                        match session.suspend() {
                            Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                                park_declined = true;
                                continue;
                            }
                            result => result?,
                        }
                        buffer.cleanup_before(render, || session.restore_media_timeout())?;
                        active = false;
                        parked = true;
                        room.reset();
                        silence = swipe_idle::Silence::default();
                        startup_priming.reset();
                        packets.clear();
                    }
                }
                // A send may have blocked past a generation change or an
                // overrun. Recheck control and PCM before the next unit.
                continue;
            }
        }
        let frame_wait = if active && !waiting_for_pcm {
            Some(timing::encoder_wait(
                clock
                    .until_due(observed_at, host_time)?
                    .saturating_sub(observed_at.elapsed()),
                outstanding,
            ))
        } else {
            None
        };
        thread::park_timeout(playback_wait(
            notifications
                .as_ref()
                .is_some_and(|notifications| notifications.available()),
            adjusting,
            next_poll.saturating_duration_since(Instant::now()),
            frame_wait,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_for_failed_link_check(watch: &LinkWatch) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !watch.worker.is_finished() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn failed_link_check_retries_the_current_request_but_not_a_cancelled_one() {
        let watch = LinkWatch::start(|| false, Duration::ZERO).unwrap();
        wait_for_failed_link_check(&watch);
        let live = finish_stream(watch.check_stream(Ok(())), Ok(())).unwrap_err();
        assert!(retry_playback(&live, || panic!("reader closed before recheck")));

        let cancelled = Err(io::Error::from(io::ErrorKind::Interrupted));
        let stopped = finish_stream(watch.check_stream(cancelled), Ok(())).unwrap_err();
        assert_eq!(stopped.kind(), io::ErrorKind::Interrupted);
        assert!(!retry_playback(&stopped, || {}));
    }

    #[test]
    fn blocked_windows_enumeration_cannot_hold_up_a_media_send_or_outlive_the_next_session() {
        let (entered, observed) = mpsc::channel();
        let (proceed, waiting) = mpsc::channel();
        let watch = LinkWatch::start(
            move || {
                entered.send(()).unwrap();
                waiting.recv_timeout(Duration::from_secs(3)).unwrap()
            },
            Duration::from_millis(1),
        ).unwrap();
        observed.recv_timeout(Duration::from_secs(3)).unwrap();
        watch.check_stream(Ok(())).unwrap();
        // A stale negative from the old worker cannot retire another connection.
        let replacement = LinkWatch::start(|| true, Duration::from_secs(10)).unwrap();
        proceed.send(false).unwrap();
        wait_for_failed_link_check(&watch);
        replacement.check_stream(Ok(())).unwrap();
        let LinkWatch { _cancel, worker } = replacement;
        drop(_cancel);
        worker.join().unwrap();
    }

    #[test]
    fn a_local_stall_can_reprime_only_with_budget_on_the_same_running_producer() {
        let running = [1, 960, 12, 9];
        for stall in [PlaybackStall::PcmOverrun, PlaybackStall::DeadlineMiss] {
            let error = io::Error::other(stall);
            assert!(can_reprime(&error, false, 1, running, 9));
            assert!(!can_reprime(&error, true, 1, running, 9));
            assert!(!can_reprime(&error, false, 1, running, 10));
            assert!(!can_reprime(&error, false, 0, [0, 0, 12, 9], 9));
            assert!(!can_reprime(
                &error,
                false,
                timing::ENCODER_INPUT_CAPACITY,
                running,
                9
            ));
        }
        for kind in [
            io::ErrorKind::NotConnected,
            io::ErrorKind::ConnectionReset,
            io::ErrorKind::ConnectionAborted,
            io::ErrorKind::Interrupted,
            io::ErrorKind::TimedOut,
            io::ErrorKind::Other,
        ] {
            assert!(!can_reprime(&io::Error::from(kind), false, 0, running, 9));
        }
    }

    #[test]
    fn short_primer_requires_single_unit_eld_at_a_game_target() {
        for target in [Some(15), Some(30), Some(60)] {
            assert!(short_primer(Mode::Eld, 1, Some(true), target));
            for (mode, units) in [(Mode::Aac, 1), (Mode::Eld, 2), (Mode::Eld, 3)] {
                assert!(!short_primer(mode, units, Some(true), target));
            }
        }
        for target in [None, Some(0), Some(20), Some(80)] {
            assert!(!short_primer(Mode::Eld, 1, Some(true), target));
        }
    }

    #[test]
    fn short_primer_requires_game_mode_even_with_a_saved_low_target() {
        for target in [Some(15), Some(30), Some(60)] {
            for enabled in [None, Some(false)] {
                assert!(!short_primer(Mode::Eld, 1, enabled, target));
            }
        }
    }

    #[test]
    fn a_slow_game_resume_keeps_the_first_sound_separate_from_the_new_backlog() {
        let reserve = Duration::from_millis(20);
        let start = Instant::now();
        let mut clock = FrameClock::new(480, start + reserve).unwrap();
        clock.advance(); // The retained onset takes the first deadline.
        let late_read = clock.deadline() + Duration::from_millis(10);
        let produced = late_read.duration_since(start).as_millis() as u32 * 48;
        for format in [pcm::SampleFormat::S16, pcm::SampleFormat::Float32] {
            for frames in [192, 480] {
                for (queued, drops) in [
                    (0, 0), (2_879, 0), (2_880, 0), (3_120, 0), (3_360, 0), (480, 1), (4_800, 12),
                ] {
                    let mut pcm = FrameAssembler::new_with_format(480, format).unwrap();
                    let mut signal = vec![0; frames * format.frame_bytes()];
                    signal[0] = 1;
                    assert!(swipe_idle::signal(format, &signal));
                    let mut onset = pcm.push(&signal).unwrap();
                    let clear = parked_backlog([1, queued, drops, 7], 0, reserve, &mut pcm, &mut onset);
                    let retained = if clear { 0 } else { queued };
                    assert!(retained + produced < 4_800, "queued={queued}, produced={produced}");
                    assert_eq!(clear, queued >= 2_880 || drops != 0);
                    if !clear && frames != 480 {
                        assert!(onset.is_none());
                        onset = pcm.push(&vec![2; (480 - frames) * format.frame_bytes()]).unwrap();
                    }
                    let frame = onset.unwrap();
                    assert_eq!(&frame[..signal.len()], signal.as_slice());
                    assert!(frame[signal.len()..].iter().all(|&b| b == if clear { 0 } else { 2 }));
                    assert!(!pcm.has_partial());
                    let mut primer = pcm::StartupPriming::new(Duration::from_millis(100), 480, format).unwrap();
                    primer.start_low_latency_eld(format);
                    for input in [Some(frame.clone()), None] {
                        let prefix = primer.next_frame(&mut pcm, input, false).unwrap().unwrap();
                        assert!(!swipe_idle::signal(format, &prefix));
                    }
                    assert_eq!(primer.next_frame(&mut pcm, None, false).unwrap(), Some(frame));
                }
            }
        }
    }

    #[test]
    fn parked_onset_retries_drops_but_leaves_park_on_producer_change() {
        for (prior, next) in [(0, 240), (u32::MAX, 0)] {
            let mut parked = true;
            let before = [1, 240, prior, 8];
            let after = [1, 4800, next, 8];
            assert!(!parked_onset_current(&mut parked, before, after));
            assert!(parked);
            assert!(parked_onset_current(&mut parked, after, [1, 4320, next, 8]));
        }
        for changed in [[0, 0, 0, 8], [0, 0, 0, 9], [1, 480, 0, 10], [1, 480, 240, 10]] {
            let mut parked = true;
            assert!(!parked_onset_current(&mut parked, [1, 240, 0, 8], changed));
            assert!(!parked);
        }
    }

    #[test]
    fn a_drop_during_aac_assembly_cannot_splice_or_consume_the_final_piece() {
        let mut pcm = FrameAssembler::new(1024).unwrap();
        let mut statuses = [[1, 544, 0, 8], [1, 64, 240, 8]].into_iter();
        let error = pcm
            .read_available(
                |limit| Ok(vec![1; limit]),
                || pcm_read_status(statuses.next().unwrap(), 8, 0),
            )
            .unwrap_err();
        assert_eq!(playback_recovery(&error), Some(PlaybackRecovery::Session));
        assert_eq!(pcm.buffered_samples(), 480);
        assert!(pcm_read_status([1, 240, 0, 8], 8, u32::MAX).is_err());
    }

    #[test]
    fn stop_between_reads_drains_only_verified_pcm_even_if_drop_count_changed() {
        for format in [pcm::SampleFormat::S16, pcm::SampleFormat::Float32] {
            for (generation, final_drops) in [(7u32, 0), (u32::MAX, 240)] {
                let stopped = [0, 0, final_drops, generation.wrapping_add(1)];
                assert!(PcmTail::just_stopped(generation, stopped));
                assert!(!pcm_overrun(stopped, generation, 0));
                assert!(pcm_overrun([1, 0, 240, generation], generation, 0));
                // New drivers return empty on mismatch. Legacy drivers can
                // return bytes which the caller must never add to the tail.
                for second in [Vec::new(), vec![2; format.read_bytes()]] {
                    let mut pcm = FrameAssembler::new_with_format(1024, format).unwrap();
                    let verified = vec![1; format.read_bytes()];
                    let mut reads = [verified.clone(), second].into_iter();
                    let mut statuses = [[1, 0, 0, generation], stopped].into_iter();
                    assert!(pcm
                        .read_available(
                            |_| Ok(reads.next().unwrap()),
                            || pcm_read_status(statuses.next().unwrap(), generation, 0),
                        )
                        .unwrap()
                        .is_none());
                    assert_eq!(pcm.buffered_samples(), 480);
                    let tail = pcm.finish().unwrap();
                    assert_eq!(&tail[..verified.len()], verified.as_slice());
                    assert!(tail[verified.len()..].iter().all(|byte| *byte == 0));
                    assert!(pcm.finish().is_none());
                }
            }
        }
    }

    #[test]
    fn a_replacement_during_read_discards_old_pcm_before_checking_drop_counters() {
        for changed in [[1, 480, 0, 10], [0, 0, 240, 9], [0, 0, 480, 12]] {
            let mut pcm = FrameAssembler::new(1024).unwrap();
            let mut statuses = [[1, 480, 240, 9], changed].into_iter();
            let frame = pcm
                .read_available(
                    |limit| Ok(vec![1; limit]),
                    || pcm_read_status(statuses.next().unwrap(), 9, 240),
                )
                .unwrap();
            assert!(frame.is_none());
            assert_eq!(pcm.buffered_samples(), 0);
        }
    }

    #[test]
    fn stop_flushes_partial_pcm_even_without_a_startup_primer() {
        for samples in [480, 1024] {
            let mut pcm = FrameAssembler::new(samples).unwrap();
            let mut primer =
                pcm::StartupPriming::new(Duration::ZERO, samples, pcm::SampleFormat::S16).unwrap();
            let partial = vec![3; 240 * 4];
            assert!(pcm.push(&partial).unwrap().is_none());
            let frame = primer.next_frame(&mut pcm, None, true).unwrap().unwrap();
            assert_eq!(&frame[..partial.len()], partial.as_slice());
            assert_eq!(frame.len(), samples * 4);
            assert!(frame[partial.len()..].iter().all(|byte| *byte == 0));
            assert!(primer.next_frame(&mut pcm, None, true).unwrap().is_none());
        }
    }

    #[test]
    fn a_late_tail_ends_normally_without_masking_send_errors_or_live_stalls() {
        let start = Instant::now();
        let mut clock = FrameClock::new(480, start).unwrap();
        clock.advance();
        let sent = start + Duration::from_millis(120);
        let due = clock.lateness(sent, None).unwrap();
        assert_eq!(due, Some(Duration::from_millis(110)));
        let mut timing = timing::Timing::new(Mode::Eld, 1);
        let error = timing.admit(due, 1).unwrap_err();
        assert!(can_reprime(&error, false, 1, [1, 960, 0, 7], 7));
        let mut tail = PcmTail::new(Mode::Eld, 8, start);
        assert!(!tail.complete(true, 1, 0));
        assert!(!tail.end_if_late(&io::Error::from(io::ErrorKind::TimedOut), sent));
        assert!(!tail.end_if_late(&io::Error::other(PlaybackStall::PcmOverrun), sent));
        assert!(!tail.interrupted(0, 8, sent));
        assert!(tail.end_if_late(&error, sent));
        assert!(tail.interrupted(0, 8, sent));
    }

    #[test]
    fn pcm_tail_cannot_survive_a_new_producer_generation_or_timeout() {
        assert!(PcmTail::just_stopped(7, [0, 0, 0, 8]));
        assert!(PcmTail::just_stopped(u32::MAX, [0, 0, 0, 0]));
        assert!(!PcmTail::just_stopped(7, [1, 0, 0, 8]));
        assert!(!PcmTail::just_stopped(7, [0, 0, 0, 10]));
        let started = Instant::now();
        let tail = PcmTail::new(Mode::Eld, 8, started);
        assert!(!tail.interrupted(0, 8, started));
        assert!(!tail.interrupted(0, 8, started + Duration::from_millis(249)));
        assert!(tail.interrupted(1, 8, started));
        assert!(tail.interrupted(0, 9, started));
        assert!(tail.interrupted(1, 9, started));
        assert!(tail.interrupted(0, 8, started + Duration::from_millis(250)));
    }

    #[test]
    fn startup_repair_reopens_once_only_after_control_close() {
        let mut repair = None;
        let (address, intent) = (7, 3);
        assert!(queue_startup_repair(&mut repair, address, intent, true));
        assert!(!queue_startup_repair(&mut repair, address, intent, true));
        assert!(!transition_startup_repair(
            &mut repair,
            address,
            intent,
            true,
            StartupRepairPhase::Ready,
            StartupRepairPhase::Finished,
        ));
        assert!(transition_startup_repair(
            &mut repair,
            address,
            intent,
            true,
            StartupRepairPhase::Pending,
            StartupRepairPhase::Draining,
        ));
        // A failed close cannot release playback for another attempt.
        assert!(!transition_startup_repair(
            &mut repair,
            address,
            intent,
            false,
            StartupRepairPhase::Draining,
            StartupRepairPhase::Ready,
        ));
        assert!(transition_startup_repair(
            &mut repair,
            address,
            intent,
            true,
            StartupRepairPhase::Draining,
            StartupRepairPhase::Ready,
        ));
        assert!(transition_startup_repair(
            &mut repair,
            address,
            intent,
            true,
            StartupRepairPhase::Ready,
            StartupRepairPhase::Finished,
        ));
        assert!(!queue_startup_repair(&mut repair, address, intent, true));
        assert!(!transition_startup_repair(
            &mut repair,
            address,
            intent,
            true,
            StartupRepairPhase::Ready,
            StartupRepairPhase::Finished,
        ));
    }

    #[test]
    fn startup_repair_ignores_stale_requests_disconnects_and_receipts() {
        let mut repair = None;
        assert!(!queue_startup_repair(&mut repair, 7, 3, false));
        assert!(!queue_startup_repair(&mut repair, 7, 4, true));
        assert!(repair.is_none());
        assert!(queue_startup_repair(&mut repair, 7, 3, true));
        assert!(queue_startup_repair(&mut repair, 8, 5, true));
        for (address, intent, current) in [(7, 3, true), (8, 3, true), (8, 5, false)] {
            assert!(!queue_startup_repair(&mut repair, address, intent, false));
            assert!(!transition_startup_repair(
                &mut repair,
                address,
                intent,
                current,
                StartupRepairPhase::Pending,
                StartupRepairPhase::Draining,
            ));
        }
        assert!(transition_startup_repair(
            &mut repair,
            8,
            5,
            true,
            StartupRepairPhase::Pending,
            StartupRepairPhase::Draining,
        ));
        assert!(!transition_startup_repair(
            &mut repair,
            8,
            3,
            true,
            StartupRepairPhase::Draining,
            StartupRepairPhase::Ready,
        ));
    }

    #[test]
    fn connection_poll_rechecks_new_requests_without_shortening_same_request_backoff() {
        let now = Instant::now();
        let next_poll = now + Duration::from_secs(1);
        let connected_intent = 3;
        assert!(!connection_poll_due(
            now,
            next_poll,
            connected_intent,
            connected_intent
        ));
        assert!(connection_poll_due(now, next_poll, 4, connected_intent));
        assert!(connection_poll_due(now, next_poll, 5, connected_intent));
        assert!(!connection_poll_due(now, next_poll, 5, 5));
        assert!(connection_poll_due(next_poll, next_poll, 5, 5));
    }

    #[test]
    fn typed_playback_stalls_select_session_recovery_after_successful_cleanup() {
        for stall in [PlaybackStall::PcmOverrun, PlaybackStall::DeadlineMiss] {
            let error = finish_stream(Err(io::Error::other(stall)), Ok(())).unwrap_err();
            assert_eq!(playback_recovery(&error), Some(PlaybackRecovery::Session));
            let same_text = io::Error::other(error.to_string());
            assert_eq!(playback_recovery(&same_text), None);
        }
        for kind in [io::ErrorKind::NotConnected, io::ErrorKind::ConnectionReset] {
            assert_eq!(
                playback_recovery(&io::Error::from(kind)),
                Some(PlaybackRecovery::Endpoint)
            );
        }
    }

    #[test]
    fn failed_cleanup_blocks_stall_and_transport_retries() {
        for stream_error in [
            io::Error::other(PlaybackStall::PcmOverrun),
            io::Error::other(PlaybackStall::DeadlineMiss),
            io::Error::other(PlaybackStall::LinkUnconfirmed),
            io::Error::from(io::ErrorKind::ConnectionReset),
        ] {
            let error = finish_stream(
                Err(stream_error),
                Err(io::Error::new(
                    io::ErrorKind::ConnectionReset,
                    "restore failed",
                )),
            )
            .unwrap_err();
            assert!(error.to_string().contains("restore failed"));
            assert_eq!(playback_recovery(&error), None);
        }
    }

    #[test]
    fn stream_failures_keep_their_error_when_cleanup_succeeds() {
        for kind in [
            io::ErrorKind::InvalidData,
            io::ErrorKind::Unsupported,
            io::ErrorKind::Other,
            io::ErrorKind::ConnectionAborted,
            io::ErrorKind::Interrupted,
        ] {
            let error = finish_stream(Err(io::Error::from(kind)), Ok(())).unwrap_err();
            assert_eq!(error.kind(), kind);
            assert_eq!(playback_recovery(&error), None);
        }
        assert!(finish_stream(Ok(()), Ok(())).is_ok());
        assert!(finish_stream(Ok(()), Err(io::Error::other("gate failed"))).is_err());
    }

    #[test]
    fn notification_waits_preserve_frame_and_control_deadlines_and_polling_fallback() {
        let ms = Duration::from_millis;
        assert_eq!(playback_wait(true, false, ms(20), Some(ms(4))), ms(4));
        assert_eq!(playback_wait(true, false, ms(2), Some(ms(9))), ms(2));
        assert_eq!(
            playback_wait(true, false, ms(20), Some(Duration::ZERO)),
            Duration::ZERO
        );
        // Once a due frame has no PCM, wait for data instead of spinning on its deadline.
        assert_eq!(playback_wait(true, false, ms(20), None), ms(20));
        assert_eq!(playback_wait(false, false, ms(20), None), ms(1));
        assert_eq!(playback_wait(true, true, ms(20), Some(ms(4))), ms(1));
        assert_eq!(
            playback_wait(false, true, Duration::ZERO, None),
            Duration::ZERO
        );
    }

    #[test]
    fn old_transport_cannot_publish_ready_over_a_new_reconnect() {
        assert!(publication_current(4, 4, 7, 7, true));
        assert!(!publication_current(4, 4, 7, 7, false));
        assert!(!publication_current(5, 4, 7, 7, true));
        assert!(!publication_current(4, 4, 8, 7, true));
    }

    #[test]
    fn playback_shutdown_waits_for_microphone_cleanup() {
        assert!(!shutdown_complete(false, false));
        assert!(!shutdown_complete(true, false));
        assert!(shutdown_complete(true, true));
    }

    #[test]
    fn pcm_startup_reports_once_per_activation_and_waits_through_source_silence() {
        let now = Instant::now();
        let mut startup = PcmStartup::default();
        assert_eq!(startup.written(true, now), None);
        startup.start(now);
        for millis in 1..=1000 {
            assert_eq!(
                startup.written(false, now + Duration::from_millis(millis)),
                None
            );
        }
        assert_eq!(
            startup.written(true, now + Duration::from_millis(1200)),
            Some((Duration::from_millis(1200), 1000))
        );
        assert_eq!(
            startup.written(false, now + Duration::from_millis(1300)),
            None
        );
        assert_eq!(
            startup.written(true, now + Duration::from_millis(1400)),
            None
        );
        startup.start(now + Duration::from_secs(2));
        assert_eq!(
            startup.written(true, now + Duration::from_millis(2005)),
            Some((Duration::from_millis(5), 0))
        );
        startup.start(now + Duration::from_secs(3));
        assert_eq!(startup.written(false, now + Duration::from_secs(3)), None);
        startup.start(now + Duration::from_secs(4));
        assert_eq!(
            startup.written(true, now + Duration::from_millis(4005)),
            Some((Duration::from_millis(5), 0))
        );
    }

    #[test]
    fn pcm_tail_collects_both_delayed_aac_outputs_before_suspending() {
        let mut tail = PcmTail::new(Mode::Aac, 7, Instant::now());
        assert!(!tail.complete(true, 0, 0));
        assert!(!tail.pad(2, 0));
        assert!(!tail.complete(false, 2, 0));
        assert!(!tail.complete(false, 1, 0));
        assert!(tail.pad(1, 0));
        // The worker has not published the first output yet.
        assert!(!tail.complete(false, 2, 0));
        assert!(!tail.pad(2, 0));
        // One lookahead remains. Feed the second pad and wait for the final AU.
        assert!(!tail.complete(false, 1, 0));
        assert!(tail.pad(1, 0));
        assert!(!tail.complete(false, 2, 0));
        assert!(!tail.complete(true, 1, 0));
        assert!(!tail.complete(false, 1, 1));
        assert!(tail.complete(false, 1, 0));
        assert!(!tail.pad(1, 0));
        let mut empty = PcmTail::new(Mode::Aac, 8, Instant::now());
        assert!(empty.complete(false, 0, 0));
        assert!(!empty.pad(0, 0));
    }

    #[test]
    fn pcm_tail_flushes_eld_then_finishes_each_packet_group() {
        for aus in 1..=3 {
            for pending in 0..aus {
                let mut tail = PcmTail::new(Mode::Eld, 7, Instant::now());
                assert!(!tail.pad(1, pending));
                assert!(!tail.complete(false, 1, pending));
                // A full packet still needs a new group for the delayed audio.
                for units in pending..aus {
                    assert!(!tail.complete(false, 0, units));
                    assert!(tail.pad(0, units));
                    assert!(!tail.pad(1, units));
                    assert!(!tail.complete(false, 1, units));
                }
                assert!(!tail.complete(true, 0, 0));
                assert!(tail.complete(false, 0, 0));
                assert!(!tail.pad(0, 0));
            }
        }
    }

    #[test]
    fn initial_activation_reuses_the_encoder_but_resumes_reinitialize_it() {
        use std::cell::Cell;
        let initializations = Cell::new(1);
        let mut link = LinkBudget::new(false, None);
        let mut fresh = true;
        for expected in [1, 2, 3] {
            prime_output(
                480,
                Duration::from_millis(20),
                || {
                    link.prepare_encoder(
                        Mode::Eld,
                        256_000,
                        false,
                        std::mem::take(&mut fresh),
                        || panic!("fixed bitrate queried Wi-Fi"),
                        |_| {
                            initializations.set(initializations.get() + 1);
                            Ok(())
                        },
                    )
                },
                || Ok(Vec::new()),
            )
            .unwrap();
            assert_eq!(initializations.get(), expected);
            assert!(!fresh);
        }
    }

    #[test]
    fn encoder_restart_failure_prevents_start_and_pcm_consumption() {
        let mut link = LinkBudget::new(true, None);
        let error = prime_output(
            480,
            Duration::from_millis(20),
            || {
                link.prepare_encoder(
                    Mode::Eld,
                    256_000,
                    true,
                    true,
                    || Ok(true),
                    |budget| {
                        assert_eq!(budget, Some(174));
                        Err(io::Error::other("encoder failed"))
                    },
                )?;
                panic!("failed encoder must not start playback");
            },
            || panic!("failed encoder must not consume PCM"),
        );
        assert_eq!(error.err().unwrap().to_string(), "encoder failed");
    }

    #[test]
    fn pause_while_priming_never_binds_the_successors_clock() {
        let now = Instant::now();
        let reserve = Duration::from_millis(20);
        let mut clock = FrameClock::new(480, now + reserve).unwrap();
        let running = [1, 0, 7, u32::MAX];
        let snapshot = |generation| render::ClockStatus {
            generation,
            phase: 0,
            real_hns: 50_000,
            virtual_hns: 50_000,
        };
        let result = primed_status(u32::MAX, &mut clock, reserve, running, || {
            Ok(Some(snapshot(0)))
        });
        assert_eq!(result.unwrap(), None);
        assert_eq!(clock.until_due(now, None).unwrap(), reserve);

        for changed in [[0, 0, 7, 0], [1, 480, 7, 1]] {
            let result = primed_status(u32::MAX, &mut clock, reserve, changed, || {
                panic!("a stopped or replaced producer needs no clock")
            });
            assert_eq!(result.unwrap(), None);
        }

        let resumed = [1, 480, 7, 1];
        let result = primed_status(1, &mut clock, reserve, resumed, || Ok(Some(snapshot(1))));
        assert_eq!(result.unwrap(), Some(resumed));
        assert_eq!(clock.until_due(now, Some(50_000)).unwrap(), reserve);
    }

    #[test]
    fn priming_preserves_clock_failures_and_legacy_timing() {
        let now = Instant::now();
        let mut clock = FrameClock::new(480, now).unwrap();
        let running = [1, 0, 0, 9];
        let error = primed_status(9, &mut clock, Duration::ZERO, running, || {
            Err(io::Error::from(io::ErrorKind::ConnectionReset))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
        let legacy = primed_status(9, &mut clock, Duration::ZERO, running, || Ok(None));
        assert_eq!(legacy.unwrap(), Some(running));
        assert_eq!(clock.until_due(now, None).unwrap(), Duration::ZERO);
    }

    #[test]
    fn start_and_restart_discard_backlog_before_priming() {
        use std::cell::RefCell;
        use std::collections::VecDeque;
        for samples in [480, 1024] {
            for reserve_ms in [20, 30, 50] {
                if samples == 1024 && reserve_ms == 20 {
                    continue;
                }
                let reserve = Duration::from_millis(reserve_ms);
                let queue = RefCell::new(VecDeque::new());
                for _ in 0..2 {
                    let before = Instant::now();
                    let clock = prime_output(
                        samples,
                        reserve,
                        || {
                            // A 150 ms START response leaves the newest 100 ms in the driver ring.
                            queue.borrow_mut().extend(vec![vec![7; MAX_READ_BYTES]; 10]);
                            Ok(())
                        },
                        || Ok(queue.borrow_mut().pop_front().unwrap_or_default()),
                    )
                    .unwrap();
                    let after = Instant::now();
                    assert!(queue.borrow().is_empty());
                    assert!(clock.deadline() >= before + reserve);
                    assert!(clock.deadline() <= after + reserve);
                }
            }
        }
        let reserve = Duration::from_millis(50);
        assert!(prime_output(480, reserve, || Ok(()), || Ok(vec![1; MAX_READ_BYTES])).is_err());
        let error = prime_output(
            480,
            reserve,
            || Err(io::Error::other("START rejected")),
            || {
                panic!("failed START must not consume PCM");
            },
        );
        assert!(error.is_err());
    }

    #[test]
    fn local_overrun_during_capture_waits_for_quiet_then_one_fresh_session() {
        use crate::mic_lifecycle::{playback_allows_microphone, Action, Lifecycle, Phase};
        let owner = RestartOwner { address: 1, intent: 3, connection: 7, revision: 0 };
        let selected = Selection::new(PlaybackMode::AacEld);
        let mut state = ntpods_ipc::Snapshot {
            connected: true,
            playback_native_driver: true,
            playback_state: "ready".into(),
            mic_capture_active: true,
            ..Default::default()
        };
        let mut mic = Lifecycle::default();
        assert_eq!(mic.tick(0, playback_allows_microphone(&state), true), Action::Start);
        mic.start_attempted();
        mic.pcm_received(10);
        let stall = Err(io::Error::other(PlaybackStall::PcmOverrun));
        assert!(local_stall(&stall));
        assert!(retry_playback(&stall.unwrap_err(), || panic!("reader released")));
        let mut restart = MicRestart { owner, ready: None };
        state.playback_state = "error".into();
        assert_eq!(mic.tick(20, playback_allows_microphone(&state), true), Action::Stop);
        mic.stop_completed(30, true);
        mic.observe_read(30, true);
        assert!(restart.request(&mic).is_none());
        assert_eq!(mic.tick(530, false, true), Action::ResetAudio);
        state.mic_state = "recovering".into();
        state.mic_uplink_active = mic.uplink_active;
        let admitted = |restart: &MicRestart, candidate| selected.should_attempt(
            None, false, &state, restart.admits(candidate), false, true,
        );
        assert!(!admitted(&restart, owner));
        let receipt = restart.request(&mic).unwrap();
        assert!(restart.request(&mic).is_none());
        for stale in [
            RestartOwner { address: 2, ..owner }, RestartOwner { intent: 5, ..owner },
            RestartOwner { connection: 11, ..owner }, RestartOwner { revision: 1, ..owner },
        ] {
            assert!(!admitted(&restart, stale));
        }
        assert!(admitted(&restart, owner));
        let mut ready = restart.ready.take();
        assert!(!admitted(&restart, owner));
        MicRestart::confirm(&mut ready, 1, false, || panic!("START pending")).unwrap();
        assert_eq!(receipt.try_recv(), Err(mpsc::TryRecvError::Empty));
        state.playback_state = "ready".into();
        MicRestart::confirm(&mut ready, 1, true, || Ok(())).unwrap();
        receipt.try_recv().unwrap().apply(&mut mic, 1_100);
        assert_eq!(mic.tick(1_600, true, true), Action::None);
        assert_eq!(mic.phase, Phase::Idle);
        assert_eq!(mic.tick(1_601, playback_allows_microphone(&state), true), Action::Start);
    }

    #[test]
    fn suspension_during_replacement_returns_the_receiver_to_the_quiet_barrier() {
        use crate::mic_lifecycle::{Action, Lifecycle, Phase};
        let owner = RestartOwner { address: 1, intent: 3, connection: 7, revision: 0 };
        let mut restart = MicRestart { owner, ready: None };
        let mut mic = Lifecycle::default();
        mic.tick(0, true, true);
        mic.start_attempted();
        assert_eq!(mic.tick(1, false, true), Action::Stop);
        mic.stop_completed(1, true);
        mic.observe_read(1, true);
        assert_eq!(mic.tick(501, false, true), Action::ResetAudio);
        let receipt = restart.request(&mic).unwrap();
        let mut barrier = coordination::SuspendBarrier::default();
        let now = Instant::now();
        assert!(barrier.begin(1, now));
        assert_eq!(mic.quiet_for_windows(), Some(false));
        MicRestart::suspend(&mut restart.ready);
        let outcome = receipt.try_recv().unwrap();
        assert_eq!(outcome, RestartOutcome::Suspended);
        outcome.apply(&mut mic, 1_100);
        assert_eq!(mic.phase, Phase::Stopping);
        assert_eq!(mic.quiet_for_windows(), Some(false));
        mic.observe_read(1_100, true);
        mic.audio_packet(1_110);
        assert_eq!(mic.tick(1_609, true, true), Action::None);
        assert!(!barrier.ready(1, now, mic.quiet_for_windows().unwrap()).unwrap());
        assert_eq!(mic.tick(1_610, true, true), Action::None);
        assert!(barrier.ready(1, now + Duration::from_millis(510),
            mic.quiet_for_windows().unwrap()).unwrap());
        assert_eq!(mic.phase, Phase::Idle);
        mic.set_windows_suspended(false);
        assert_eq!(mic.tick(1_611, true, true), Action::Start);
    }

    #[test]
    fn failed_stop_or_replacement_cannot_confirm_mic_recovery() {
        use crate::mic_lifecycle::{Action, Lifecycle};
        let owner = RestartOwner { address: 1, intent: 3, connection: 7, revision: 0 };
        assert!(!local_stall(&Err(io::Error::other(PlaybackStall::LinkUnconfirmed))));
        assert!(!local_stall(&finish_stream(
            Err(io::Error::other(PlaybackStall::PcmOverrun)), Err(io::Error::other("cleanup"))
        )));
        for stopped in [false, true] {
            let mut restart = MicRestart { owner, ready: None };
            let mut mic = Lifecycle::default();
            mic.tick(0, true, true);
            mic.start_attempted();
            assert_eq!(mic.tick(10, false, true), Action::Stop);
            mic.stop_completed(10, stopped);
            mic.observe_read(10, true);
            if !stopped {
                assert_eq!(mic.tick(2_010, false, true), Action::RetryStop);
                mic.stop_completed(2_010, false);
                mic.observe_read(2_010, true);
            }
            assert_eq!(mic.tick(4_010, false, true), Action::ResetAudio);
            let receipt = restart.request(&mic);
            assert_eq!(receipt.is_some(), stopped);
            if let Some(receipt) = receipt {
                assert!(MicRestart::confirm(&mut restart.ready, 0, false,
                    || Err(io::ErrorKind::Interrupted.into())).is_err());
                assert_eq!(receipt.try_recv(), Err(mpsc::TryRecvError::Disconnected));
            }
            mic.reset_completed(4_010, false);
            assert_eq!(mic.tick(4_510, true, true), Action::Reconnect);
        }
    }

    #[test]
    fn capture_and_session_reset_revoke_even_a_quick_volume_return() {
        let ctx = Ctx::for_test();
        let route = || ctx.auto_pause.lock().unwrap().phone_return;
        let source = |radio, activity| {
            crate::media::observe_route(&ctx, &[4, 0, 4, 0, 14, 0, radio, 0, 0, 0, 0, 0, activity], &[17])
        };
        source(18, 2);
        let hold = route().held_since().unwrap();
        source(18, 0);
        source(17, 2);
        let returned = route().volume_return(hold).unwrap();
        crate::companion::microphone_started(&ctx);
        assert!(!route().volume_current(returned));
        let manual = Instant::now();
        crate::media::reset_route(&ctx);
        assert!(!route().volume_current(manual));
    }

    #[test]
    fn reset_reaches_worker_and_new_intent_cancels_ownership() {
        let (sender, requests) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        *CONTROL.lock().unwrap() = Some(Control {
            address: 1,
            intent: 3,
            reset: sender,
            stop: stop.clone(),
            windows_suspended: false,
            companion_return: None,
        });
        let _registration = Registration;
        let take_return = || CONTROL.lock().unwrap().as_mut().unwrap().companion_return.take();
        companion_acquired(2, 3);
        companion_acquired(1, 5);
        assert!(take_return().is_none());
        companion_acquired(1, 3);
        assert!(take_return().is_some());
        assert!(!windows_audio_suspended(1));
        set_windows_suspended(2, 3, true);
        set_windows_suspended(1, 5, true);
        assert!(!windows_audio_suspended(1));
        set_windows_suspended(1, 3, true);
        assert!(windows_audio_suspended(1));
        companion_acquired(1, 3);
        assert!(take_return().is_none());
        assert!(!windows_audio_suspended(2));
        set_windows_suspended(1, 3, false);
        assert!(!windows_audio_suspended(1));
        // A delayed reset for intent 1 observes the replacement owner for intent 3.
        // A stale request for the registered owner must also leave its queue alone.
        for (address, intent, latest) in [(1, 1, 3), (2, 1, 3), (1, 3, 5), (2, 3, 3)] {
            let result = reset_if_active_with(address, intent, false, || {
                assert!(CONTROL.try_lock().is_err());
                intent == latest
            });
            assert_eq!(result, Some((1223, 1223)));
            assert!(!stop.load(Ordering::Acquire));
            assert!(matches!(requests.try_recv(), Err(mpsc::TryRecvError::Empty)));
        }
        let worker = thread::spawn(move || {
            let Reset(reply) = requests.recv_timeout(Duration::from_secs(1)).unwrap();
            reply.send(Ok(())).unwrap();
            let Reset(reply) = requests.recv_timeout(Duration::from_secs(1)).unwrap();
            reply.send(Err(io::Error::other("reset failed"))).unwrap();
        });
        assert_eq!(reset_if_active_with(1, 3, false, || true), Some((0, 0)));
        assert_eq!(reset_if_active_with(1, 3, true, || true), Some((1460, 1460)));
        assert!(stop.load(Ordering::Acquire));
        worker.join().unwrap();
        stop.store(false, Ordering::Release);
        assert_eq!(reset_if_active_with(1, 5, true, || true), Some((1223, 1223)));
        assert!(stop.load(Ordering::Acquire));
        drop(_registration);
        assert!(!windows_audio_suspended(1));
        assert_eq!(reset_if_active(1, 3, false), None);
    }

    #[test]
    fn disconnected_native_reconnect_does_not_require_an_existing_session() {
        assert_eq!(
            reset_without_session(true, false, || false, || true),
            Some((0, 0))
        );
        assert_eq!(
            reset_without_session(true, false, || true, || true),
            Some((1167, 1167))
        );
        assert_eq!(
            reset_without_session(
                false,
                true,
                || panic!("not native"),
                || panic!("not native")
            ),
            None
        );
    }

    #[test]
    fn retained_bluetooth_link_reconnect_waits_for_cleanup_then_rearms_playback() {
        let mut pending = crate::PendingAudioDisconnect::default();
        let selected = Selection::new(PlaybackMode::AacEld);
        let mut state = ntpods_ipc::Snapshot {
            playback_state: "starting".into(),
            ..Default::default()
        };
        let attempted = Some((selected.revision, 1));
        pending.queue_disconnect(2);
        assert!(pending.blocks_playback());
        assert_eq!(pending.take(), Some((2, true)));
        assert_eq!(pending.queue_connect(3), None);
        assert_eq!(pending.take(), Some((3, true)));
        assert!(pending.blocks_playback());
        // Windows can retain its link after AAP closes; only reconnect can skip reset.
        assert_eq!(
            reset_without_session(true, false, || true, || true),
            Some((1167, 1167))
        );
        assert_eq!(
            reset_without_session(true, true, || true, || true),
            Some((0, 0))
        );
        pending.rebuild_finished(true);
        assert!(!pending.blocks_playback());
        assert!(!selected.should_attempt(
            selection::attempted_revision(attempted, 3),
            false,
            &state,
            false,
            false,
            true,
        ));
        state.connected = true;
        assert!(selected.should_attempt(
            selection::attempted_revision(attempted, 3),
            false,
            &state,
            false,
            false,
            true,
        ));
        assert!(!selected.should_attempt(None, true, &state, false, false, true));

        pending.queue_disconnect(4);
        assert_eq!(pending.queue_connect(5), None);
        assert_eq!(pending.take(), Some((5, true)));
        pending.queue_disconnect(6);
        assert_eq!(
            reset_without_session(true, true, || true, || false),
            Some((1223, 1223))
        );
        pending.rebuild_finished(false);
        assert!(pending.blocks_playback());
        assert_eq!(pending.take(), Some((6, true)));
    }

    #[test]
    fn native_reconnect_rechecks_intent_after_querying_the_link() {
        use std::cell::Cell;
        for connected in [false, true] {
            let current = Cell::new(true);
            assert_eq!(
                reset_without_session(
                    true,
                    false,
                    || {
                        current.set(false);
                        connected
                    },
                    || current.get(),
                ),
                Some((1223, 1223))
            );
        }
    }
}
