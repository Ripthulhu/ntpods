//! Bounded, read-only initialization on the existing settings channel.

use crate::{
    device_models, diagnostic_controls, hardware_diagnostics, hearing, hearing_metadata,
    transparency, Ctx,
};
use ntpods_ipc::{HardwareDiagnostics, HearingMetadata, Snapshot, TransparencySettings};
use std::cell::Cell;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Hearing,
    Transparency,
    Protection,
    Diagnostics,
    Metadata,
}

impl Kind {
    const ALL: [Self; 5] = [
        Self::Hearing,
        Self::Transparency,
        Self::Protection,
        Self::Diagnostics,
        Self::Metadata,
    ];
    fn bit(self) -> u8 {
        1 << self as u8
    }
    fn supported(self, state: &Snapshot) -> bool {
        match self {
            Self::Hearing | Self::Diagnostics | Self::Metadata => device_models::hearing_aid(state),
            Self::Transparency => {
                device_models::find(&state.model).is_some_and(|model| model.custom_transparency)
            }
            Self::Protection => device_models::loud_sound_reduction(state),
        }
    }
    #[cfg(test)]
    fn pending(self, state: &mut Snapshot, on: bool) {
        match self {
            Self::Hearing => state.hearing_aid_pending = on,
            Self::Transparency => state.transparency_pending = on,
            Self::Protection => state.loud_sound_reduction_pending = on,
            Self::Diagnostics => state.hardware_diagnostics_pending = on,
            Self::Metadata => state.hearing_metadata_pending = on,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Owner {
    address: u64,
    connection: u64,
    session: u64,
}

impl Owner {
    fn of(ctx: &Ctx) -> Self {
        Self {
            address: ctx.mac(),
            connection: ctx.connect_requested.snapshot(),
            session: hearing::session(),
        }
    }
    fn current(self, ctx: &Ctx) -> bool {
        self == Self::of(ctx)
            && !ctx.shutting_down.load(Ordering::Acquire)
            && !ctx.user_disconnected.load(Ordering::Acquire)
    }
}

#[derive(Default)]
pub(super) struct Initialization {
    owner: Owner,
    attempted: u8,
    running: Option<Kind>,
}

impl Initialization {
    fn claim(&mut self, owner: Owner, state: &Snapshot, eligible: bool) -> Option<Kind> {
        if self.owner != owner {
            *self = Self {
                owner,
                ..Default::default()
            };
        }
        if !eligible || self.running.is_some() {
            return None;
        }
        let kind = Kind::ALL
            .into_iter()
            .find(|kind| kind.supported(state) && self.attempted & kind.bit() == 0)?;
        self.running = Some(kind);
        Some(kind)
    }
    fn finish(&mut self, owner: Owner, kind: Kind, attempted: bool) -> bool {
        if self.owner != owner || self.running != Some(kind) {
            return false;
        }
        self.running = None;
        if attempted {
            self.attempted |= kind.bit();
        }
        true
    }
}

fn idle(
    state: &Snapshot,
    capturing: bool,
    mic_on: bool,
    streams: Option<u32>,
) -> bool {
    state.connected
        && !state.link_stale
        && device_models::find(&state.model).is_some()
        && !capturing
        && !mic_on
        && !state.mic_capture_active
        && !state.mic_uplink_active
        && !state.mic_recording
        && matches!(state.mic_state.as_str(), "idle" | "unavailable")
        && (streams == Some(0) || streams.is_none() && !state.mic_available)
        && !diagnostic_controls::active(state)
        && !state.hearing_aid_pending
        && !state.transparency_pending
        && !state.loud_sound_reduction_pending
        && !state.hardware_diagnostics_pending
        && !state.hearing_metadata_pending
        && !state
            .headphone_accommodations
            .as_ref()
            .is_some_and(|value| value.pending)
}

fn available(ctx: &Ctx, state: &Snapshot) -> bool {
    if ctx.auto_mode.load(Ordering::Acquire) {
        let demand = ctx.mic_demand.lock().unwrap();
        if demand.manual_active || demand.mode == ntpods_ipc::MicMode::KeepActive {
            return false;
        }
    }
    idle(
        state,
        ctx.capture_active.load(Ordering::Acquire),
        ctx.mic_on.load(Ordering::Acquire),
        ctx.pipe.status(),
    )
}

// Only the idle check needs serialization with foreground edits and mic START.
// Neither guard may follow a worker into HFP discovery or a blocking ATT call.
pub(super) fn claim_idle(ctx: &Ctx) -> Option<String> {
    let _write = ctx.settings_write.try_lock().ok()?;
    let _preference = ctx.mic_preference.try_lock().ok()?;
    let state = ctx.state.try_lock().ok()?;
    available(ctx, &state).then(|| state.model.clone())
}

/// Case discovery shares the settings channel and must yield to all pending reads.
pub(super) fn case_read_available(ctx: &Ctx) -> bool {
    let state = ctx.state.lock().unwrap();
    available(ctx, &state) && ctx.automatic_settings.lock().unwrap().running.is_none()
}

enum Value {
    Hearing(hearing::ProfileRead),
    Transparency(TransparencySettings),
    Protection(hearing::LoudSoundRead),
    Diagnostics(Option<HardwareDiagnostics>),
    Metadata(HearingMetadata),
}

fn publish(ctx: &Ctx, owner: Owner, kind: Kind, result: Result<Value, String>) -> bool {
    let mut state = ctx.state.lock().unwrap();
    // Cancellation can happen while this worker is waiting for the snapshot.
    if !owner.current(ctx) || !available(ctx, &state) {
        return false;
    }
    match result {
        Ok(Value::Hearing(profile)) => {
            state.hearing_aid_settings = Some(profile.settings);
            state.hearing_aid_error = None;
            // The same complete read supplies both the editor baseline and Audiogram.
            let _ = ctx.accommodations_edits.lock().unwrap().record_source(
                crate::accommodations_owner(ctx),
                owner.session,
                profile.value,
            );
        }
        Ok(Value::Transparency(value)) => {
            state.transparency = Some(value);
            state.transparency_error = None;
        }
        Ok(Value::Protection(value)) => {
            state.loud_sound_reduction = Some(value.enabled);
            state.loud_sound_reduction_writable = value.writable;
            state.loud_sound_reduction_error = None;
        }
        Ok(Value::Diagnostics(value)) => {
            state.hardware_diagnostics = value;
            state.hardware_diagnostics_error = None;
        }
        Ok(Value::Metadata(value)) => {
            state.hearing_metadata = Some(value);
            state.hearing_metadata_error = None;
        }
        Err(error) => match kind {
            Kind::Hearing => state.hearing_aid_error = Some(error),
            Kind::Transparency => state.transparency_error = Some(error),
            Kind::Protection => {
                state.loud_sound_reduction_writable = false;
                state.loud_sound_reduction_error = Some(error);
            }
            Kind::Diagnostics => state.hardware_diagnostics_error = Some(error),
            Kind::Metadata => state.hearing_metadata_error = Some(error),
        },
    }
    true
}

fn read_when_idle(
    ctx: &Ctx,
    owner: Owner,
    kind: Kind,
    read: impl FnOnce(&str, &dyn Fn() -> bool, &mut dyn FnMut(Result<Value, String>)),
) -> bool {
    // Initialization.running owns this read. Foreground pending flags would
    // prevent the microphone from starting until the ATT response arrived.
    let Some(model) = claim_idle(ctx) else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    // A brief capture can end between the cancelled exchange and publication.
    let interrupted = Cell::new(false);
    let current = || {
        if interrupted.get() || Instant::now() >= deadline {
            return false;
        }
        let ready = owner.current(ctx) && available(ctx, &ctx.state.lock().unwrap());
        interrupted.set(!ready);
        ready
    };
    let mut attempted = false;
    if current() {
        read(&model, &current, &mut |result| {
            // Count timeouts and published errors once. A clean interruption can
            // retry at idle, and poll still rejects an unanswered ATT request.
            attempted = !interrupted.get()
                && (Instant::now() >= deadline || publish(ctx, owner, kind, result));
        });
    }
    attempted
}

pub(super) fn poll(ctx: &Ctx) {
    let owner = Owner::of(ctx);
    if !owner.current(ctx) || !hearing::att_available() || ctx.driver_cell.lock().unwrap().is_none() {
        return;
    }
    let kind = {
        let state = ctx.state.lock().unwrap();
        ctx.automatic_settings
            .lock()
            .unwrap()
            .claim(owner, &state, available(ctx, &state))
    };
    let Some(kind) = kind else {
        return;
    };
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let attempted = read_when_idle(&ctx, owner, kind, |model, current, complete| {
            // HFP calls can use a different microphone path from NTPods' HQ mic.
            let Ok(endpoints) = crate::hfp_endpoints::Endpoints::new() else { return };
            if endpoints.busy(owner.address).unwrap_or(true) || !current() {
                return;
            }
            let Some(driver) = ctx.driver_cell.lock().unwrap().clone() else {
                return;
            };
            let _ = hearing::try_att_transaction(&driver, current, |exchange| {
                let mut exchange = |request: &[u8]| exchange(request);
                let result = match kind {
                    Kind::Hearing => {
                        hearing::read_profile_value(current, &mut exchange).map(Value::Hearing)
                    }
                    Kind::Transparency => transparency::read_record(&mut exchange)
                        .map(|(_, _, value)| Value::Transparency(value)),
                    Kind::Protection => {
                        hearing::read_loud_sound(&mut exchange).map(Value::Protection)
                    }
                    Kind::Diagnostics => hardware_diagnostics::transaction(model, &mut exchange)
                        .map(Value::Diagnostics),
                    Kind::Metadata => {
                        hearing_metadata::transaction(current, &mut exchange).map(Value::Metadata)
                    }
                };
                // Publish before another ATT transaction can replace this result.
                complete(result);
                Ok(())
            });
        });
        ctx.automatic_settings
            .lock()
            .unwrap()
            .finish(owner, kind, attempted);
        ctx.push_state();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pro() -> Snapshot {
        Snapshot {
            model: "A3063".into(),
            ..Default::default()
        }
    }

    #[test]
    fn initialization_serializes_all_supported_reads_once_without_retrying_failures() {
        let owner = Owner {
            address: 1,
            connection: 2,
            session: 3,
        };
        let mut work = Initialization::default();
        for kind in Kind::ALL {
            assert_eq!(work.claim(owner, &pro(), true), Some(kind));
            assert_eq!(work.claim(owner, &pro(), true), None);
            assert!(work.finish(owner, kind, true));
        }
        assert_eq!(work.claim(owner, &pro(), true), None);
    }

    #[test]
    fn busy_or_unstarted_reads_wait_and_a_new_owner_cannot_be_finished_by_old_work() {
        let owner = Owner {
            address: 1,
            connection: 2,
            session: 3,
        };
        let mut work = Initialization::default();
        for _ in 0..100 {
            assert_eq!(work.claim(owner, &pro(), false), None);
        }
        assert_eq!(work.claim(owner, &pro(), true), Some(Kind::Hearing));
        assert!(work.finish(owner, Kind::Hearing, false));
        assert_eq!(work.claim(owner, &pro(), true), Some(Kind::Hearing));
        let newer = Owner {
            session: 4,
            ..owner
        };
        assert_eq!(work.claim(newer, &pro(), true), Some(Kind::Hearing));
        assert!(!work.finish(owner, Kind::Hearing, true));
        assert_eq!(work.running, Some(Kind::Hearing));
        assert!(work.finish(newer, Kind::Hearing, false));
        assert_eq!(work.claim(newer, &pro(), true), Some(Kind::Hearing));
        assert!(work.finish(newer, Kind::Hearing, true));
        assert_eq!(work.claim(newer, &pro(), true), Some(Kind::Transparency));
    }

    #[test]
    fn unsupported_and_unknown_models_never_get_hearing_or_diagnostic_reads() {
        let owner = Owner {
            address: 1,
            connection: 2,
            session: 3,
        };
        let mut work = Initialization::default();
        assert_eq!(work.claim(owner, &Snapshot::default(), true), None);
        let old = Snapshot {
            model: "A2084".into(),
            ..Default::default()
        };
        assert_eq!(work.claim(owner, &old, true), Some(Kind::Transparency));
        work.finish(owner, Kind::Transparency, true);
        assert_eq!(work.claim(owner, &old, true), None);
    }

    #[test]
    fn microphone_and_other_writes_defer_reads_but_missing_optional_mic_does_not() {
        let mut state = pro();
        state.connected = true;
        state.mic_state = "idle".into();
        assert!(idle(&state, false, false, None));
        for streams in [Some(1), Some(2)] {
            assert!(!idle(&state, false, false, streams));
        }
        assert!(!idle(&state, true, false, Some(0)));
        assert!(!idle(&state, false, true, Some(0)));
        state.mic_available = true;
        assert!(!idle(&state, false, false, None));
        state.hearing_aid_pending = true;
        assert!(!idle(&state, false, false, Some(0)));
        state.transparency_pending = true;
        assert!(!idle(&state, false, false, Some(0)));
    }

    fn idle_context() -> Ctx {
        let ctx = Ctx::for_test();
        ctx.mac.store(1, Ordering::Release);
        ctx.connect_requested.store(true, Ordering::Release);
        *ctx.state.lock().unwrap() = Snapshot {
            connected: true,
            mic_state: "idle".into(),
            ..pro()
        };
        ctx
    }

    #[test]
    fn case_discovery_yields_to_every_settings_read() {
        let ctx = idle_context();
        for kind in Kind::ALL {
            kind.pending(&mut ctx.state.lock().unwrap(), true);
            assert!(!case_read_available(&ctx));
            kind.pending(&mut ctx.state.lock().unwrap(), false);
            ctx.automatic_settings.lock().unwrap().running = Some(kind);
            assert!(!case_read_available(&ctx));
            ctx.automatic_settings.lock().unwrap().running = None;
            assert!(case_read_available(&ctx));
        }
    }

    #[test]
    fn interrupted_profile_retries_at_idle_but_discovery_failure_is_final() {
        let _lock = hearing::HEARING_STATE.lock().unwrap();
        let ctx = idle_context();
        let owner = Owner::of(&ctx);
        let mut work = Initialization::default();
        let claim = |work: &mut Initialization| {
            let state = ctx.state.lock().unwrap();
            work.claim(owner, &state, available(&ctx, &state))
        };
        for brief_capture in [false, true] {
            assert_eq!(claim(&mut work), Some(Kind::Hearing));
            let attempted = read_when_idle(&ctx, owner, Kind::Hearing, |_, current, complete| {
                let result = hearing::read_profile_value(current, &mut |request| {
                    if !current() {
                        return Err("interrupted".into());
                    }
                    assert_eq!(request[0], 0x06, "only service discovery may run");
                    ctx.capture_active.store(true, Ordering::Release);
                    Ok(vec![7, 0x12, 0, 0x40, 0])
                });
                assert!(result.is_err());
                if brief_capture {
                    ctx.capture_active.store(false, Ordering::Release);
                }
                complete(result.map(Value::Hearing));
            });
            assert!(work.finish(owner, Kind::Hearing, attempted));
            assert!(ctx.state.lock().unwrap().hearing_aid_error.is_none());
            assert!(!hearing::has_current_read());
            if !brief_capture {
                assert_eq!(claim(&mut work), None);
                ctx.capture_active.store(false, Ordering::Release);
            }
        }

        assert_eq!(claim(&mut work), Some(Kind::Hearing));
        let attempted = read_when_idle(&ctx, owner, Kind::Hearing, |_, current, complete| {
            let result = hearing::read_profile_value(current, &mut |_| Ok(vec![1, 6, 1, 0, 10]));
            complete(result.map(Value::Hearing));
        });
        assert!(work.finish(owner, Kind::Hearing, attempted));
        assert!(ctx.state.lock().unwrap().hearing_aid_error.is_some());
        assert_eq!(claim(&mut work), Some(Kind::Transparency));
    }

    #[test]
    fn blocked_read_allows_capture_and_the_receivers_mic_start_before_next_aap_receive() {
        let _transaction = hearing::HEARING_STATE.lock().unwrap();
        let ctx = idle_context();
        ctx.automatic_settings.lock().unwrap().running = Some(Kind::Hearing);
        let owner = Owner::of(&ctx);
        let (entered, waiting) = std::sync::mpsc::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let worker_ctx = ctx.clone();
        let worker = std::thread::spawn(move || {
            read_when_idle(&worker_ctx, owner, Kind::Hearing, |_, current, _| {
                entered.send(()).unwrap();
                blocked.recv_timeout(Duration::from_secs(2)).unwrap();
                assert!(!current(), "capture must suppress the next ATT exchange");
            });
        });
        waiting.recv_timeout(Duration::from_secs(1)).unwrap();
        // poll_mic observes a new Windows capture while ATT is still waiting.
        {
            let _action = ctx.companion_actions.try_lock().unwrap();
            let _preference = ctx.mic_preference.try_lock().unwrap();
            ctx.capture_active.store(true, Ordering::Release);
            ctx.mic_demand.lock().unwrap().observe_capture(0, true);
        }
        assert!(ctx.settings_write.try_lock().is_ok());
        // The receiver checks the same gates before START and its next AAP read.
        assert!(crate::while_request_current(
            &ctx.mic_preference,
            || {
                let state = ctx.state.lock().unwrap();
                let allowed = crate::mic_lifecycle::playback_allows_microphone(&state);
                ctx.mic_demand.lock().unwrap().wanted(
                    1, allowed, ctx.capture_active.load(Ordering::Acquire), true,
                )
            },
            || ctx.state.lock().unwrap().mic_state = "starting".into(),
        ));
        release.send(()).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn case_and_settings_reads_yield_to_manual_start_and_foreground_edits() {
        let _transaction = hearing::HEARING_STATE.lock().unwrap();
        let ctx = idle_context();
        let owner = Owner::of(&ctx);
        ctx.auto_mode.store(true, Ordering::Release);
        let mut demand = ctx.mic_demand.lock().unwrap();
        demand.configure(ntpods_ipc::MicMode::Manual, 0);
        demand.set_manual(true);
        drop(demand);
        assert!(claim_idle(&ctx).is_none());
        assert!(!case_read_available(&ctx));
        ctx.mic_demand.lock().unwrap().clear();
        let attempted = read_when_idle(&ctx, owner, Kind::Hearing, |_, current, complete| {
            assert!(current());
            ctx.state.lock().unwrap().hearing_aid_pending = true;
            complete(Err("interrupted read".into()));
        });
        assert!(!attempted);
        let state = ctx.state.lock().unwrap();
        assert!(state.hearing_aid_pending);
        assert!(state.hearing_aid_error.is_none());
    }

    #[test]
    fn first_complete_profile_populates_the_editor_without_another_read_and_stale_owner_cannot_publish(
    ) {
        let _lock = hearing::HEARING_STATE.lock().unwrap();
        let ctx = idle_context();
        let owner = Owner::of(&ctx);
        {
            let mut state = ctx.state.lock().unwrap();
            state.playback_state = "streaming".into();
            state.audio_output_ready = true;
        }
        let mut value = vec![0; 104];
        value[..4].copy_from_slice(&[2, 2, 0x60, 0]);
        let settings = ntpods_ipc::HearingAidSettings {
            left_eq: [5.; 8],
            right_eq: [8.; 8],
            left_amplification: 0.,
            right_amplification: 0.,
            left_tone: 0.,
            right_tone: 0.,
            left_conversation_boost: false,
            right_conversation_boost: false,
            left_ambient_noise_reduction: 0.,
            right_ambient_noise_reduction: 0.,
            own_voice: 0.,
        };
        let attempted = read_when_idle(&ctx, owner, Kind::Hearing, |_, current, complete| {
            complete(Ok(Value::Hearing(hearing::ProfileRead { value, settings })));
            // The final ATT ownership check can run after capture starts.
            ctx.capture_active.store(true, Ordering::Release);
            assert!(!current());
        });
        assert!(attempted);
        ctx.capture_active.store(false, Ordering::Release);
        let state = ctx.state.lock().unwrap().clone();
        assert_eq!(state.hearing_aid_settings, Some(settings));
        assert!(!state.hearing_aid_pending);
        assert!(state.connected && state.audio_output_ready);
        assert_eq!(state.playback_state, "streaming");
        assert!(ctx.wants_settings_refresh.lock().unwrap().is_none());
        ctx.connect_requested.store(true, Ordering::Release);
        publish(&ctx, owner, Kind::Hearing, Err("old connection".into()));
        assert_eq!(
            ctx.state.lock().unwrap().hearing_aid_settings,
            Some(settings)
        );
        assert_eq!(ctx.state.lock().unwrap().hearing_aid_error, None);
    }

    #[test]
    fn cancellation_while_publication_waits_cannot_clear_pending_or_publish_old_values() {
        let _lock = hearing::HEARING_STATE.lock().unwrap();
        let ctx = Ctx::for_test();
        ctx.mac.store(1, Ordering::Release);
        ctx.connect_requested.store(true, Ordering::Release);
        let owner = Owner::of(&ctx);
        let mut state = ctx.state.lock().unwrap();
        state.connected = true;
        state.transparency_pending = true;
        state.transparency_error = Some("current request".into());
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (finished_tx, finished_rx) = std::sync::mpsc::channel();
        let worker_ctx = ctx.clone();
        let worker = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            publish(&worker_ctx, owner, Kind::Transparency, Err("old request".into()));
            finished_tx.send(()).unwrap();
        });
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(finished_rx.recv_timeout(Duration::from_millis(25)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout));
        // Session teardown does not wait for a settings or snapshot lock.
        hearing::invalidate_session();
        drop(state);
        finished_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        worker.join().unwrap();
        let state = ctx.state.lock().unwrap();
        assert!(state.transparency_pending);
        assert_eq!(state.transparency_error.as_deref(), Some("current request"));
    }
}
