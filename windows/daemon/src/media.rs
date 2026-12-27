//! Auto-pause through SMTC, with local Plexamp control for its keyboard-only player.
//! Ear removal pauses only a player using the selected AirPods output.
//! Resume applies only to the session and pause owned by NTPods.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::{aap, bt, Ctx};
use windows::Foundation::{
    AsyncStatus, EventRegistrationToken, IAsyncOperation, TypedEventHandler,
};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as SessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
    MediaPropertiesChangedEventArgs, PlaybackInfoChangedEventArgs,
};

pub struct AutoPausePolicy {
    enabled: bool,
    revision: u64,
    route: AudioRoute,
    #[cfg(feature = "experimental-playback")]
    pub(crate) phone_return: crate::playback::phone_return::Route,
}

#[derive(Default)]
struct AudioRoute {
    owner: Option<bool>,
    other_host: bool,
    call: Option<u64>,
}

impl AudioRoute {
    fn source(&mut self, radio: u64, activity: u8, local: &[u64]) {
        match activity {
            0 if self.call == Some(radio) || radio == 0 => self.call = None,
            // Native playback tracks the remote caller through departure and a fresh grant.
            1 if !cfg!(feature = "experimental-playback") || local.contains(&radio) => {
                self.call = Some(radio)
            }
            2 => {
                if self.call == Some(radio) {
                    self.call = None;
                }
                // Failed radio discovery cannot turn an active source into this PC.
                self.other_host = !local.contains(&radio);
            }
            // A combined mask can span two hosts. A remote reporter is busy,
            // but its report cannot establish who owns the route or end a call.
            3..=0x3f if !local.contains(&radio) => self.other_host = true,
            _ => {}
        }
        // Idle, a paired device list or an unknown activity cannot grant ownership.
    }
}

impl AutoPausePolicy {
    #[cfg(feature = "experimental-playback")]
    pub(crate) fn allows_return_volume(&self, companion_acquired: bool) -> bool {
        // A retained START can supersede an earlier source report without a new AAP owner event.
        self.route.call.is_none() && (self.phone_return.volume_granted()
            || (companion_acquired && self.allows_media()))
    }

    fn allows_media(&self) -> bool {
        #[cfg(feature = "experimental-playback")]
        if self.phone_return.held_since().is_some() {
            return false;
        }
        self.route.owner != Some(false) && !self.route.other_host && self.route.call.is_none()
    }

    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            revision: 0,
            route: AudioRoute::default(),
            #[cfg(feature = "experimental-playback")]
            phone_return: Default::default(),
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if !enabled {
            // A quick off/on must still revoke the old resume permission.
            self.cancel_pending();
        }
        self.enabled = enabled;
    }

    pub fn permission(&self, local_audio_route: bool) -> Option<u64> {
        (self.enabled && local_audio_route).then_some(self.revision)
    }

    pub fn cancel_pending(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

pub(crate) fn audio_owned(ctx: &Ctx) -> bool {
    let policy = ctx.auto_pause.lock().unwrap();
    policy.route.owner == Some(true) && policy.allows_media()
}

#[cfg(feature = "experimental-playback")]
pub(crate) fn allows_windows_audio(ctx: &Ctx) -> bool {
    ctx.auto_pause.lock().unwrap().allows_media()
}

// Opening the Windows output while a phone hold is in force gives the
// playback worker a way to observe real PC demand. Keep the hold in place:
// neither media controls nor START are authorized by an idle source report.
#[cfg(feature = "experimental-playback")]
pub(crate) fn allows_endpoint_setup(ctx: &Ctx) -> bool {
    let policy = ctx.auto_pause.lock().unwrap();
    if policy.phone_return.held_since().is_none() {
        return policy.allows_media();
    }
    policy.route.owner != Some(false)
        && policy.route.call.is_none()
        && policy.route.other_host
        && policy.phone_return.can_park_after_media()
}

pub(crate) fn native_media_route(ctx: &Ctx, address: u64) -> bool {
    if address == 0
        || ctx.mac() != address
        || ctx.shutting_down.load(Ordering::Acquire)
        || ctx.user_disconnected.load(Ordering::Acquire)
        || ctx.capture_active.load(Ordering::Acquire)
        || !ctx.auto_pause.lock().unwrap().allows_media()
    {
        return false;
    }
    let state = ctx.state.lock().unwrap();
    state.connected
        && !state.link_stale
        && state.audio_output_ready
        && (state.playback_mode == ntpods_ipc::PlaybackMode::Windows
            || ctx.connect_requested.audio_requested())
}

pub(crate) fn reset_route(ctx: &Ctx) {
    {
        let mut policy = ctx.auto_pause.lock().unwrap();
        policy.route = AudioRoute::default();
        #[cfg(feature = "experimental-playback")]
        {
            // Losing controls during a phone takeover is not a release by the phone.
            if policy.phone_return.held_since().is_some() && !ctx.connect_requested.audio_requested() {
                ctx.case_wake.lock().unwrap().require_fresh_idle();
            }
            policy.phone_return = Default::default();
            policy.phone_return.revoke_volume(Instant::now());
        }
        policy.cancel_pending();
    }
    ctx.conv_duck.lock().unwrap().cancel();
    let mut state = ctx.state.lock().unwrap();
    state.audio_owned = None;
    state.conversation_ducking = false;
}

pub(crate) fn observe_route(ctx: &Ctx, data: &[u8], local: &[u64]) {
    if let Some(hosts) = aap::parse_connected_devices(data) {
        let mut policy = ctx.auto_pause.lock().unwrap();
        #[cfg(feature = "experimental-playback")]
        policy.phone_return.hosts(&hosts, local, Instant::now());
        #[cfg(not(feature = "experimental-playback"))]
        if policy.route.call.is_some_and(|caller| {
            !local.contains(&caller)
                && hosts.iter().any(|(radio, _)| local.contains(radio))
                && !hosts.iter().any(|(radio, _)| *radio == caller)
        }) {
            policy.route.call = None;
            policy.route.other_host = true;
        }
        return;
    }
    let owner = aap::parse_audio_ownership(data);
    let source = aap::parse_audio_source(data);
    if owner.is_none() && source.is_none() {
        return;
    }
    let blocked = {
        let mut policy = ctx.auto_pause.lock().unwrap();
        if let Some(owned) = owner {
            #[cfg(feature = "experimental-playback")]
            policy.phone_return.ownership(owned, Instant::now());
            policy.route.owner = Some(owned);
            if owned {
                policy.route.other_host = false;
            }
        }
        if let Some((radio, activity)) = source {
            policy.route.source(radio, activity, local);
            #[cfg(feature = "experimental-playback")]
            policy.phone_return.source(radio, activity, local, Instant::now());
        }
        let blocked = !policy.allows_media();
        if blocked {
            // Even a release and reacquisition between two wear samples revokes the ticket.
            policy.cancel_pending();
        }
        blocked
    };
    if let Some(ours) = owner {
        crate::log(&format!("route: ownership local={ours}"));
    }
    if let Some((radio, activity)) = source {
        let host = if radio == 0 { "unspecified" } else if local.contains(&radio) { "pc" } else { "other" };
        crate::log(&format!("route: source={host} activity={activity}"));
    }
    if blocked {
        ctx.conv_duck.lock().unwrap().cancel();
    }
    let changed = {
        let mut state = ctx.state.lock().unwrap();
        let before = (state.audio_owned, state.conversation_ducking);
        if owner.is_some() {
            state.audio_owned = owner;
        }
        if blocked {
            state.conversation_ducking = false;
        }
        before != (state.audio_owned, state.conversation_ducking)
    };
    if changed {
        ctx.push_state();
    }
}

pub(crate) fn conversation_status(ctx: &Ctx, address: u64, status: u8) {
    if !native_media_route(ctx, address) {
        ctx.conv_duck.lock().unwrap().cancel();
    } else {
        let target = ctx.volume_target();
        let guard = crate::companion::ResumeGuard::capture(ctx);
        // Check under the same lock as an immediate Off restore, so a speech
        // event already being dispatched cannot reapply a disabled duck.
        let mut duck = ctx.conv_duck.lock().unwrap();
        let enabled = crate::device_settings::conversation_awareness(&ctx.state.lock().unwrap());
        if enabled == Some(false) {
            duck.restore();
        } else {
            let current = ctx.clone();
            duck.on_status(status, address, target, move || {
                guard.is_some_and(|g| g.current(&current)) && native_media_route(&current, address)
            });
        }
    }
    poll_conversation(ctx);
}

pub(crate) fn poll_conversation(ctx: &Ctx) {
    let changed = {
        let mut duck = ctx.conv_duck.lock().unwrap();
        if duck.in_progress() && !native_media_route(ctx, ctx.mac()) {
            duck.cancel();
        } else {
            duck.poll();
        }
        let mut state = ctx.state.lock().unwrap();
        let before = state.conversation_ducking;
        state.conversation_ducking = duck.ducking();
        before != state.conversation_ducking
    };
    if changed {
        ctx.push_state();
    }
}

type WearPause = Option<(u64, u64, u64, SelectedPause)>;

fn wear_permission(ctx: &Ctx, address: u64) -> Option<u64> {
    if !native_media_route(ctx, address)
        || ctx.state.lock().unwrap().device_controls.get(&0x0A) == Some(&1)
    {
        return None;
    }
    let policy = ctx.auto_pause.lock().unwrap();
    policy.permission(policy.allows_media())
}

pub(crate) fn poll_ear_media(ctx: &Ctx, address: u64, paused: &mut WearPause) {
    if paused
        .as_ref()
        .is_some_and(|(revision, request, intent, ticket)| {
            wear_permission(ctx, address) != Some(*revision)
                || !ctx.connect_requested.is_current(*request)
                || bt::playback_intent() != *intent
                || matches!(
                    ticket.poll(),
                    Some(PauseReceipt::Quiet | PauseReceipt::Failed | PauseReceipt::Resumed(_))
                )
        })
    {
        *paused = None;
    }
}

pub(crate) fn native_ear_media(
    ctx: &Ctx,
    address: u64,
    paused: &mut WearPause,
    previous: [aap::EarStatus; 2],
    current: [aap::EarStatus; 2],
) {
    poll_ear_media(ctx, address, paused);
    let Some(revision) = wear_permission(ctx, address) else {
        return;
    };
    let permitted = |request, intent| {
        let ctx = ctx.clone();
        move || {
            ctx.connect_requested.is_current(request)
                && bt::playback_intent() == intent
                && wear_permission(&ctx, address) == Some(revision)
        }
    };
    match aap::ear_media_action(previous, current) {
        Some(aap::EarAction::Resume) => {
            if let Some((recorded, request, intent, ticket)) = paused {
                if *recorded == revision {
                    ticket.resume(permitted(*request, *intent));
                }
            }
        }
        Some(aap::EarAction::Pause)
            if paused
                .as_ref()
                .is_none_or(|(_, _, _, ticket)| ticket.resume_requested) =>
        {
            let request = ctx.connect_requested.snapshot();
            let intent = bt::playback_intent();
            let ticket = SelectedPause::start_output(
                Some(address),
                Some(Box::new(permitted(request, intent))),
            );
            *paused = Some((revision, request, intent, ticket));
        }
        _ => {}
    }
}

/// Initialize COM (MTA) for the calling thread — required before any SMTC call.
/// Call once, from the thread that will drive the media calls.
pub fn init() {
    crate::volume::init();
}

/// An active application sound is not itself permission to take another host's AirPods.
pub(crate) fn companion_player(address: Option<u64>) -> Result<Option<String>, ()> {
    let evidence = companion_evidence(address);
    if evidence.qualified {
        evidence.intent
    } else {
        Err(())
    }
}

/// During an owned USB personality transition, recheck the already qualified player's Play state.
pub(crate) fn companion_player_state() -> Result<Option<String>, ()> {
    observed_companion_player(&companion_players()?, || {
        crate::plexamp::companion_player(false)
    })
    .map(|player| player.map(|(intent, _)| intent))
}

pub(crate) struct CompanionEvidence {
    pub intent: Result<Option<String>, ()>,
    pub qualified: bool,
}

/// None targets the selected PC dongle; Some targets that exact native AirPods pair.
pub(crate) fn companion_evidence(address: Option<u64>) -> CompanionEvidence {
    let Ok(playing) = companion_players() else {
        return CompanionEvidence {
            intent: Err(()),
            qualified: false,
        };
    };
    qualify_companion_player(
        &playing,
        || {
            address
                .map_or_else(crate::volume::dongle_render_activity, |address| {
                    crate::volume::render_activity(Some(address))
                })
                .map_err(|_| ())
        },
        |player| {
            address.map_or_else(
                || crate::volume::player_owns_dongle_output(player),
                |address| crate::volume::player_owns_output(address, player),
            )
        },
        || crate::plexamp::companion_player(false),
    )
}

pub(super) fn companion_players() -> Result<Vec<String>, ()> {
    let inspect = || -> windows::core::Result<Vec<String>> {
        let manager = bounded_result(SessionManager::RequestAsync()?)
            .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
        let sessions = manager.GetSessions()?;
        let mut playing = Vec::new();
        for i in 0..sessions.Size()? {
            let session = sessions.GetAt(i)?;
            if companion_playing_status(session.GetPlaybackInfo()?.PlaybackStatus()?)
                .map_err(|_| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?
            {
                playing.push(session.SourceAppUserModelId()?.to_string());
            }
        }
        Ok(playing)
    };
    inspect().map_err(|_| ())
}

fn companion_playing_status(status: PlaybackStatus) -> Result<bool, ()> {
    match status {
        PlaybackStatus::Playing => Ok(true),
        PlaybackStatus::Paused
        | PlaybackStatus::Stopped
        | PlaybackStatus::Closed
        | PlaybackStatus::Opened => Ok(false),
        _ => Err(()),
    }
}

fn qualify_companion_player(
    playing: &[String],
    render_active: impl FnOnce() -> Result<bool, ()>,
    owns_output: impl Fn(&str) -> bool,
    plexamp: impl FnOnce() -> Result<Option<String>, ()>,
) -> CompanionEvidence {
    let observed = observed_companion_player(playing, plexamp);
    let qualified = match &observed {
        Ok(Some((_, player))) => owns_output(player),
        Ok(None) => render_active() == Ok(false),
        Err(()) => false,
    };
    CompanionEvidence {
        intent: observed.map(|player| player.map(|(intent, _)| intent)),
        qualified,
    }
}

fn observed_companion_player(
    playing: &[String],
    plexamp: impl FnOnce() -> Result<Option<String>, ()>,
) -> Result<Option<(String, String)>, ()> {
    match playing {
        [] => plexamp().map(|player| player.map(|intent| (intent, "Plexamp.exe".into()))),
        [player] => Ok(Some((player.clone(), player.clone()))),
        _ => Err(()),
    }
}

/// The exact session whose pause request succeeded. Never resume a different
/// application or a session that was already paused before ear removal.
pub struct PausedSession {
    // Session wrappers have manager-local identity, even for the same player.
    manager: SessionManager,
    session: Session,
    changed: EventRegistrationToken,
    media_changed: Option<EventRegistrationToken>,
    claim: Arc<PauseClaim>,
}

pub enum PausedPlayback {
    Session(PausedSession),
    Plexamp(crate::plexamp::Paused),
}

impl PausedPlayback {
    fn resume(self, permitted: impl FnOnce() -> bool) -> bool {
        match self {
            Self::Session(session) => session.resume(permitted),
            Self::Plexamp(session) => session.resume(permitted),
        }
    }
}

#[derive(Default)]
struct PauseClaim(AtomicU8);

impl PauseClaim {
    fn observe(&self, paused: bool) {
        // Allow our one pause notification. Further changes revoke ownership,
        // even if a fast Play/Pause made both callbacks observe Paused.
        let _ = self
            .0
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                Some(if paused && state == 0 { 1 } else { 2 })
            });
    }

    fn may_resume(&self) -> bool {
        self.0.load(Ordering::Acquire) != 2
    }

    fn revoke(&self) {
        self.0.store(2, Ordering::Release);
    }
}

fn selected_session(owns_player: impl FnOnce(&str) -> bool) -> Option<(SessionManager, Session)> {
    let manager = bounded_result(SessionManager::RequestAsync().ok()?)?;
    let session = manager.GetCurrentSession().ok()?;
    let player = session.SourceAppUserModelId().ok()?;
    let sessions = manager.GetSessions().ok()?;
    let mut same_player = 0;
    for index in 0..sessions.Size().ok()? {
        if sessions.GetAt(index).ok()?.SourceAppUserModelId().ok()? == player {
            same_player += 1;
        }
    }
    (same_player == 1 && owns_player(&player.to_string())).then_some((manager, session))
}

fn previous_player(address: u64) -> Option<Session> {
    let (manager, session) =
        selected_session(|player| crate::volume::player_owns_output(address, player))?;
    let info = session.GetPlaybackInfo().ok()?;
    (info.PlaybackStatus().ok()? == PlaybackStatus::Playing
        && info.Controls().ok()?.IsPreviousEnabled().ok()?
        && manager.GetCurrentSession().ok()? == session)
        .then_some(session)
}

/// Check on a COM worker before intercepting the native shortcut.
pub(crate) fn previous_track_available(address: u64) -> bool {
    previous_player(address).is_some()
}

fn issue_previous<P, O>(
    policy: &Mutex<AutoPausePolicy>,
    player: Option<P>,
    permitted: impl FnOnce() -> bool,
    skip: impl FnOnce(P) -> Option<O>,
) -> Option<O> {
    let player = player?;
    if !permitted() {
        return None;
    }
    // The player may have auto-paused since the last shortcut availability check.
    // Only an issued transport command supersedes its resume ticket.
    let operation = skip(player)?;
    policy.lock().unwrap().cancel_pending();
    Some(operation)
}

/// Queue one stem action for the unique player rendering to this pair.
pub(crate) fn previous_track(
    ctx: &Ctx,
    address: u64,
    permitted: impl FnOnce() -> bool + Send + 'static,
) -> bool {
    let policy = ctx.auto_pause.clone();
    std::thread::Builder::new()
        .spawn(move || {
            init();
            let _ = issue_previous(&policy, previous_player(address), permitted, |session| {
                session.TrySkipPreviousAsync().ok()
            })
            .and_then(bounded_result);
        })
        .is_ok()
}

fn pause_session(
    manager: SessionManager,
    session: Session,
    permitted: impl FnOnce() -> bool,
) -> Option<PausedSession> {
    if session.GetPlaybackInfo().ok()?.PlaybackStatus().ok()? != PlaybackStatus::Playing {
        return None;
    }
    let claim = Arc::new(PauseClaim::default());
    let observed = claim.clone();
    let handler =
        TypedEventHandler::<Session, PlaybackInfoChangedEventArgs>::new(move |sender, _| {
            let paused = sender
                .as_ref()
                .and_then(|session| session.GetPlaybackInfo().ok())
                .and_then(|info| info.PlaybackStatus().ok())
                == Some(PlaybackStatus::Paused);
            observed.observe(paused);
            Ok(())
        });
    let changed = session.PlaybackInfoChanged(&handler).ok()?;
    let mut paused = PausedSession {
        manager,
        session,
        changed,
        media_changed: None,
        claim,
    };
    let observed = paused.claim.clone();
    let media_handler =
        TypedEventHandler::<Session, MediaPropertiesChangedEventArgs>::new(move |_, _| {
            observed.revoke();
            Ok(())
        });
    paused.media_changed = Some(paused.session.MediaPropertiesChanged(&media_handler).ok()?);
    if paused.manager.GetCurrentSession().ok()? != paused.session || !permitted() {
        return None;
    }
    let operation = paused.session.TryPauseAsync().ok()?;
    if !bounded_result(operation)? {
        return None;
    }
    {
        let deadline = Instant::now() + Duration::from_millis(750);
        loop {
            if paused
                .session
                .GetPlaybackInfo()
                .ok()?
                .PlaybackStatus()
                .ok()?
                == PlaybackStatus::Paused
            {
                break;
            }
            if Instant::now() >= deadline || !paused.claim.may_resume() {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    Some(paused)
}

fn bounded_result<T: windows::core::RuntimeType + 'static>(
    operation: IAsyncOperation<T>,
) -> Option<T> {
    let deadline = Instant::now() + Duration::from_millis(750);
    loop {
        match operation.Status().ok()? {
            AsyncStatus::Completed => return operation.GetResults().ok(),
            AsyncStatus::Started if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            _ => {
                let _ = operation.Cancel();
                return None;
            }
        }
    }
}

impl PausedSession {
    fn resume(self, permitted: impl FnOnce() -> bool) -> bool {
        let Ok(current) = self.manager.GetCurrentSession() else {
            return false;
        };
        if current != self.session {
            return false;
        }
        let Ok(info) = self.session.GetPlaybackInfo() else {
            return false;
        };
        if info.PlaybackStatus().ok() != Some(PlaybackStatus::Paused)
            || !self.claim.may_resume()
            || !permitted()
        {
            return false;
        }
        self.session
            .TryPlayAsync()
            .ok()
            .and_then(bounded_result)
            .unwrap_or(false)
    }
}

impl Drop for PausedSession {
    fn drop(&mut self) {
        let _ = self.session.RemovePlaybackInfoChanged(self.changed);
        if let Some(token) = self.media_changed {
            let _ = self.session.RemoveMediaPropertiesChanged(token);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseReceipt {
    Paused,
    Quiet,
    Failed,
    Resumed(bool),
}

enum SelectedPauseCommand {
    Resume(Box<dyn FnOnce() -> bool + Send>),
    Stop,
}

// An ear reinserted during this window cancels Pause before the player sees either command.
fn stable_removal(commands: &Receiver<SelectedPauseCommand>, delay: Duration) -> bool {
    matches!(
        commands.recv_timeout(delay),
        Err(mpsc::RecvTimeoutError::Timeout)
    )
}

/// The COM player stays on its worker; dropping this ticket never presses Play.
pub struct SelectedPause {
    receipts: Receiver<PauseReceipt>,
    commands: Sender<SelectedPauseCommand>,
    cancelled: Arc<AtomicBool>,
    resume_requested: bool,
}

#[cfg(test)]
thread_local! {
    static TEST_PAUSE_START: std::cell::RefCell<Option<Box<dyn FnOnce(Option<u64>) -> SelectedPause>>> =
        std::cell::RefCell::new(None);
}

impl SelectedPause {
    pub fn start(address: u64) -> Self {
        Self::start_output(Some(address), None)
    }

    pub fn start_dongle() -> Self {
        Self::start_output(None, None)
    }

    fn start_output(address: Option<u64>, wear: Option<Box<dyn Fn() -> bool + Send>>) -> Self {
        #[cfg(test)]
        if let Some(start) = TEST_PAUSE_START.with(|factory| factory.borrow_mut().take()) {
            return start(address);
        }
        let (send_receipt, receipts) = mpsc::channel();
        let (commands, receive_command) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = cancelled.clone();
        std::thread::spawn(move || {
            let lifetime = if let Some(check) = &wear {
                if !stable_removal(&receive_command, Duration::from_millis(200)) || !check() {
                    let _ = send_receipt.send(PauseReceipt::Quiet);
                    return;
                }
                Duration::from_secs(120)
            } else {
                Duration::from_secs(24 * 60 * 60)
            };
            init();
            let route_ready = || {
                address.map_or_else(
                    || crate::volume::default_dongle_output().is_ok(),
                    |address| crate::volume::output_device_for(Some(address)).is_ok(),
                )
            };
            let owns_player = |player: &str| {
                address.map_or_else(
                    || crate::volume::player_owns_dongle_output(player),
                    |address| crate::volume::player_owns_output(address, player),
                )
            };
            let active = if route_ready() {
                crate::volume::render_activity(address)
            } else {
                Err(windows::core::Error::from(
                    windows::Win32::Foundation::E_FAIL,
                ))
            };
            let playback = match active {
                Ok(false) => None,
                Ok(true) if !worker_cancelled.load(Ordering::Acquire) => {
                    let attempted = std::cell::Cell::new(false);
                    let permitted = || {
                        attempted.set(true);
                        !worker_cancelled.load(Ordering::Acquire)
                            && wear.as_ref().is_none_or(|check| {
                                check()
                                    && matches!(
                                        receive_command.try_recv(),
                                        Err(TryRecvError::Empty)
                                    )
                            })
                    };
                    let selected = selected_session(owns_player)
                        .and_then(|(manager, session)| pause_session(manager, session, permitted))
                        .map(PausedPlayback::Session)
                        .or_else(|| {
                            if attempted.get()
                                || worker_cancelled.load(Ordering::Acquire)
                                || !owns_player("Plexamp.exe")
                            {
                                return None;
                            }
                            crate::plexamp::pause(address, permitted).map(PausedPlayback::Plexamp)
                        });
                    if selected.is_none() {
                        let _ = send_receipt.send(PauseReceipt::Failed);
                        return;
                    }
                    selected
                }
                _ => {
                    let _ = send_receipt.send(PauseReceipt::Failed);
                    return;
                }
            };
            if worker_cancelled.load(Ordering::Acquire) {
                return;
            }
            if send_receipt
                .send(if playback.is_some() {
                    PauseReceipt::Paused
                } else {
                    PauseReceipt::Quiet
                })
                .is_err()
            {
                return;
            }
            // No controller can retain a forgotten resume claim indefinitely.
            drop(wear);
            match receive_command.recv_timeout(lifetime) {
                Ok(SelectedPauseCommand::Resume(permitted)) => {
                    let resumed = playback.is_some_and(|player| {
                        player.resume(|| {
                            resume_owned(
                                &worker_cancelled,
                                || route_ready() && permitted(),
                                || true,
                            )
                        })
                    });
                    let _ = send_receipt.send(PauseReceipt::Resumed(resumed));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let _ = send_receipt.send(PauseReceipt::Failed);
                }
                _ => (),
            }
        });
        Self {
            receipts,
            commands,
            cancelled,
            resume_requested: false,
        }
    }

    pub fn poll(&self) -> Option<PauseReceipt> {
        match self.receipts.try_recv() {
            Ok(receipt) => Some(receipt),
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => None,
        }
    }

    pub fn resume(&mut self, permitted: impl FnOnce() -> bool + Send + 'static) -> bool {
        if self.resume_requested || self.cancelled.load(Ordering::Acquire) {
            return false;
        }
        self.resume_requested = true;
        self.commands
            .send(SelectedPauseCommand::Resume(Box::new(permitted)))
            .is_ok()
    }
}

fn resume_owned(
    cancelled: &AtomicBool,
    permitted: impl FnOnce() -> bool,
    play: impl FnOnce() -> bool,
) -> bool {
    !cancelled.load(Ordering::Acquire)
        && permitted()
        && !cancelled.load(Ordering::Acquire)
        && play()
}

impl Drop for SelectedPause {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        let _ = self.commands.send(SelectedPauseCommand::Stop);
    }
}

#[cfg(test)]
mod tests {
    use super::{AutoPausePolicy, PauseClaim};

    #[cfg(feature = "experimental-playback")]
    #[test]
    fn volume_return_needs_a_grant_and_never_takes_over_a_call() {
        let mut policy = AutoPausePolicy::new(true);
        let t = std::time::Instant::now();
        assert!(!policy.allows_return_volume(false));
        assert!(policy.allows_return_volume(true));
        policy.route.owner = Some(false);
        policy.phone_return.ownership(false, t);
        assert!(!policy.allows_return_volume(true));
        policy.phone_return.peer_start(t);
        assert!(policy.allows_return_volume(false));
        policy.route.source(1, 1, &[1]);
        assert!(!policy.allows_return_volume(false));
        policy.route.source(1, 0, &[1]);
        for activity in [2, 1] {
            policy.phone_return.source(2, activity, &[1], t);
            assert!(!policy.allows_return_volume(true));
            policy.phone_return.source(2, 0, &[1], t);
            assert!(!policy.allows_return_volume(false));
        }
    }

    #[test]
    fn quick_reinsertion_and_cancel_do_not_reach_the_player() {
        use super::*;
        for command in [
            SelectedPauseCommand::Stop,
            SelectedPauseCommand::Resume(Box::new(|| panic!("must not press Play"))),
        ] {
            let (send, receive) = mpsc::channel();
            send.send(command).unwrap();
            assert!(!stable_removal(&receive, Duration::ZERO));
        }
        let (send, receive) = mpsc::channel();
        assert!(stable_removal(&receive, Duration::ZERO));
        drop(send);
        assert!(!stable_removal(&receive, Duration::ZERO));
    }

    #[test]
    fn only_an_issued_previous_track_command_revokes_auto_resume() {
        use super::*;
        let policy = Mutex::new(AutoPausePolicy::new(true));
        let ticket = || policy.lock().unwrap().permission(true).unwrap();
        let before = ticket();
        for (player, current) in [(None, true), (Some(()), false)] {
            let skip = |_| -> Option<()> { panic!("ineligible shortcut") };
            assert!(issue_previous(&policy, player, || current, skip).is_none());
        }
        assert!(issue_previous(&policy, Some(()), || true, |_| None::<()>).is_none());
        assert_eq!(ticket(), before);
        assert_eq!(issue_previous(&policy, Some(()), || true, Some), Some(()));
        assert_ne!(ticket(), before);
    }

    #[test]
    fn a_pc_grant_and_local_media_cannot_end_a_phone_call() {
        use super::*;
        let ctx = Ctx::for_test();
        ctx.mac.store(99, Ordering::Release);
        {
            let mut state = ctx.state.lock().unwrap();
            state.connected = true;
            state.audio_output_ready = true;
        }
        let source = |radio, activity| {
            observe_route(&ctx, &[4, 0, 4, 0, 14, 0, radio, 0, 0, 0, 0, 0, activity], &[17])
        };
        let grant = || observe_route(&ctx, &[4, 0, 4, 0, 9, 0, 6, 1, 0, 0, 0], &[17]);
        source(18, 1);
        grant();
        source(17, 2);
        source(17, 0);
        assert!(!audio_owned(&ctx));
        assert_eq!(wear_permission(&ctx, 99), None);
        #[cfg(feature = "experimental-playback")]
        assert!(!allows_windows_audio(&ctx));
        source(18, 0);
        #[cfg(feature = "experimental-playback")]
        assert!(!audio_owned(&ctx));
        grant();
        assert!(audio_owned(&ctx));
        assert!(wear_permission(&ctx, 99).is_some());
    }

    #[test]
    fn a_departed_caller_needs_a_fresh_grant_but_no_phone_idle_report() {
        use super::*;
        let ctx = Ctx::for_test();
        let grant = || observe_route(&ctx, &[4, 0, 4, 0, 9, 0, 6, 1, 0, 0, 0], &[17]);
        observe_route(&ctx, &[4, 0, 4, 0, 14, 0, 18, 0, 0, 0, 0, 0, 1], &[17]);
        grant();
        // The first host inventory can arrive after the call has already started.
        observe_route(&ctx, &[4, 0, 4, 0, 46, 0, 0, 0, 1, 0, 0, 0, 0, 0, 17, 0, 0], &[17]);
        observe_route(&ctx, &[4, 0, 4, 0, 14, 0, 17, 0, 0, 0, 0, 0, 0], &[17]);
        assert!(!audio_owned(&ctx));
        #[cfg(feature = "experimental-playback")]
        assert!(!crate::automatic_route_available(&ctx, 99));
        grant();
        assert!(audio_owned(&ctx));
        #[cfg(feature = "experimental-playback")]
        {
            assert!(allows_windows_audio(&ctx));
            assert!(crate::automatic_route_available(&ctx, 99));
            ctx.save_disconnect(99, true);
            assert!(!crate::automatic_route_available(&ctx, 99));
        }
    }

    #[test]
    fn only_a_fresh_local_route_can_allow_a_new_pause_after_peer_playback() {
        use super::*;
        let ctx = Ctx::for_test();
        ctx.mac.store(99, Ordering::Release);
        {
            let mut state = ctx.state.lock().unwrap();
            state.connected = true;
            state.audio_output_ready = true;
        }
        let local = [17];
        let source = |radio, activity| {
            observe_route(
                &ctx,
                &[4, 0, 4, 0, 14, 0, radio, 0, 0, 0, 0, 0, activity],
                &local,
            )
        };
        let owner = |value| observe_route(&ctx, &[4, 0, 4, 0, 9, 0, 6, value, 0, 0, 0], &local);
        assert!(!audio_owned(&ctx));
        owner(1);
        assert!(audio_owned(&ctx));
        let first = wear_permission(&ctx, 99).unwrap();
        source(42, 2);
        source(42, 0);
        assert_eq!(wear_permission(&ctx, 99), None);
        assert!(!audio_owned(&ctx));
        source(17, 2);
        assert_ne!(wear_permission(&ctx, 99).unwrap(), first);
        source(42, 3);
        source(17, 3);
        assert_eq!(wear_permission(&ctx, 99), None);
        owner(2);
        source(17, 2);
        assert_eq!(ctx.state.lock().unwrap().audio_owned, Some(false));
        assert_eq!(wear_permission(&ctx, 99), None);
        owner(1);
        source(17, 1);
        source(42, 0);
        assert_eq!(wear_permission(&ctx, 99), None);
        source(17, 0);
        assert!(wear_permission(&ctx, 99).is_some());
        ctx.state.lock().unwrap().device_controls.insert(0x0A, 1);
        assert_eq!(wear_permission(&ctx, 99), None);
        assert!(
            audio_owned(&ctx),
            "ear detection is independent of audio ownership"
        );
        reset_route(&ctx);
        assert_eq!(ctx.state.lock().unwrap().audio_owned, None);
        assert!(!audio_owned(&ctx));
    }

    #[test]
    fn companion_uses_plexamp_timeline_when_the_only_smtc_session_is_paused() {
        // Paused SMTC sessions are excluded before qualification, including a stale browser.
        let player = "plexamp:local-player";
        let found = super::qualify_companion_player(
            &[],
            || panic!("qualified Plexamp has its own playback authority"),
            |name| name == "Plexamp.exe",
            || Ok(Some(player.into())),
        );
        assert_eq!(found.intent, Ok(Some(player.into())));
        assert!(found.qualified);
        assert_eq!(
            super::observed_companion_player(&[], || Ok(Some(player.into()))),
            Ok(Some((player.into(), "Plexamp.exe".into())))
        );
    }

    #[test]
    fn companion_rejects_notifications_conflicting_players_and_failed_plexamp_reads() {
        let notification =
            super::qualify_companion_player(&[], || Ok(true), |_| false, || Ok(None));
        assert_eq!(notification.intent, Ok(None));
        assert!(
            !notification.qualified,
            "unclassified rendering cannot prove a quiet source"
        );
        let paused = super::qualify_companion_player(&[], || Ok(false), |_| true, || Ok(None));
        assert_eq!(paused.intent, Ok(None));
        assert!(paused.qualified);
        let failed = super::qualify_companion_player(&[], || Ok(false), |_| true, || Err(()));
        assert_eq!(failed.intent, Err(()));
        assert!(!failed.qualified);
        let ambiguous = super::qualify_companion_player(
            &["Chrome".into(), "Other".into()],
            || Ok(false),
            |_| true,
            || panic!("conflicting SMTC players"),
        );
        assert_eq!(ambiguous.intent, Err(()));
        assert!(!ambiguous.qualified);
    }

    #[test]
    fn companion_keeps_authoritative_intent_without_qualifying_speakers_or_an_unknown_route() {
        let calls = std::cell::Cell::new(0);
        for owned in [false, true] {
            let evidence = super::qualify_companion_player(
                &["Chrome".into()],
                || panic!("Playing requires its exact output binding"),
                |name| {
                    calls.set(calls.get() + 1);
                    assert_eq!(name, "Chrome");
                    owned
                },
                || panic!("SMTC authority was already read"),
            );
            assert_eq!(evidence.intent, Ok(Some("Chrome".into())));
            assert_eq!(evidence.qualified, owned);
        }
        assert_eq!(calls.get(), 2);
        let missing = super::qualify_companion_player(&[], || Err(()), |_| false, || Ok(None));
        assert_eq!(missing.intent, Ok(None));
        assert!(
            !missing.qualified,
            "missing selected output is not quiet/default speakers"
        );
    }

    #[test]
    fn companion_changing_or_unknown_status_is_not_an_authoritative_pause() {
        use super::PlaybackStatus;
        assert_eq!(
            super::companion_playing_status(PlaybackStatus::Paused),
            Ok(false)
        );
        assert_eq!(
            super::companion_playing_status(PlaybackStatus::Playing),
            Ok(true)
        );
        assert_eq!(
            super::companion_playing_status(PlaybackStatus::Changing),
            Err(())
        );
        assert_eq!(super::companion_playing_status(PlaybackStatus(99)), Err(()));
    }
    use crate::aap::EarStatus::{InCase, InEar, OutOfEar};

    #[test]
    fn native_ear_path_refuses_an_unrelated_output_and_resumes_only_its_owned_player() {
        use super::*;
        const SELECTED: u64 = 0x001122334455;
        for player_output in [SELECTED + 1, SELECTED] {
            let ctx = crate::Ctx::for_test();
            ctx.mac.store(SELECTED, Ordering::Release);
            {
                let mut state = ctx.state.lock().unwrap();
                state.connected = true;
                state.audio_output_ready = true;
                state.device_id = format!("{SELECTED:012x}");
            }
            let (receipt, receipts) = mpsc::channel();
            let (commands, receive) = mpsc::channel();
            let cancelled = Arc::new(AtomicBool::new(false));
            let worker_cancelled = cancelled.clone();
            TEST_PAUSE_START.with(|factory| {
                *factory.borrow_mut() = Some(Box::new(move |address| {
                    assert_eq!(address, Some(SELECTED));
                    receipt
                        .send(if address == Some(player_output) {
                            PauseReceipt::Paused
                        } else {
                            PauseReceipt::Failed
                        })
                        .unwrap();
                    SelectedPause {
                        receipts,
                        commands,
                        cancelled: worker_cancelled,
                        resume_requested: false,
                    }
                }))
            });
            let mut paused = None;
            crate::native_ear_media(&ctx, SELECTED, &mut paused, [InEar; 2], [OutOfEar, InEar]);
            assert!(TEST_PAUSE_START.with(|factory| factory.borrow().is_none()));
            crate::native_ear_media(&ctx, SELECTED, &mut paused, [OutOfEar, InEar], [InCase, InEar]);
            if player_output == SELECTED {
                let SelectedPauseCommand::Resume(permission) = receive.try_recv().unwrap() else {
                    panic!("Expected owned resume");
                };
                assert!(paused.is_some());
                assert!(resume_owned(&cancelled, permission, || true));
            } else {
                assert!(paused.is_none());
                assert!(!matches!(
                    receive.try_recv(),
                    Ok(SelectedPauseCommand::Resume(_))
                ));
            }
        }
    }

    #[test]
    fn native_ear_resume_is_revoked_by_a_new_route_or_policy() {
        use super::*;
        for change in ["route", "policy", "request", "handoff", "capture"] {
            let ctx = crate::Ctx::for_test();
            ctx.mac.store(0x001122334455, Ordering::Release);
            {
                let mut state = ctx.state.lock().unwrap();
                state.connected = true;
                state.audio_output_ready = true;
            }
            let (_receipt, receipts) = mpsc::channel();
            let (commands, receive) = mpsc::channel();
            let cancelled = Arc::new(AtomicBool::new(false));
            let mut paused = Some((
                0,
                ctx.connect_requested.snapshot(),
                crate::bt::playback_intent(),
                SelectedPause {
                    receipts,
                    commands,
                    cancelled: cancelled.clone(),
                    resume_requested: false,
                },
            ));
            crate::native_ear_media(&ctx, ctx.mac(), &mut paused, [InEar, OutOfEar], [InEar, InCase]);
            let SelectedPauseCommand::Resume(permission) = receive.try_recv().unwrap() else {
                panic!("Expected queued resume");
            };
            if change == "policy" {
                ctx.auto_pause.lock().unwrap().set_enabled(false);
                ctx.auto_pause.lock().unwrap().set_enabled(true);
            } else if change == "route" {
                ctx.state.lock().unwrap().audio_output_ready = false;
            } else if change == "handoff" {
                for radio in [42, 17] {
                    observe_route(&ctx, &[4, 0, 4, 0, 14, 0, radio, 0, 0, 0, 0, 0, 2], &[17]);
                }
            } else if change == "capture" {
                ctx.capture_active.store(true, Ordering::Release);
            } else {
                ctx.connect_requested.store(true, Ordering::Release);
            }
            assert!(!resume_owned(&cancelled, permission, || panic!(
                "Stale route must not play"
            )));
        }
    }

    #[test]
    fn native_ear_pause_cannot_be_rebound_to_a_new_connection_request() {
        use super::*;
        let ctx = crate::Ctx::for_test();
        ctx.mac.store(0x001122334455, Ordering::Release);
        {
            let mut state = ctx.state.lock().unwrap();
            state.connected = true;
            state.audio_output_ready = true;
        }
        let (_receipt, receipts) = mpsc::channel();
        let (commands, receive) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut paused = Some((
            0,
            ctx.connect_requested.snapshot(),
            crate::bt::playback_intent(),
            SelectedPause {
                receipts,
                commands,
                cancelled: cancelled.clone(),
                resume_requested: false,
            },
        ));
        ctx.connect_requested.store(true, Ordering::Release);
        crate::native_ear_media(&ctx, ctx.mac(), &mut paused, [OutOfEar, InEar], [InCase, InEar]);
        assert!(paused.is_none());
        assert!(cancelled.load(Ordering::Acquire));
        assert!(!matches!(
            receive.try_recv(),
            Ok(SelectedPauseCommand::Resume(_))
        ));
    }

    #[test]
    fn native_ear_solo_use_neither_pauses_nor_resumes_without_an_owned_pause() {
        use super::*;
        for solo in [[InEar, InCase], [InCase, InEar]] {
            let ctx = crate::Ctx::for_test();
            ctx.mac.store(0x001122334455, Ordering::Release);
            {
                let mut state = ctx.state.lock().unwrap();
                state.connected = true;
                state.audio_output_ready = true;
            }
            TEST_PAUSE_START.with(|factory| {
                *factory.borrow_mut() = Some(Box::new(|_| panic!("Solo use must not pause")))
            });
            let mut paused = None;
            crate::native_ear_media(&ctx, ctx.mac(), &mut paused, [InEar; 2], solo);
            crate::native_ear_media(&ctx, ctx.mac(), &mut paused, [OutOfEar; 2], solo);
            assert!(paused.is_none());
            TEST_PAUSE_START.with(|factory| assert!(factory.borrow_mut().take().is_some()));
        }
    }

    #[test]
    #[ignore = "Requires one local media player rendering the default PC dongle output; read-only"]
    fn companion_player_read_only_smoke() {
        super::init();
        let session = super::bounded_result(super::SessionManager::RequestAsync().unwrap())
            .and_then(|manager| manager.GetCurrentSession().ok());
        let smtc_playing = session.as_ref().is_some_and(|session| {
            session
                .GetPlaybackInfo()
                .and_then(|info| info.PlaybackStatus())
                .is_ok_and(|state| state == super::PlaybackStatus::Playing)
        });
        let binding = session
            .and_then(|session| session.SourceAppUserModelId().ok())
            .is_some_and(|player| crate::volume::player_owns_dongle_output(&player.to_string()));
        let render = crate::volume::dongle_render_activity();
        let qualified = super::companion_player(None);
        let state = super::companion_player_state();
        println!("smtc_playing={smtc_playing} default_output_binding={binding} render_known_active={} qualify_known={} playing={} state_known={} state_playing={}",
            render.is_ok_and(|active| active), qualified.is_ok(), qualified.as_ref().is_ok_and(|player| player.is_some()),
            state.is_ok(), state.as_ref().is_ok_and(|player| player.is_some()));
        assert!(qualified.is_ok_and(|player| player.is_some()));
        assert!(state.is_ok_and(|player| player.is_some()));
    }

    #[test]
    #[ignore = "Requires a running Windows media player; does not change playback"]
    fn retained_manager_preserves_current_session_identity() {
        super::init();
        let manager = super::SessionManager::RequestAsync()
            .unwrap()
            .get()
            .unwrap();
        let session = manager.GetCurrentSession().unwrap();
        assert!(manager.GetCurrentSession().unwrap() == session);
    }

    #[test]
    fn own_pause_allows_resume_until_an_intervening_playback_change() {
        let claim = PauseClaim::default();
        assert!(claim.may_resume());
        claim.observe(true); // Our accepted pause notification.
        assert!(claim.may_resume());
        claim.observe(false); // User presses Play while an earbud stays out.
        claim.observe(true); // User then presses Pause.
        assert!(!claim.may_resume());
    }

    #[test]
    fn fast_play_pause_cannot_reclaim_ownership_when_both_callbacks_see_paused() {
        let claim = PauseClaim::default();
        claim.observe(true);
        claim.observe(true);
        claim.observe(true);
        assert!(!claim.may_resume());
    }

    #[test]
    fn unknown_or_changed_playback_before_the_pause_ack_revokes_ownership() {
        let claim = PauseClaim::default();
        claim.observe(false);
        claim.observe(true);
        assert!(!claim.may_resume());
    }

    #[test]
    fn changing_track_revokes_the_owned_pause_without_a_playback_notification() {
        let claim = PauseClaim::default();
        claim.observe(true);
        claim.revoke();
        claim.observe(true);
        assert!(!claim.may_resume());
    }

    #[test]
    fn cancelled_or_superseded_call_never_plays_the_owned_player() {
        use std::cell::Cell;
        use std::sync::atomic::{AtomicBool, Ordering};
        let cancelled = AtomicBool::new(false);
        let played = Cell::new(false);
        assert!(!super::resume_owned(
            &cancelled,
            || false,
            || {
                played.set(true);
                true
            }
        ));
        assert!(!played.get());
        assert!(!super::resume_owned(
            &cancelled,
            || {
                cancelled.store(true, Ordering::Release);
                true
            },
            || {
                played.set(true);
                true
            }
        ));
        assert!(!played.get());
        assert!(!super::resume_owned(
            &cancelled,
            || panic!("cancelled guard must not run"),
            || panic!("cancelled play")
        ));
    }

    #[test]
    fn resume_is_queued_once_and_drop_cancels_even_a_queued_resume() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{mpsc, Arc};
        let (_send, receipts) = mpsc::channel();
        let (commands, receive) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut ticket = super::SelectedPause {
            receipts,
            commands,
            cancelled: cancelled.clone(),
            resume_requested: false,
        };
        assert!(ticket.resume(|| true));
        assert!(!ticket.resume(|| panic!("duplicate resume")));
        drop(ticket);
        assert!(cancelled.load(Ordering::Acquire));
        let super::SelectedPauseCommand::Resume(guard) = receive.try_recv().unwrap() else {
            panic!("resume command")
        };
        assert!(!super::resume_owned(&cancelled, guard, || panic!(
            "dropped ticket must not play"
        )));
    }

    #[test]
    fn passive_ear_reports_cannot_pause_or_resume_local_media() {
        let policy = AutoPausePolicy::new(true);
        assert!(policy.permission(false).is_none());
        assert!(policy.permission(true).is_some());
        assert!(policy.permission(false).is_none());
    }

    #[test]
    fn disabling_auto_pause_revokes_a_previous_pause_even_after_reenabling() {
        let mut policy = AutoPausePolicy::new(true);
        let paused_under = policy.permission(true).unwrap();
        policy.set_enabled(false);
        assert!(policy.permission(true).is_none());
        policy.set_enabled(true);
        assert_ne!(policy.permission(true), Some(paused_under));
        let current = policy.permission(true);
        policy.set_enabled(true);
        assert_eq!(policy.permission(true), current);
    }
}
