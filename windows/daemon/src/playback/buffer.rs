//! Stream-owned receive-buffer policy and bounded diagnostic trials.
use super::{
    adaptive::Adaptive, codec::Mode, fractional, protocol::StreamState, render::Render,
    selection::DEFAULT_GAME_TARGET_MS, session::Session,
};
use crate::{aap, bt, driver::Driver, Ctx};
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, TryLockError};
use std::time::{Duration, Instant};

const SETTLE: Duration = Duration::from_millis(500);
const REPORT_WAIT: Duration = Duration::from_secs(2);
const TRIAL: Duration = Duration::from_secs(30);
const TRANSITION: Duration = Duration::from_secs(15);
const STOP_WAIT: Duration = Duration::from_secs(20);
const FEEDBACK_LEASE_MS: u64 = 300;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lifetime {
    Trial,
    Playback,
}

#[derive(Clone, Copy)]
struct Request {
    target: u16,
    restore: u16,
    lifetime: Lifetime,
    refill: bool,
    adaptive: bool,
}

impl Request {
    fn flush_ms(self) -> u16 {
        // The two shorter receiver targets share the driver's supported transport floor.
        self.target.max(60)
    }

    fn initial_target(self) -> u16 {
        // Windows can observe local packet spacing, but has no Apple radio
        // quality score. Start at 60 until the adaptive policy sees clean sends.
        if self.adaptive && self.target == 30 { 60 } else { self.target }
    }
}

#[derive(Default)]
struct Shared {
    started: Option<Instant>,
    pending: Option<Request>,
    busy: bool,
    cancel: bool,
    closing: bool,
    owner_done: bool,
    restore_failed: bool,
    automatic: bool,
    automatic_disabled: bool,
    automatic_holds: usize,
    cancel_revision: u64,
}

impl Shared {
    fn started(&mut self, now: Instant) {
        // A same-channel restart keeps the previous timestamp until START succeeds.
        self.started = Some(now);
    }

    fn can_restart(&self, now: Instant) -> bool {
        !self.busy && self.settled(now)
    }

    fn settled(&self, now: Instant) -> bool {
        !self.closing
            && !self.owner_done
            && !self.restore_failed
            && self.pending.is_none()
            && self.automatic_holds == 0
            && self
                .started
                .is_some_and(|start| now.saturating_duration_since(start) >= SETTLE)
    }

    fn can_automate(&self, now: Instant, starting: bool) -> bool {
        !self.busy
            && !self.closing
            && !self.owner_done
            && !self.restore_failed
            && !self.automatic_disabled
            && self.automatic_holds == 0
            && match self.started {
                None => starting,
                Some(started) => now.duration_since(started) >= SETTLE,
            }
    }

    fn queue(&mut self, request: Request) {
        self.pending = Some(request);
        self.busy = true;
        self.cancel = false;
        self.automatic = request.lifetime == Lifetime::Playback;
    }
}

pub struct Active {
    address: u64,
    intent: u64,
    feedback_until_ms: AtomicU64,
    shared: Mutex<Shared>,
    changed: Condvar,
}

impl Active {
    fn new(address: u64, intent: u64) -> Self {
        Self {
            address,
            intent,
            feedback_until_ms: AtomicU64::new(0),
            shared: Mutex::new(Shared::default()),
            changed: Condvar::new(),
        }
    }

    fn current(&self, ctx: &Ctx) -> bool {
        ctx.mac() == self.address
            && bt::audio_request_is_current(self.intent)
            && !ctx.shutting_down.load(Ordering::Acquire)
            && !ctx.user_disconnected.load(Ordering::Acquire)
            && !ctx.wants_reconnect.load(Ordering::Acquire)
            && !ctx.capture_active.load(Ordering::Acquire)
    }
}

/// Called by the sensor worker before it locks the tracker or device state.
pub fn feedback_requested(ctx: &Ctx) -> bool {
    let Some(active) = ctx.playback_buffer.lock().unwrap().clone() else {
        return false;
    };
    if active.feedback_until_ms.load(Ordering::Acquire) == 0 || !crate::media::allows_windows_audio(ctx) {
        return false;
    }
    let shared = active.shared.lock().unwrap();
    shared.busy
        && shared.automatic
        && !shared.automatic_disabled
        && !shared.cancel
        && shared.settled(Instant::now())
        && active.current(ctx)
        && ctx.playback_buffer.lock().unwrap().as_ref().is_some_and(|slot| Arc::ptr_eq(slot, &active))
        && active.feedback_until_ms.load(Ordering::Acquire) > ctx.mic_clock.elapsed().as_millis() as u64
}

#[derive(Clone, Copy)]
struct ReportWait {
    serial: u64,
    deadline: Instant,
}

impl ReportWait {
    fn report(
        self,
        serial: u64,
        delay: Option<u16>,
        target: u16,
        now: Instant,
    ) -> io::Result<Option<u16>> {
        if now > self.deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The AirPods did not send a fresh delay report for the buffer change.",
            ));
        }
        let delay = delay.filter(|delay| plausible_report(*delay, target));
        Ok((serial != self.serial).then_some(delay).flatten())
    }
}

#[derive(Clone, Copy)]
enum Phase {
    AwaitStart,
    AwaitReport(ReportWait),
    Adjusting { serial: u64 },
    Holding { serial: u64, settled_at: Instant },
    Retarget(ReportWait),
    ParkQuiet,
    RestoreSend,
    RestoreQuiet,
    AwaitRestoredStart,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Refill,
    Target,
    Restore,
}

#[derive(Debug, PartialEq, Eq)]
enum RefillGate {
    Ready,
    Retry,
    Restore,
}

fn refill_gate(preference: &Mutex<()>, clock_phase: u32, owned: impl FnOnce() -> bool) -> RefillGate {
    if matches!(clock_phase, 1 | 2) {
        return RefillGate::Restore;
    }
    // The idle microphone poll takes this lock too. A busy poll leaves the
    // current step and its original deadline in force.
    match preference.try_lock() {
        Err(TryLockError::WouldBlock) => RefillGate::Retry,
        Ok(_preference) if owned() => RefillGate::Ready,
        _ => RefillGate::Restore,
    }
}

struct Trial {
    request: Request,
    // The saved minimum stays unchanged during a live adjustment or refill.
    live_target: u16,
    adaptive: Option<Adaptive>,
    proposed: Option<u16>,
    generation: u32,
    phase: Phase,
    step: Step,
    // Set before sending: even a failed write can have reached the peer.
    control_changed: bool,
    clock_changed: bool,
    media_uncertain: bool,
    last_live_refill: Option<Instant>,
    clean_span: Option<(Instant, Instant)>,
    deadline: Instant,
    hold_until: Option<Instant>,
    quiet_until: Instant,
}

impl Trial {
    fn new(request: Request, generation: u32, now: Instant) -> Self {
        Self {
            request,
            live_target: request.initial_target(),
            adaptive: request.adaptive.then(Adaptive::default),
            proposed: None,
            generation,
            phase: Phase::AwaitStart,
            step: if request.refill { Step::Refill } else { Step::Target },
            control_changed: false,
            clock_changed: false,
            media_uncertain: false,
            last_live_refill: None,
            clean_span: None,
            deadline: now + TRANSITION,
            hold_until: (request.lifetime == Lifetime::Trial).then_some(now + TRIAL),
            quiet_until: now,
        }
    }

    fn check_deadline(&self, now: Instant) -> io::Result<()> {
        if !matches!(self.phase, Phase::Holding { .. } | Phase::Retarget(_)) && now >= self.deadline
        {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The playback buffer transition did not finish within 15 seconds.",
            ));
        }
        Ok(())
    }

    fn check_generation(&self, generation: u32) -> io::Result<()> {
        if self.generation != generation {
            return Err(io::Error::other(
                "The Windows playback clock changed during the buffer trial.",
            ));
        }
        Ok(())
    }

    fn expired(&self, now: Instant) -> bool {
        self.step != Step::Restore && self.hold_until.is_some_and(|deadline| now >= deadline)
    }

    fn settled_game_hold(&self, generation: u32, now: Instant) -> bool {
        self.request.lifetime == Lifetime::Playback
            && self.step == Step::Target
            && matches!(self.phase, Phase::Holding { settled_at, .. } if now >= settled_at)
            && self.generation == generation
            && self.control_changed
            && !self.clock_changed
            && !self.media_uncertain
            && now >= self.quiet_until
    }

    fn can_park(&self, generation: u32, now: Instant) -> bool {
        self.settled_game_hold(generation, now)
            || (self.generation == generation && matches!(self.phase, Phase::ParkQuiet))
    }

    fn park_restore(&mut self, sent: Instant, result: io::Result<()>) -> io::Result<()> {
        self.quiet_until = sent + SETTLE;
        result?;
        self.control_changed = false;
        self.deadline = sent + TRANSITION;
        self.phase = Phase::ParkQuiet;
        Ok(())
    }

    fn fractional_hold(&self, generation: u32, now: Instant) -> bool {
        self.request.target == 15
            && self.live_target == 15
            && self.adaptive.is_none()
            && self.settled_game_hold(generation, now)
    }

    // Key this to the saved policy. An adaptive 15 ms stream can also
    // request 30 ms, but its clock and recovery rules must stay independent.
    fn coordinated_eld(&self, session: &Session) -> bool {
        self.request.lifetime == Lifetime::Playback
            && self.request.target == 30
            && session.mode == Mode::Eld
            && session.eld_aus == 1
    }

    fn steer_game_clock(&self, session: &Session) -> bool {
        // A fixed 60 ms request can leave the initial 150 ms queue intact.
        // Preserve the extra headroom from a later live refill.
        self.coordinated_eld(session)
            || (self.request.lifetime == Lifetime::Playback
                && self.request.target == 60
                && self.last_live_refill.is_none()
                && session.mode == Mode::Eld
                && session.eld_aus == 1)
    }

    fn clock_adjustment(&self, session: &Session, report: u16, target: u16) -> (u32, u32) {
        if self.step == Step::Target && self.steer_game_clock(session) {
            return finite_adjustment(report, target);
        }
        if self.request.lifetime == Lifetime::Playback && self.step != Step::Restore
            && report >= target * 10
        {
            return (10, 0);
        }
        adjustment(report, target)
    }

    fn refill_due(
        &mut self,
        now: Instant,
        report_serial: u64,
        delay: Option<u16>,
        debt: bool,
    ) -> bool {
        let Phase::Holding { serial, settled_at } = &mut self.phase else {
            return false;
        };
        // A zero during settling matters only if it is still the latest report afterward.
        if now < *settled_at {
            return false;
        }
        let empty = *serial != report_serial && delay == Some(0);
        if debt || empty {
            self.clean_span = None;
            if self.last_live_refill.is_none() {
                // Admission leaves Holding. Until then a busy microphone poll
                // must not consume the latest zero.
                return true;
            }
        }
        // A zero seen during cooldown must not trigger a refill on re-arming.
        *serial = report_serial;
        false
    }

    fn begin_live_refill(&mut self, now: Instant) {
        self.reset_adaptive();
        self.last_live_refill = Some(now);
        self.request.refill = true;
        self.step = Step::Refill;
        self.phase = Phase::AwaitStart;
        self.deadline = now + TRANSITION;
    }

    // Only settled, single-AU ELD media counts toward a second live repair.
    // Require both a minute since the last refill and 30 s of regular sends.
    fn observe_recovery(&mut self, at: Instant) {
        let Some(last) = self.last_live_refill else { return };
        if self.live_target != 15 && !(self.request.target == 30 && self.live_target == 30) {
            return;
        }
        let start = match self.clean_span {
            Some((start, previous)) if at.saturating_duration_since(previous) < Duration::from_millis(20) => start,
            _ => at,
        };
        self.clean_span = Some((start, at));
        if at.saturating_duration_since(last) >= Duration::from_secs(60)
            && at.saturating_duration_since(start) >= Duration::from_secs(30)
        {
            self.last_live_refill = None;
            self.clean_span = None;
        }
    }

    fn reset_adaptive(&mut self) {
        self.clean_span = None;
        self.proposed = None;
        if let Some(policy) = &mut self.adaptive {
            policy.reset();
        }
    }

    fn hold_without_report(
        &mut self,
        generation: u32,
        now: Instant,
        wait: ReportWait,
        automatic_held: &mut bool,
    ) -> io::Result<()> {
        self.check_generation(generation)?;
        // The fixed target write succeeded. A later configuration can start
        // with zero even when this hold had no estimate for clock steering.
        if !self.request.adaptive {
            *automatic_held = true;
        }
        self.adaptive = None;
        crate::log("playback buffer: no fresh game delay report; keeping nominal clock");
        // Preserve a zero received after the write through the settling period.
        self.complete_step(now, wait.serial);
        Ok(())
    }

    fn complete_step(&mut self, now: Instant, serial: u64) {
        self.phase = match self.step {
            Step::Refill => {
                // Give the normal-rate sender a quiet interval after the correction.
                self.step = Step::Target;
                self.quiet_until = now + SETTLE;
                Phase::AwaitStart
            }
            Step::Target => {
                crate::log(&format!(
                    "playback buffer: {} ms request in hold; settling for 500 ms",
                    self.live_target
                ));
                Phase::Holding { serial, settled_at: now + SETTLE }
            }
            Step::Restore => Phase::RestoreQuiet,
        };
    }
}

fn cleanup_changes(
    trial: &mut Trial,
    cancel_clock: impl FnOnce() -> io::Result<()>,
    restore_control: impl FnOnce(u16) -> io::Result<()>,
) -> io::Result<()> {
    let mut error = None;
    if trial.clock_changed {
        match cancel_clock() {
            Ok(()) => trial.clock_changed = false,
            Err(failed) => error = Some(failed),
        }
    }
    if trial.control_changed {
        match restore_control(trial.request.restore) {
            Ok(()) => trial.control_changed = false,
            Err(failed) => {
                error.get_or_insert(failed);
            }
        }
    }
    error.map_or(Ok(()), Err)
}

pub struct Stream {
    rate: fractional::Clock,
    ctx: Ctx,
    active: Arc<Active>,
    driver: Driver,
    trial: Option<Trial>,
    pending_error: Option<String>,
    next_automatic: Instant,
    fallback_reprime: bool,
    automatic_held: bool,
}

impl Stream {
    pub fn new(ctx: &Ctx, address: u64, intent: u64, driver: Driver, fractional: bool) -> Self {
        let active = Arc::new(Active::new(address, intent));
        *ctx.playback_buffer.lock().unwrap() = Some(active.clone());
        Self {
            rate: fractional::Clock::new(fractional),
            ctx: ctx.clone(),
            active,
            driver,
            trial: None,
            pending_error: None,
            next_automatic: Instant::now(),
            fallback_reprime: false,
            automatic_held: false,
        }
    }

    pub(super) fn clear_feedback(&self) {
        self.active.feedback_until_ms.store(0, Ordering::Release);
    }

    pub(super) fn reset_rate(&mut self, render: &Render) -> io::Result<()> {
        self.clear_feedback();
        let now = self.ctx.mic_clock.elapsed().as_millis() as u64;
        self.rate.reset(now, |generation, ppm| render.set_rate(generation, ppm))
    }

    pub(super) fn sample_receiver(
        &mut self,
        session: &Session,
        render: &Render,
        generation: u32,
        steady: bool,
    ) -> fractional::Reading {
        // The sensor worker owns motion writes. Never wait for it on the send path.
        let mut motion_counts = None;
        let sensor = self.ctx.head_tracking.try_lock().ok().map(|t| {
            motion_counts = Some(t.buffer_counts());
            self.rate.observe_epoch(t.buffer_epoch());
            (t.buffer_primary(), t.buffer_reading())
        });
        let now = self.ctx.mic_clock.elapsed().as_millis() as u64;
        // Take the same ownership gate as a retarget through each lease renewal.
        // Passive sampling requires neither this lock nor an IOCTL.
        let due = self.rate.due(now);
        let preference = due.then(|| self.ctx.mic_preference.try_lock().ok()).flatten();
        let shared = preference.as_ref().and_then(|_| self.active.shared.try_lock().ok());
        use fractional::Gate;
        let gate = if !steady || !self.ctx.hq_mic_quiet.load(Ordering::Acquire)
            || !session.coordination_allows_playback()
        {
            Gate::Cancel
        } else if !due {
            Gate::Allow
        } else if let Some(shared) = &shared {
            let owned = self.trial.as_ref().is_some_and(|trial| {
                trial.fractional_hold(generation, Instant::now())
                    && self.owned_flush_ms(shared) == Some(trial.request.flush_ms())
            });
            let state = self.ctx.state.lock().unwrap();
            if owned && state.playback_game_adaptive != Some(true)
                && crate::device_models::pro_three_9b47(&state.model, &state.firmware)
            {
                Gate::Allow
            } else {
                Gate::Cancel
            }
        } else {
            Gate::Busy
        };
        let mut reading = self.rate.sample(now, sensor, generation, gate, |id, ppm| render.set_rate(id, ppm));
        // Renew only after an accepted send and a settled, eligible clock decision.
        // Feedback at zero ppm still needs fresh measurements.
        use fractional::Source;
        if matches!(reading.source, Source::Initial | Source::Fallback | Source::Feedback) {
            self.active.feedback_until_ms.store(now.saturating_add(FEEDBACK_LEASE_MS), Ordering::Release);
        } else {
            self.clear_feedback();
        }
        reading.motion_counts = motion_counts;
        reading
    }

    pub fn started(&mut self, render: &Render) -> io::Result<()> {
        self.reset_rate(render)?;
        let mut shared = self.active.shared.lock().unwrap();
        if shared.closing {
            return Ok(());
        }
        let now = Instant::now();
        shared.started(now);
        drop(shared);
        if let Some(trial) = &mut self.trial {
            trial.reset_adaptive();
            if let Phase::Holding { settled_at, .. } = &mut trial.phase {
                *settled_at = now + SETTLE;
            }
        }
        if self.fallback_reprime {
            self.fallback_reprime = false;
            let error = self.pending_error.take();
            self.finish(error, false, false);
            return Ok(());
        }
        if self
            .trial
            .as_ref()
            .is_some_and(|trial| matches!(trial.phase, Phase::AwaitRestoredStart))
        {
            self.trial = None;
            self.finish(None, false, false);
            crate::log("playback buffer: control, host clock and 200 ms media flush restored; acoustic result unconfirmed");
        }
        Ok(())
    }

    fn current(&self) -> bool {
        self.active.current(&self.ctx)
    }

    pub fn can_restart(&self) -> bool {
        if self.trial.is_some() || self.fallback_reprime || self.pending_error.is_some() {
            return false;
        }
        let Ok(_preference) = self.ctx.mic_preference.try_lock() else {
            return false;
        };
        let shared = self.active.shared.lock().unwrap();
        shared.can_restart(Instant::now())
            && self.current()
            && !self.microphone_requested(&self.ctx.state.lock().unwrap())
    }

    pub(super) fn can_park(&self, generation: u32) -> bool {
        match &self.trial {
            Some(trial) => !self.fallback_reprime && self.pending_error.is_none()
                && trial.can_park(generation, Instant::now())
                && self.recovery_flush_ms() == Some(trial.request.flush_ms()),
            None => self.can_restart(),
        }
    }

    pub(super) fn entering_game_with_short_primer(&self, session: &Session) -> bool {
        self.trial.as_ref().is_some_and(|trial| {
            trial.steer_game_clock(session) && matches!(trial.phase, Phase::AwaitStart)
        })
    }

    pub(super) fn fixed_eld_pacing(
        &self,
        session: &Session,
        generation: u32,
        now: Instant,
    ) -> Option<u16> {
        let trial = self.trial.as_ref()?;
        (!self.fallback_reprime
            && self.pending_error.is_none()
            && session.mode == Mode::Eld
            && session.eld_aus == 1
            && !trial.request.adaptive
            && matches!(trial.live_target, 30 | 60)
            && trial.request.target == trial.live_target
            && trial.settled_game_hold(generation, now))
        .then_some(trial.live_target)
    }

    // The packet path only samples local state. Recheck ownership and control
    // reservations before acting on a loss of continuity.
    pub(super) fn continuity_target(&self, generation: u32) -> Option<u16> {
        if self.fallback_reprime || self.pending_error.is_some() {
            return None;
        }
        match &self.trial {
            None => Some(150),
            Some(trial) if trial.settled_game_hold(generation, Instant::now()) => {
                Some(trial.live_target)
            }
            Some(_) => None,
        }
    }

    pub(super) fn accepted(&mut self, session: &Session, generation: u32, at: Instant) {
        let Some(trial) = &mut self.trial else {
            return;
        };
        if !trial.settled_game_hold(generation, at)
            || session.mode != Mode::Eld
            || session.eld_aus != 1
        {
            trial.reset_adaptive();
            return;
        }
        trial.observe_recovery(at);
        let Some(policy) = &mut trial.adaptive else { return };
        trial.proposed = policy.accepted(
            at,
            trial.request.target,
            trial.live_target,
            session.eld_aus,
        );
    }

    pub(super) fn reset_adaptive(&mut self) {
        if let Some(trial) = &mut self.trial {
            trial.reset_adaptive();
        }
    }

    // SUSPEND/START can leave the earbuds nearly empty even when Windows
    // retained its render generation. An earlier refill no longer proves
    // anything about this START. Use its normal settle and ownership checks.
    pub(super) fn after_reprime(&mut self, session: &Session, generation: u32) {
        let Some(trial) = &mut self.trial else { return };
        let now = Instant::now();
        if session.mode == Mode::Eld && session.eld_aus == 1
            && (trial.live_target == 15
                || (trial.coordinated_eld(session) && trial.live_target == 30))
            && trial.settled_game_hold(generation, now)
        {
            trial.begin_live_refill(now);
            crate::log("playback buffer: refilling after same-channel re-prime");
        }
    }

    fn recovery_flush_ms(&self) -> Option<u16> {
        let _preference = self.ctx.mic_preference.try_lock().ok()?;
        self.reserved_flush_ms()
    }

    fn reserved_flush_ms(&self) -> Option<u16> {
        let shared = self.active.shared.lock().unwrap();
        self.owned_flush_ms(&shared)
    }

    fn owned_flush_ms(&self, shared: &Shared) -> Option<u16> {
        if !shared.settled(Instant::now())
            || shared.cancel
            || !self.current()
            || !crate::media::allows_windows_audio(&self.ctx)
            || !self
                .ctx
                .playback_buffer
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, &self.active))
        {
            return None;
        }
        let state = self.ctx.state.lock().unwrap();
        if self.microphone_requested(&state)
            || !state.connected
            || state.link_stale
            || !state.playback_native_driver
            || state.playback_state != "ready"
        {
            return None;
        }
        match &self.trial {
            None if !shared.busy => Some(200),
            Some(trial)
                if shared.busy
                    && shared.automatic
                    && !shared.automatic_disabled
                    && state.playback_game_mode == Some(true)
                    && game_target_ms(&state) == trial.request.target
                    && state.playback_buffer_target_ms == Some(trial.live_target)
                    && (trial.live_target == trial.request.target
                        || state.playback_game_adaptive == Some(true))
                    && state.playback_buffer_error.is_none() =>
            {
                Some(trial.request.flush_ms())
            }
            _ => None,
        }
    }

    pub(super) fn ready_for_reprime(
        &self,
        session: &mut Session,
        generation: u32,
        expected: StreamState,
    ) -> io::Result<bool> {
        if self.continuity_target(generation).is_none() {
            return Ok(false);
        }
        self.channel_ready(session, expected)
    }

    fn channel_ready(&self, session: &mut Session, expected: StreamState) -> io::Result<bool> {
        let Some(flush_ms) = self.recovery_flush_ms() else {
            return Ok(false);
        };
        // Polling signaling can block. Never hold the microphone reservation
        // across it, and reject a handoff or cancellation that won the race.
        Ok(session.ready_for_reprime_with_flush(expected, flush_ms)?
            && self.recovery_flush_ms() == Some(flush_ms))
    }

    pub(super) fn ready_for_park(
        &mut self,
        session: &mut Session,
        render: &Render,
        generation: u32,
        quiet: Option<[u64; 5]>,
    ) -> io::Result<bool> {
        let eligible = quiet.is_some() && self.can_park(generation);
        let restored = self.trial.as_ref().is_some_and(|t| matches!(t.phase, Phase::ParkQuiet));
        if restored {
            let trial = self.trial.as_mut().unwrap();
            if Instant::now() < trial.quiet_until {
                return Ok(false);
            }
            // Resume the game target if sound returned, ownership changed or
            // the peer declines SUSPEND. Successful cleanup removes this trial.
            trial.phase = Phase::AwaitStart;
        }
        if !eligible || !self.channel_ready(session, StreamState::Streaming)?
            || render.swipe_counts(generation) != quiet
        {
            return Ok(false);
        }
        if restored || self.trial.is_none() {
            return Ok(true);
        }
        // Keep consuming PCM while the 150 ms restore settles. A blocking
        // 500 ms wait would lose a new onset in the 100 ms driver ring.
        self.reset_rate(render)?;
        let shared = self.active.shared.lock().unwrap();
        let trial = self.trial.as_ref().unwrap();
        if self.owned_flush_ms(&shared) != Some(trial.request.flush_ms()) {
            return Ok(false);
        }
        let result = self.send(trial.request.restore);
        drop(shared);
        self.trial.as_mut().unwrap().park_restore(Instant::now(), result)?;
        Ok(false)
    }

    pub(super) fn refill_if_needed(
        &mut self,
        session: &mut Session,
        render: &Render,
        generation: u32,
        debt: bool,
        microphone_quiet: impl Fn() -> io::Result<bool>,
    ) -> io::Result<bool> {
        if session.mode != Mode::Eld {
            return Ok(false);
        }
        let Some(trial) = &mut self.trial else {
            return Ok(false);
        };
        let now = Instant::now();
        let refill = trial.refill_due(now, session.delay_serial, session.delay_report, debt);
        let proposed = trial.proposed.take();
        if !refill && proposed.is_none() {
            return Ok(false);
        }
        // Take the policy out of service until the proposed write passes
        // preflight. A declined change cannot trigger a new poll per packet.
        let retarget = if refill {
            None
        } else {
            proposed.zip(trial.adaptive.take())
        };
        if !trial.settled_game_hold(generation, now) || !microphone_quiet()? {
            return Ok(false);
        }
        if !self.ready_for_reprime(session, generation, StreamState::Streaming)?
            || (refill && !debt && session.delay_report != Some(0))
        {
            return Ok(!session.coordination_allows_playback());
        }
        let clock = render.clock()?;
        if clock.generation != generation {
            return Ok(true);
        }
        if matches!(clock.phase, 1 | 2) || !microphone_quiet()? {
            return Ok(false);
        }
        self.reset_rate(render)?;
        if !refill {
            return Ok(
                retarget.is_some_and(|(target, policy)| self.retarget(session, target, policy))
            );
        }
        // Reuse the guarded 150 ms refill and fresh-report sequence without
        // opening a channel or relinquishing the existing restore obligation.
        let trial = self.trial.as_mut().unwrap();
        trial.begin_live_refill(Instant::now());
        crate::log(if debt {
            "playback buffer: refilling after sustained media delay"
        } else {
            "playback buffer: refilling after a fresh zero delay report"
        });
        Ok(true)
    }

    fn retarget(&mut self, session: &Session, target: u16, policy: Adaptive) -> bool {
        let trial = self.trial.as_ref().unwrap();
        if !ntpods_ipc::valid_game_target_ms(target)
            || target < trial.request.target
            || target == trial.live_target
            || session.mode != Mode::Eld
            || session.eld_aus != 1
            || !session
                .delay_report
                .is_some_and(|delay| plausible_report(delay, target))
        {
            return false;
        }
        let Ok(preference) = self.ctx.mic_preference.try_lock() else {
            return false;
        };
        let shared = self.active.shared.lock().unwrap();
        if self.owned_flush_ms(&shared) != Some(trial.request.flush_ms())
            || self.ctx.state.lock().unwrap().playback_game_adaptive != Some(true)
        {
            return false;
        }
        // A microphone reservation must acquire the shared gate before it
        // can cancel this hold. Keep that gate through the write and publication.
        drop(preference);
        let serial = session.delay_serial;
        let result = self.send(target);
        let sent = Instant::now();
        let trial = self.trial.as_mut().unwrap();
        trial.quiet_until = sent + SETTLE;
        if let Err(error) = result {
            // Even an ambiguous write keeps the original restore obligation.
            trial.complete_step(sent, serial);
            crate::log(&format!(
                "playback buffer: adaptive adjustment stopped: {error}"
            ));
            return true;
        }
        trial.live_target = target;
        trial.adaptive = Some(policy);
        let wait = ReportWait {
            serial,
            deadline: sent + REPORT_WAIT,
        };
        trial.phase = if trial.coordinated_eld(session) {
            // A settled hold can be much older than the transition watchdog.
            trial.deadline = sent + TRANSITION;
            Phase::AwaitReport(wait)
        } else {
            Phase::Retarget(wait)
        };
        self.ctx.state.lock().unwrap().playback_buffer_target_ms = Some(target);
        drop(shared);
        self.ctx.push_state();
        true
    }

    pub(super) fn check_closing(&self) -> io::Result<()> {
        if self.active.shared.lock().unwrap().closing { Err(closing_error()) } else { Ok(()) }
    }

    fn microphone_requested(&self, state: &ntpods_ipc::Snapshot) -> bool {
        let demand = self.ctx.mic_demand.lock().unwrap();
        let requested = self.ctx.auto_mode.load(Ordering::Acquire)
            && match demand.mode {
                ntpods_ipc::MicMode::KeepActive => true,
                ntpods_ipc::MicMode::Manual => demand.manual_active,
                ntpods_ipc::MicMode::Automatic => false,
            };
        requested
            || super::selection::microphone_busy(
                state,
                self.ctx.capture_active.load(Ordering::Acquire),
                self.ctx.mic_on.load(Ordering::Acquire),
            )
    }

    fn send(&self, value: u16) -> io::Result<()> {
        self.driver
            .send_playback_control(&aap::device_control_command(0x0B, value.into()))
    }

    // Keep the request gate locked through publication so an old completion
    // cannot clear a newly queued trial's target.
    fn finish(&self, error: Option<String>, failed: bool, clear_started: bool) {
        let mut shared = self.active.shared.lock().unwrap();
        shared.pending = None;
        shared.busy = false;
        shared.automatic = false;
        shared.cancel = false;
        shared.restore_failed |= failed;
        if clear_started {
            shared.started = None;
        }
        let current = self
            .ctx
            .playback_buffer
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, &self.active));
        if current && self.ctx.mac() == self.active.address {
            let mut state = self.ctx.state.lock().unwrap();
            if !shared.restore_failed {
                state.playback_buffer_target_ms = None;
            }
            state.playback_buffer_error = error.or_else(|| {
                shared.restore_failed.then(|| {
                    "The buffer trial did not finish restoring. Reconnect the AirPods.".into()
                })
            });
        }
        self.active.changed.notify_all();
        drop(shared);
        self.ctx.push_state();
    }

    /// Teardown does not wait for a report or reopen a transport being closed.
    /// Call before suspend/reset and on every exit while Render is still alive.
    pub fn cleanup(&mut self, render: &Render) -> io::Result<()> {
        self.cleanup_before(render, || Ok(()))
    }

    /// Keep the trial guard until a continuing transport is safely paused or
    /// re-primed; a failed transport restore must keep microphone startup blocked.
    pub fn cleanup_before(
        &mut self,
        render: &Render,
        finish_transport: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        self.cleanup_transport(render, finish_transport, false)
    }

    fn cleanup_transport(
        &mut self,
        render: &Render,
        finish_transport: impl FnOnce() -> io::Result<()>,
        defer_finish: bool,
    ) -> io::Result<()> {
        let mut first_error = self.reset_rate(render).err();
        let had_work = {
            let mut shared = self.active.shared.lock().unwrap();
            shared.started = None;
            shared.pending = None;
            shared.busy
        };
        if let Some(mut trial) = self.trial.take() {
            let quiet_until = trial.quiet_until;
            let generation = trial.generation;
            let mut last_send = None;
            let restore_error = cleanup_changes(
                &mut trial,
                || render.cancel_clock(generation),
                |restore| {
                    settle_until(quiet_until);
                    let result = self.send(restore);
                    last_send = Some(Instant::now());
                    result
                },
            )
            .err();
            first_error = first_error.or(restore_error);
            if let Some(sent) = last_send {
                trial.quiet_until = sent + SETTLE;
            }
            // A failed send may still reach the peer. Suspension must preserve
            // the quiet interval after every control attempt, including errors.
            settle_until(trial.quiet_until);
            // Preserve failed work for Drop's control-only fallback.
            if trial.control_changed || trial.clock_changed {
                self.trial = Some(trial);
            }
        }
        if first_error.is_none() {
            first_error = finish_transport().err();
        }
        if defer_finish && first_error.is_none() {
            // Keep microphone startup blocked until the caller re-primes media.
            self.fallback_reprime = true;
            return Ok(());
        }
        self.fallback_reprime = false;
        let pending_error = self.pending_error.take();
        if had_work || first_error.is_some() || pending_error.is_some() {
            let message = match (pending_error, first_error.as_ref()) {
                (Some(error), Some(cleanup)) => Some(format!(
                    "{error}; cleanup failed: {cleanup}. Reconnect the AirPods."
                )),
                (Some(error), None) => Some(error),
                (None, Some(cleanup)) => Some(format!(
                    "Buffer cleanup failed: {cleanup}. Reconnect the AirPods."
                )),
                (None, None) => None,
            };
            self.finish(message, first_error.is_some(), true);
        } else {
            self.active.changed.notify_all();
        }
        if let Some(error) = first_error {
            Err(error)
        } else if self.active.shared.lock().unwrap().restore_failed {
            Err(io::Error::other(
                "The buffer trial did not finish restoring. Reconnect the AirPods.",
            ))
        } else {
            Ok(())
        }
    }

    pub fn prepare(&mut self, session: &mut Session, render: &Render) -> io::Result<()> {
        // Reopen before the first media packet, not after audible playback begins.
        self.queue_automatic(session, true);
        self.poll(session, render).map(|_| ())
    }

    /// A signaling poll can discover a new Windows suspend request. Return None
    /// so the stream loop runs the suspend barrier before sending more media.
    pub fn poll_for_playback(
        &mut self,
        session: &mut Session,
        render: &Render,
    ) -> io::Result<Option<bool>> {
        if !session.coordination_allows_playback() {
            return Ok(None);
        }
        let reopened = self.poll(session, render)?;
        Ok(session.coordination_allows_playback().then_some(reopened))
    }

    /// Returns true when media was reopened and the caller must re-prime/start.
    pub fn poll(&mut self, session: &mut Session, render: &Render) -> io::Result<bool> {
        self.queue_automatic(session, false);
        let result = self.poll_inner(session, render);
        if let Err(error) = &result {
            // The owner publishes stopping before cleanup. Completing here
            // would unblock microphone startup while altered media is open.
            self.pending_error = Some(error.to_string());
            let automatic = {
                let mut shared = self.active.shared.lock().unwrap();
                let automatic = shared.automatic && !shared.closing;
                if automatic {
                    shared.automatic_disabled = true;
                }
                automatic
            };
            if automatic {
                crate::log(&format!(
                    "playback buffer: automatic request failed: {error}"
                ));
                // The owner must tear down an ended or cancelled session, not restart it.
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::NotConnected
                        | io::ErrorKind::BrokenPipe
                ) {
                    return result;
                }
                if self
                    .trial
                    .as_ref()
                    .is_some_and(|trial| trial.media_uncertain)
                {
                    return Err(io::Error::other(format!(
                        "The automatic buffer change interrupted the media channel. Reconnect the AirPods: {error}"
                    )));
                }
                self.cleanup_transport(render, || session.restore_media_timeout(), true)
                    .map_err(|error| {
                        io::Error::other(format!(
                            "Automatic buffer restoration failed. Reconnect the AirPods: {error}"
                        ))
                    })?;
                return Ok(true);
            }
        }
        result
    }

    fn queue_automatic(&mut self, session: &Session, starting: bool) {
        let now = Instant::now();
        if !starting && now < self.next_automatic {
            return;
        }
        self.next_automatic = now + SETTLE;
        // A microphone preference change can wait for transport cleanup. Defer
        // optional receiver work instead of blocking the PCM reader behind it.
        let Ok(_preference) = self.ctx.mic_preference.try_lock() else {
            return;
        };
        let mut shared = self.active.shared.lock().unwrap();
        if !shared.can_automate(now, starting)
            || !self.current()
            || !crate::media::allows_windows_audio(&self.ctx)
        {
            return;
        }
        let mut state = self.ctx.state.lock().unwrap();
        if self.microphone_requested(&state) {
            return;
        }
        let Some(mut request) = automatic_request(
            &state,
            session.gaming_supported,
            session.mode == super::codec::Mode::Eld,
            session.delay_reporting,
            session.delay_report,
            self.automatic_held,
        ) else {
            return;
        };
        request.adaptive &= session.eld_aus == 1;
        self.automatic_held = false;
        shared.queue(request);
        state.playback_buffer_target_ms = Some(request.initial_target());
        state.playback_buffer_error = None;
        drop(state);
        drop(shared);
        self.ctx.push_state();
    }

    fn poll_inner(&mut self, session: &mut Session, render: &Render) -> io::Result<bool> {
        let (closing, cancel, pending) = {
            let mut shared = self.active.shared.lock().unwrap();
            (shared.closing, shared.cancel, shared.pending.take())
        };
        if closing {
            return Err(closing_error());
        }
        if let Some(request) = pending {
            if cancel || !self.current() || !crate::media::allows_windows_audio(&self.ctx) {
                self.finish(None, false, false);
                return Ok(false);
            }
            // Both checks are read-only. Legacy drivers refuse the trial without
            // disrupting otherwise healthy playback.
            let generation = match session.check_flush_support().and_then(|_| render.clock()) {
                Ok(clock) => clock.generation,
                Err(error) => {
                    if request.lifetime == Lifetime::Playback {
                        self.active.shared.lock().unwrap().automatic_disabled = true;
                    }
                    self.finish(Some(error.to_string()), false, false);
                    return Ok(false);
                }
            };
            // External teardown may have arrived while preflight was in flight.
            {
                let shared = self.active.shared.lock().unwrap();
                if shared.closing {
                    return Err(closing_error());
                }
                if shared.cancel {
                    drop(shared);
                    self.finish(None, false, false);
                    return Ok(false);
                }
            }
            let now = Instant::now();
            self.trial = Some(Trial::new(request, generation, now));
            self.active.shared.lock().unwrap().started = None;
            self.reopen(session, request.flush_ms())?;
            return Ok(true);
        }
        let Some(trial) = self.trial.as_ref() else {
            return Ok(false);
        };
        let now = Instant::now();
        trial.check_deadline(now)?;
        if trial.step != Step::Restore
            && (cancel || !self.current() || trial.expired(now)
                || ((trial.request.refill || trial.steer_game_clock(session))
                    && !matches!(trial.phase, Phase::Holding { .. })
                    && !crate::media::allows_windows_audio(&self.ctx)))
        {
            self.begin_restore(render)?;
        }
        let trial = self.trial.as_ref().unwrap();
        let step = trial.step;
        let restoring = step == Step::Restore;
        let request = trial.request;
        let generation = trial.generation;
        let quiet_until = trial.quiet_until;
        let phase = trial.phase;
        match phase {
            Phase::AwaitStart => {
                let started = self.active.shared.lock().unwrap().started;
                if now >= quiet_until && started.is_some_and(|started| started.elapsed() >= SETTLE) {
                    // Queued reports must precede the serial saved for this write.
                    let ready = if trial.last_live_refill.is_some() {
                        session.ready_for_reprime_with_flush(
                            StreamState::Streaming,
                            request.flush_ms(),
                        )?
                    } else {
                        ready_for_control(session)?
                    };
                    if !ready {
                        return Ok(false);
                    }
                    let clock = render.clock()?;
                    trial.check_generation(clock.generation)?;
                    if trial.last_live_refill.is_some() {
                        match refill_gate(&self.ctx.mic_preference, clock.phase, || {
                            self.reserved_flush_ms() == Some(request.flush_ms())
                        }) {
                            RefillGate::Ready => {}
                            RefillGate::Retry => return Ok(false),
                            RefillGate::Restore => {
                                self.begin_restore(render)?;
                                return Ok(false);
                            }
                        }
                    }
                    self.trial
                        .as_ref()
                        .unwrap()
                        .check_deadline(Instant::now())?;
                    // Never issue a late target after an external close/cancel.
                    let shared = self.active.shared.lock().unwrap();
                    if shared.closing {
                        return Err(closing_error());
                    }
                    if shared.cancel || !self.current() || !crate::media::allows_windows_audio(&self.ctx) {
                        drop(shared);
                        self.begin_restore(render)?;
                        return Ok(false);
                    }
                    let target = if step == Step::Refill { request.restore } else { trial.live_target };
                    // A failed live refill may have left the previous low
                    // target in effect. Keep its restore obligation until success.
                    self.trial.as_mut().unwrap().control_changed |= step == Step::Target;
                    let serial = session.delay_serial;
                    let applied = self.send(target);
                    let sent = Instant::now();
                    self.trial.as_mut().unwrap().quiet_until = sent + SETTLE;
                    drop(shared);
                    applied?;
                    let trial = self.trial.as_mut().unwrap();
                    trial.control_changed = step == Step::Target;
                    trial.hold_until =
                        (request.lifetime == Lifetime::Trial).then_some(sent + TRIAL);
                    trial.phase = Phase::AwaitReport(ReportWait {
                        serial,
                        deadline: sent + REPORT_WAIT,
                    });
                    crate::log(&format!(
                        "playback buffer: target {target} ms sent; waiting for fresh delay report"
                    ));
                }
            }
            Phase::AwaitReport(wait) => {
                let target = if step == Step::Target { trial.live_target } else { request.restore };
                let report = wait.report(session.delay_serial, session.delay_report, target, now);
                if step == Step::Target && trial.coordinated_eld(session)
                    && matches!(&report, Err(error) if error.kind() == io::ErrorKind::TimedOut)
                {
                    self.trial.as_mut().unwrap().hold_without_report(
                        render.clock()?.generation, now, wait, &mut self.automatic_held,
                    )?;
                    return Ok(false);
                }
                if let Some(report) = report? {
                    trial.check_generation(render.clock()?.generation)?;
                    let (interval, delta) = trial.clock_adjustment(session, report, target);
                    if delta == 0 {
                        if step == Step::Target && request.lifetime == Lifetime::Playback {
                            self.automatic_held = true;
                            if target == 15 && session.mode == Mode::Eld && session.eld_aus == 1
                                && trial.adaptive.is_none()
                            {
                                let settled = self.ctx.mic_clock.elapsed() + SETTLE;
                                self.rate.seed(generation, report, settled.as_millis() as u64 + 1);
                            }
                        }
                        self.trial
                            .as_mut()
                            .unwrap()
                            .complete_step(now, session.delay_serial);
                    } else {
                        let shared = self.active.shared.lock().unwrap();
                        if shared.closing {
                            return Err(closing_error());
                        }
                        if !restoring && (shared.cancel || !self.current()
                            || !crate::media::allows_windows_audio(&self.ctx)
                            || !session.coordination_allows_playback())
                        {
                            drop(shared);
                            self.begin_restore(render)?;
                            return Ok(false);
                        }
                        self.trial.as_mut().unwrap().clock_changed = true;
                        let programmed = render.set_clock(generation, interval, delta);
                        drop(shared);
                        programmed?;
                        self.trial.as_mut().unwrap().phase = Phase::Adjusting {
                            serial: session.delay_serial,
                        };
                        crate::log(&format!(
                            "playback buffer: report {}.{} ms, target {target} ms, interval {interval}/10, drift {delta} ms",
                            report / 10, report % 10
                        ));
                    }
                }
            }
            Phase::Adjusting { serial } => {
                let status = render.clock()?;
                trial.check_generation(status.generation)?;
                match status.phase {
                    1 | 2 => {}
                    3 => {
                        render.cancel_clock(generation)?;
                        if step == Step::Target && request.lifetime == Lifetime::Playback {
                            self.automatic_held = true;
                        }
                        let trial = self.trial.as_mut().unwrap();
                        trial.clock_changed = false;
                        // Preserve a fresh empty report during a game clock
                        // change unless a newer reading supersedes it.
                        trial.complete_step(now, if trial.steer_game_clock(session) {
                            serial
                        } else {
                            session.delay_serial
                        });
                    }
                    4 => return Err(io::Error::new(io::ErrorKind::TimedOut,
                        "The Windows playback clock did not reach the requested drift within 10 seconds.")),
                    _ => return Err(io::Error::other("The Windows playback clock adjustment was interrupted.")),
                }
            }
            Phase::Retarget(wait) => {
                // A live adjustment observes feedback without steering the
                // clock or reopening media. Missing feedback ends adaptation
                // for this hold, while pause and teardown still restore it.
                match wait.report(
                    session.delay_serial,
                    session.delay_report,
                    trial.live_target,
                    now,
                ) {
                    Ok(None) => return Ok(false),
                    Ok(Some(_)) => trial.check_generation(render.clock()?.generation)?,
                    Err(error) => {
                        self.trial.as_mut().unwrap().adaptive = None;
                        crate::log(&format!(
                            "playback buffer: adaptive adjustment stopped: {error}"
                        ));
                    }
                }
                self.trial
                    .as_mut()
                    .unwrap()
                    .complete_step(now, session.delay_serial);
            }
            Phase::Holding { .. } | Phase::ParkQuiet => {}
            Phase::RestoreSend => {
                if now >= quiet_until {
                    if !ready_for_control(session)? {
                        return Ok(false);
                    }
                    self.trial
                        .as_ref()
                        .unwrap()
                        .check_deadline(Instant::now())?;
                    let shared = self.active.shared.lock().unwrap();
                    if shared.closing {
                        return Err(closing_error());
                    }
                    let serial = session.delay_serial;
                    let restored = self.send(request.restore);
                    let sent = Instant::now();
                    drop(shared);
                    let trial = self.trial.as_mut().unwrap();
                    trial.quiet_until = sent + SETTLE;
                    restored?;
                    trial.phase = Phase::AwaitReport(ReportWait {
                        serial,
                        deadline: sent + REPORT_WAIT,
                    });
                    crate::log(&format!(
                        "playback buffer: restore {} ms sent; waiting for fresh delay report",
                        request.restore
                    ));
                }
            }
            Phase::RestoreQuiet => {
                if now >= quiet_until {
                    self.reopen(session, 200)?;
                    self.active.shared.lock().unwrap().started = None;
                    self.trial.as_mut().unwrap().phase = Phase::AwaitRestoredStart;
                    return Ok(true);
                }
            }
            Phase::AwaitRestoredStart => {}
        }
        Ok(false)
    }

    fn reopen(&mut self, session: &mut Session, flush_ms: u16) -> io::Result<()> {
        self.trial.as_mut().unwrap().media_uncertain = true;
        session.reopen_media(flush_ms)?;
        self.trial.as_mut().unwrap().media_uncertain = false;
        Ok(())
    }

    fn begin_restore(&mut self, render: &Render) -> io::Result<()> {
        self.reset_rate(render)?;
        let trial = self.trial.as_mut().unwrap();
        if trial.step == Step::Restore {
            return Ok(());
        }
        if trial.clock_changed {
            render.cancel_clock(trial.generation)?;
            trial.clock_changed = false;
        }
        trial.step = Step::Restore;
        trial.deadline = Instant::now() + TRANSITION;
        if !trial.control_changed {
            trial.phase = Phase::RestoreQuiet;
            return Ok(());
        }
        // Retain control_changed until the entire restoration finishes. A later
        // failure still gets a best-effort restore before the AAP channel closes.
        trial.phase = Phase::RestoreSend;
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.clear_feedback();
        let pending = self.active.shared.lock().unwrap().busy;
        if let Some(trial) = self.trial.take() {
            let restored = if trial.control_changed {
                settle_until(trial.quiet_until);
                let result = self.send(trial.request.restore);
                settle_until(Instant::now() + SETTLE);
                result.is_ok()
            } else {
                settle_until(trial.quiet_until);
                true
            };
            // Only explicit cleanup or a restored start can certify the media
            // state. This control-only fallback must retain the trial guard.
            self.finish(
                Some(if !restored || trial.clock_changed {
                    "Buffer cleanup was incomplete. Reconnect the AirPods.".into()
                } else {
                    "Playback restoration did not finish. Reconnect the AirPods.".into()
                }),
                true,
                true,
            );
        } else if pending {
            self.finish(None, false, true);
        }
        {
            let mut shared = self.active.shared.lock().unwrap();
            shared.pending = None;
            shared.busy = false;
            shared.started = None;
            shared.owner_done = true;
            self.active.changed.notify_all();
        }
        let mut slot = self.ctx.playback_buffer.lock().unwrap();
        if slot
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, &self.active))
        {
            *slot = None;
        }
    }
}

fn ready_for_control(session: &mut Session) -> io::Result<bool> {
    Ok(session.poll()? && session.coordination_allows_playback())
}

fn settle_until(deadline: Instant) {
    std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
}

fn closing_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::ConnectionReset,
        "The AirPods control session is closing.",
    )
}

fn game_target_ms(state: &ntpods_ipc::Snapshot) -> u16 {
    state.playback_game_target_ms.unwrap_or(DEFAULT_GAME_TARGET_MS)
}

fn automatic_request(
    state: &ntpods_ipc::Snapshot,
    gaming_supported: Option<bool>,
    apple_codec: bool,
    reporting: bool,
    delay: Option<u16>,
    previously_held: bool,
) -> Option<Request> {
    let target = game_target_ms(state);
    let pro3 = ["A3063", "A3064", "A3065"]
        .iter()
        .any(|known| state.model.trim().eq_ignore_ascii_case(known));
    // Keep the tested Pro 3 AAC path; other models need the Apple codec and SDP bit.
    let supported = gaming_supported != Some(false)
        && (pro3 || (gaming_supported == Some(true) && apple_codec));
    (state.playback_game_mode == Some(true)
        && ntpods_ipc::valid_game_target_ms(target)
        && supported
        && state.connected
        && !state.link_stale
        && state.playback_native_driver
        && state.playback_state == "ready"
        && reporting
        // A resumed configuration can report zero after a successful hold/restore.
        && delay.is_some_and(|delay| {
            plausible_report(delay, target)
                || (delay == 0 && previously_held)
        }))
    .then_some(Request {
        target,
        // Explicit policy restore value; DelayReport is not the prior setting.
        restore: 150,
        lifetime: Lifetime::Playback,
        adaptive: apple_codec && matches!(target, 15 | 30)
            && state.playback_game_adaptive == Some(true),
        // A low starting estimate can belong to the previous stream. Refill
        // before selecting a low target, including when both values are equal.
        refill: delay.is_some_and(|value| (1..=DEFAULT_GAME_TARGET_MS * 10).contains(&value)),
    })
}

pub struct AutomaticPause {
    active: Arc<Active>,
    cancel_revision: u64,
}

impl AutomaticPause {
    pub fn is_current(&self) -> bool {
        let shared = self.active.shared.lock().unwrap();
        !shared.closing && !shared.owner_done && shared.cancel_revision == self.cancel_revision
    }

    pub fn is_pending(&self) -> bool {
        let shared = self.active.shared.lock().unwrap();
        shared.busy && shared.automatic && !shared.owner_done
    }

    pub fn wait(&self) -> io::Result<()> {
        self.wait_for(STOP_WAIT)
    }

    fn wait_for(&self, timeout: Duration) -> io::Result<()> {
        let deadline = Instant::now() + timeout;
        let mut shared = self.active.shared.lock().unwrap();
        while shared.busy && shared.automatic && !shared.owner_done {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                shared.restore_failed = true;
                shared.automatic_disabled = true;
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Playback did not finish restoring its buffer. Reconnect the AirPods.",
                ));
            }
            shared = self
                .active
                .changed
                .wait_timeout(shared, remaining)
                .unwrap()
                .0;
        }
        if shared.restore_failed {
            Err(io::Error::other(
                "Playback buffer restoration failed. Reconnect the AirPods.",
            ))
        } else {
            Ok(())
        }
    }
}

impl Drop for AutomaticPause {
    fn drop(&mut self) {
        let mut shared = self.active.shared.lock().unwrap();
        shared.automatic_holds -= 1;
        self.active.changed.notify_all();
    }
}

fn begin_pause(active: Arc<Active>) -> io::Result<AutomaticPause> {
    let mut shared = active.shared.lock().unwrap();
    if shared.restore_failed {
        return Err(io::Error::other(
            "Playback buffer restoration failed. Reconnect the AirPods.",
        ));
    }
    shared.automatic_holds += 1;
    if shared.automatic {
        shared.cancel = true;
    }
    let cancel_revision = shared.cancel_revision;
    drop(shared);
    Ok(AutomaticPause {
        active,
        cancel_revision,
    })
}

/// Reserve before deferring a command so automatic work cannot slip past it.
pub fn begin_automatic_pause(ctx: &Ctx) -> io::Result<Option<AutomaticPause>> {
    let active = ctx.playback_buffer.lock().unwrap().clone();
    active.map(begin_pause).transpose()
}

/// Wait outside preference/state locks; keep the guard through the new command.
pub fn pause_automatic(ctx: &Ctx) -> io::Result<Option<AutomaticPause>> {
    let pause = begin_automatic_pause(ctx)?;
    if let Some(pause) = &pause {
        pause.wait()?;
    }
    Ok(pause)
}

fn stop_active(active: &Active, timeout: Duration) -> io::Result<()> {
    let deadline = Instant::now() + timeout;
    let mut shared = active.shared.lock().unwrap();
    shared.started = None;
    shared.closing = true;
    shared.cancel = true;
    while shared.busy && !shared.owner_done {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            shared.restore_failed = true;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Playback did not acknowledge buffer cleanup before control-channel teardown.",
            ));
        }
        shared = active.changed.wait_timeout(shared, remaining).unwrap().0;
    }
    if shared.restore_failed {
        Err(io::Error::other(
            "The buffer trial did not finish restoring. Reconnect the AirPods.",
        ))
    } else {
        Ok(())
    }
}

// The receiver must restore before closing AAP. It never holds playback/state
// locks while waiting, and the stream owner never waits for this receiver.
pub fn stop(ctx: &Ctx) {
    let active = ctx.playback_buffer.lock().unwrap().clone();
    if let Some(active) = active {
        if let Err(error) = stop_active(&active, STOP_WAIT) {
            crate::log(&format!("playback buffer: {error}"));
            ctx.shutdown_cleanup_failed.store(true, Ordering::Release);
        }
    }
}

fn validate(target: u16, restore: Option<u16>) -> io::Result<u16> {
    let Some(restore) = restore else {
        return Err(io::Error::other(
            "Supply an explicit buffer restore value for this trial.",
        ));
    };
    if ![15, 30, 60, 80, 100, 120, 140].contains(&target)
        || ![80, 100, 120, 140, 150, 300, 500].contains(&restore)
        || target >= restore
    {
        return Err(io::Error::other(
            "Use a supported buffer target below the restore value.",
        ));
    }
    Ok(restore)
}

fn plausible_report(report: u16, target: u16) -> bool {
    // A diagnostic trial can skip slowdown. Bound short-target reports
    // independently of the clock work the selected policy will perform.
    report != 0
        && report != u16::MAX
        && (!matches!(target, 15 | 30) || (report / 10).abs_diff(target) <= 500)
        && adjustment(report, target).1 <= 500
}

// DelayReport is in tenths of a millisecond. Compare whole milliseconds.
fn adjustment(report: u16, target: u16) -> (u32, u32) {
    if matches!(target, 15 | 30) && report / 10 >= target {
        return (10, 0);
    }
    finite_adjustment(report, target)
}

fn finite_adjustment(report: u16, target: u16) -> (u32, u32) {
    let report = report / 10;
    let mut delta = u32::from(report.abs_diff(target));
    if delta > 10 && target != 150 {
        delta -= 10;
    }
    (
        if report > target {
            11
        } else if report < target {
            9
        } else {
            10
        },
        delta,
    )
}

pub fn set(ctx: &Ctx, target: Option<u16>, restore: Option<u16>, current: impl FnOnce() -> bool) {
    let result = (|| {
        if target.is_none() {
            return request(ctx, target, restore, current);
        }
        if let Some(target) = target {
            validate(target, restore)?;
        }
        let pause = pause_automatic(ctx)?;
        if let Some(pause) = &pause {
            let started = pause.active.shared.lock().unwrap().started;
            if target.is_some() {
                if let Some(started) = started {
                    settle_until(started + SETTLE);
                }
            }
        }
        request(ctx, target, restore, current)
    })();
    if let Err(error) = result {
        ctx.state.lock().unwrap().playback_buffer_error = Some(error.to_string());
    }
    ctx.push_state();
}

fn request(
    ctx: &Ctx,
    target: Option<u16>,
    restore: Option<u16>,
    current: impl FnOnce() -> bool,
) -> io::Result<()> {
    let _preference = ctx.mic_preference.lock().unwrap();
    if !current() {
        return Ok(());
    }
    let active =
        ctx.playback_buffer.lock().unwrap().clone().ok_or_else(|| {
            io::Error::other("Start native AirPods playback before a buffer trial.")
        })?;
    let mut shared = active.shared.lock().unwrap();
    let Some(target) = target else {
        shared.cancel_revision = shared.cancel_revision.wrapping_add(1);
        shared.automatic_disabled = true;
        shared.cancel = true;
        return Ok(());
    };
    let restore = validate(target, restore)?;
    if shared.closing || shared.owner_done || shared.restore_failed {
        return Err(io::Error::other(
            "Reconnect the AirPods after playback cleanup.",
        ));
    }
    if shared.busy {
        return Err(io::Error::other(
            "Wait for the current buffer trial to restore.",
        ));
    }
    let mut state = ctx.state.lock().unwrap();
    if !state.connected
        || !state.playback_native_driver
        || state.playback_state != "ready"
        || ctx.mac() != active.address
        || !bt::audio_request_is_current(active.intent)
        || ctx.shutting_down.load(Ordering::Acquire)
        || ctx.user_disconnected.load(Ordering::Acquire)
        || ctx.wants_reconnect.load(Ordering::Acquire)
        || !state.playback_delay_reporting
        || state.playback_delay_tenths_ms.is_none()
        || !shared.started.is_some_and(|time| time.elapsed() >= SETTLE)
    {
        return Err(io::Error::other(
            "Keep audio playing until the AirPods report their delay.",
        ));
    }
    if super::selection::microphone_busy(
        &state,
        ctx.capture_active.load(Ordering::Acquire),
        ctx.mic_on.load(Ordering::Acquire),
    ) {
        return Err(io::Error::other(
            "Stop the microphone before a buffer trial.",
        ));
    }
    shared.automatic_disabled = true;
    shared.queue(Request {
        target,
        restore,
        lifetime: Lifetime::Trial,
        refill: false,
        adaptive: false,
    });
    state.playback_buffer_target_ms = Some(target);
    state.playback_buffer_error = None;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn automatic() -> Request {
        Request {
            target: DEFAULT_GAME_TARGET_MS,
            restore: 150,
            lifetime: Lifetime::Playback,
            refill: false,
            adaptive: false,
        }
    }

    fn changed_trial() -> Trial {
        Trial {
            generation: 1,
            live_target: 60,
            adaptive: None,
            proposed: None,
            request: Request {
                target: 60,
                restore: 150,
                lifetime: Lifetime::Trial,
                refill: false,
                adaptive: false,
            },
            phase: Phase::Holding {
                serial: 1,
                settled_at: Instant::now(),
            },
            step: Step::Target,
            control_changed: true,
            clock_changed: true,
            media_uncertain: false,
            last_live_refill: None,
            clean_span: None,
            deadline: Instant::now() + TRANSITION,
            hold_until: Some(Instant::now() + TRIAL),
            quiet_until: Instant::now(),
        }
    }

    #[test]
    fn fractional_control_requires_a_settled_nonadaptive_15_ms_game_hold() {
        let now = Instant::now();
        let mut trial = Trial::new(Request { target: 15, ..automatic() }, 17, now);
        trial.control_changed = true;
        trial.complete_step(now, 10);
        assert!(!trial.fractional_hold(17, now));
        let settled = now + SETTLE;
        assert!(trial.fractional_hold(17, settled));
        assert!(!trial.fractional_hold(18, settled));
        trial.adaptive = Some(Adaptive::default());
        assert!(!trial.fractional_hold(17, settled));
        trial.adaptive = None;
        trial.live_target = 30;
        assert!(!trial.fractional_hold(17, settled));
        trial.live_target = 15;
        trial.clock_changed = true;
        assert!(!trial.fractional_hold(17, settled));
        trial.clock_changed = false;
        trial.request.lifetime = Lifetime::Trial;
        assert!(!trial.fractional_hold(17, settled));
        trial.request.lifetime = Lifetime::Playback;
        trial.step = Step::Refill;
        assert!(!trial.fractional_hold(17, settled));
    }

    #[test]
    fn cleanup_restores_control_even_when_clock_cancel_fails() {
        let mut trial = changed_trial();
        let events = std::cell::RefCell::new(Vec::new());
        assert!(cleanup_changes(
            &mut trial,
            || {
                events.borrow_mut().push(10);
                Err(io::Error::other("clock failed"))
            },
            |restore| {
                events.borrow_mut().push(restore);
                Ok(())
            },
        )
        .is_err());
        assert_eq!(*events.borrow(), [10, 150]);
        assert!(trial.clock_changed);
        assert!(!trial.control_changed);
        assert!(cleanup_changes(&mut trial, || Ok(()), |_| panic!("already restored")).is_ok());
        assert!(!trial.clock_changed);
    }

    #[test]
    fn cleanup_retains_failed_control_for_fallback_and_skips_unapplied_changes() {
        let mut trial = changed_trial();
        assert!(cleanup_changes(
            &mut trial,
            || Ok(()),
            |_| Err(io::Error::other("send failed"))
        )
        .is_err());
        assert!(!trial.clock_changed);
        assert!(trial.control_changed);
        assert!(cleanup_changes(
            &mut trial,
            || panic!("clock already nominal"),
            |value| {
                assert_eq!(value, 150);
                Ok(())
            }
        )
        .is_ok());
        assert!(cleanup_changes(
            &mut trial,
            || panic!("no clock change"),
            |_| panic!("no control change")
        )
        .is_ok());
    }

    #[test]
    fn trials_require_an_explicit_higher_restore_value() {
        assert_eq!(validate(60, Some(500)).unwrap(), 500);
        assert_eq!(validate(15, Some(150)).unwrap(), 150);
        assert_eq!(validate(30, Some(150)).unwrap(), 150);
        assert_eq!(validate(140, Some(150)).unwrap(), 150);
        for (target, restore) in [
            (60, None),
            (14, Some(150)),
            (30, None),
            (61, Some(150)),
            (60, Some(60)),
            (140, Some(100)),
            (60, Some(65535)),
        ] {
            assert!(validate(target, restore).is_err());
        }
        assert_eq!(
            aap::device_control_command(0x0B, 500),
            [4, 0, 4, 0, 9, 0, 11, 0xF4, 1, 0, 0]
        );
    }

    #[test]
    fn short_trials_keep_the_transport_floor_and_never_slow_a_full_receiver() {
        for target in [15, 30] {
            let request = Request {
                target,
                lifetime: Lifetime::Trial,
                ..automatic()
            };
            assert_eq!(request.flush_ms(), 60);
            assert_eq!(adjustment(target * 10, target), (10, 0));
            assert_eq!(adjustment(1490, target), (10, 0));
            assert_eq!(adjustment(target * 10 - 50, target), (9, 5));
            assert_eq!(
                adjustment(target * 10, request.restore),
                (9, u32::from(150 - target))
            );
        }
        assert_eq!(automatic().flush_ms(), 60);
        let mut existing = automatic();
        existing.target = 120;
        assert_eq!(existing.flush_ms(), 120);
    }

    #[test]
    fn game_hold_only_recovers_after_the_target_and_clock_have_settled() {
        let now = Instant::now();
        let settled = now + SETTLE;
        let mut trial = Trial::new(automatic(), 7, now);
        trial.control_changed = true;
        trial.complete_step(now, 1);
        assert!(!trial.settled_game_hold(7, now));
        assert!(trial.settled_game_hold(7, settled));
        assert!(!trial.settled_game_hold(8, settled));
        trial.clock_changed = true;
        assert!(!trial.settled_game_hold(7, settled));
        trial.clock_changed = false;
        trial.media_uncertain = true;
        assert!(!trial.settled_game_hold(7, settled));
        trial.media_uncertain = false;
        trial.request.lifetime = Lifetime::Trial;
        assert!(!trial.settled_game_hold(7, settled));
        trial.request.lifetime = Lifetime::Playback;
        trial.step = Step::Restore;
        assert!(!trial.settled_game_hold(7, settled));
    }

    #[test]
    fn zero_during_settling_can_trigger_one_refill_at_the_deadline() {
        let now = Instant::now();
        let settled = now + SETTLE;
        let request = Request {
            target: 15,
            ..automatic()
        };
        let mut trial = Trial::new(request, 7, now);
        trial.control_changed = true;
        trial.complete_step(now, u64::MAX);
        assert!(!trial.refill_due(settled - Duration::from_millis(1), 0, Some(0), false));
        assert!(trial.refill_due(settled, 0, Some(0), false));
        trial.begin_live_refill(settled);
        assert!(!trial.refill_due(settled, 0, Some(0), false));
        trial.complete_step(settled, 1);
        trial.complete_step(settled + SETTLE, 2);
        assert!(!trial.refill_due(settled + SETTLE * 2, 3, Some(0), true));
    }

    #[test]
    fn live_refill_retries_contention_but_restores_for_capture_or_clock_changes() {
        let preference = Mutex::new(());
        let poll = preference.lock().unwrap();
        assert_eq!(refill_gate(&preference, 0, || panic!("busy")), RefillGate::Retry);
        drop(poll);
        let mut state = ntpods_ipc::Snapshot::default();
        let check = |state: &ntpods_ipc::Snapshot| {
            refill_gate(&preference, 0, || !super::super::selection::microphone_busy(state, false, false))
        };
        assert_eq!(check(&state), RefillGate::Ready);
        state.mic_capture_active = true;
        assert_eq!(check(&state), RefillGate::Restore);
        for phase in [1, 2] {
            assert_eq!(refill_gate(&preference, phase, || true), RefillGate::Restore);
        }
    }

    #[test]
    fn another_short_refill_needs_clean_media_cooldown_and_new_evidence() {
        for target in [15, 30] {
            check_refill_cooldown(target);
        }
    }

    fn check_refill_cooldown(target: u16) {
        let now = Instant::now();
        let mut trial = Trial::new(Request { target, ..automatic() }, 7, now);
        trial.begin_live_refill(now);
        trial.step = Step::Target;
        trial.complete_step(now, 10);
        let at = |ms| now + Duration::from_millis(ms);
        for n in 100..=3300 { trial.observe_recovery(at(n*10)); }
        assert!(!trial.refill_due(at(33000), 11, Some(0), false));
        // Idle wall time and then a late packet both break the clean run.
        for n in 5000..=7000 { trial.observe_recovery(at(n*10)); }
        assert!(!trial.refill_due(at(70000), 11, Some(0), false));
        for n in 7003..=10003 { trial.observe_recovery(at(n*10)); }
        assert!(!trial.refill_due(at(100030), 11, Some(0), false));
        assert!(trial.refill_due(at(100040), 12, Some(0), false));
    }

    #[test]
    fn a_newer_delay_during_settling_supersedes_a_zero() {
        let now = Instant::now();
        let settled = now + SETTLE;
        let mut trial = Trial::new(automatic(), 7, now);
        trial.control_changed = true;
        trial.complete_step(now, 1);
        assert!(!trial.refill_due(now, 2, Some(0), false));
        assert!(!trial.refill_due(settled, 3, Some(5), false));
        assert!(trial.refill_due(settled, 4, Some(0), false));
    }

    #[test]
    fn same_channel_restart_requires_another_settling_period() {
        let mut shared = Shared::default();
        let now = Instant::now();
        shared.started(now);
        let restart = now + SETTLE;
        assert!(shared.can_restart(restart));
        shared.started(restart);
        assert!(!shared.can_restart(restart));
        assert!(!shared.can_automate(restart, false));
        assert!(shared.can_restart(restart + SETTLE));
        assert!(shared.can_automate(restart + SETTLE, false));
    }

    #[test]
    fn restart_requires_a_settled_stream_without_pending_control_or_microphone_work() {
        let now = Instant::now();
        let mut shared = Shared {
            started: Some(now),
            ..Default::default()
        };
        assert!(!shared.can_restart(now));
        let settled = now + SETTLE;
        assert!(shared.can_restart(settled));
        shared.automatic_holds = 1;
        assert!(!shared.can_restart(settled));
        shared.automatic_holds = 0;
        shared.queue(automatic());
        assert!(!shared.can_restart(settled));
        shared.pending.take();
        assert!(!shared.can_restart(settled));
        shared.busy = false;
        shared.closing = true;
        assert!(!shared.can_restart(settled));
        let trial = Trial::new(automatic(), u32::MAX, now);
        assert!(trial.check_generation(u32::MAX).is_ok());
        assert!(trial.check_generation(0).is_err());
    }

    #[test]
    fn game_30_clock_uses_whole_milliseconds_and_a_bounded_finite_budget() {
        for (report, interval, drift) in [
            (190, 9, 1), (200, 9, 10), (299, 9, 1), (300, 10, 0), (309, 10, 0),
            (310, 11, 1), (409, 11, 10), (410, 11, 1), (600, 11, 20),
            (1400, 11, 100), (1500, 11, 110), (5309, 11, 490),
        ] {
            assert!(plausible_report(report, 30));
            assert_eq!(finite_adjustment(report, 30), (interval, drift));
        }
        for invalid in [0, 5310, u16::MAX] {
            assert!(!plausible_report(invalid, 30));
        }
        let wait = ReportWait { serial: 5, deadline: Instant::now() };
        assert_eq!(wait.report(6, Some(600), 30, wait.deadline).unwrap(), Some(600));
    }

    #[test]
    fn apple_adjustment_preserves_direction_rounding_and_restore_exception() {
        assert_eq!(adjustment(280, 60), (9, 22));
        assert_eq!(adjustment(900, 150), (9, 60));
        assert_eq!(adjustment(1500, 60), (11, 80));
        assert_eq!(adjustment(1499, 100), (11, 39));
        assert_eq!(adjustment(600, 150), (9, 90));
        assert_eq!(adjustment(1500, 150), (10, 0));
        assert_eq!(adjustment(1100, 100), (11, 10));
        assert_eq!(adjustment(1110, 100), (11, 1));
        assert_eq!(adjustment(1500, 300), (9, 140));
    }

    #[test]
    fn identical_numeric_report_is_fresh_only_with_a_new_serial() {
        let now = Instant::now();
        let wait = ReportWait {
            serial: 7,
            deadline: now + REPORT_WAIT,
        };
        assert_eq!(wait.report(7, Some(1500), 60, now).unwrap(), None);
        assert_eq!(wait.report(8, Some(1500), 60, now).unwrap(), Some(1500));
        assert_eq!(wait.report(8, None, 60, now).unwrap(), None);
        assert!(wait
            .report(
                8,
                Some(1500),
                60,
                now + REPORT_WAIT + Duration::from_millis(1)
            )
            .is_err());
        let wrapped = ReportWait {
            serial: u64::MAX,
            deadline: now + REPORT_WAIT,
        };
        assert_eq!(wrapped.report(0, Some(1500), 60, now).unwrap(), Some(1500));
    }

    #[test]
    fn invalid_reports_do_not_start_clock_work_or_extend_the_deadline() {
        let now = Instant::now();
        let wait = ReportWait {
            serial: 7,
            deadline: now + REPORT_WAIT,
        };
        assert_eq!(wait.report(8, Some(0), 60, now).unwrap(), None);
        assert_eq!(
            wait.report(9, Some(0), 60, now + REPORT_WAIT).unwrap(),
            None
        );
        assert!(wait
            .report(
                10,
                Some(0),
                60,
                now + REPORT_WAIT + Duration::from_millis(1)
            )
            .is_err());
        assert_eq!(wait.report(9, Some(1490), 60, now).unwrap(), Some(1490));
        for target in [15, 30, 60, 150, 500] {
            for delay in [0, u16::MAX] {
                assert_eq!(wait.report(8, Some(delay), target, now).unwrap(), None);
            }
        }
        assert_eq!(wait.report(8, Some(6510), 150, now).unwrap(), None);
        assert_eq!(wait.report(8, Some(6509), 150, now).unwrap(), Some(6509));
    }

    #[test]
    fn external_stop_releases_gate_while_owner_acknowledges() {
        let active = Arc::new(Active::new(1, 2));
        active.shared.lock().unwrap().busy = true;
        let owner = active.clone();
        let worker = std::thread::spawn(move || loop {
            let mut shared = owner.shared.lock().unwrap();
            if shared.closing {
                assert!(shared.cancel);
                shared.busy = false;
                owner.changed.notify_all();
                break;
            }
            drop(shared);
            std::thread::yield_now();
        });
        assert!(stop_active(&active, Duration::from_secs(2)).is_ok());
        worker.join().unwrap();
        assert!(active.shared.lock().unwrap().closing);
    }

    #[test]
    fn failed_or_unacknowledged_cleanup_cannot_report_success() {
        let active = Active::new(1, 2);
        active.shared.lock().unwrap().busy = true;
        assert!(stop_active(&active, Duration::ZERO).is_err());
        let mut shared = active.shared.lock().unwrap();
        assert!(shared.closing && shared.cancel && shared.restore_failed);
        shared.busy = false;
        drop(shared);
        assert!(stop_active(&active, Duration::ZERO).is_err());
    }

    #[test]
    fn saved_targets_refill_short_starting_delays_and_keep_the_normal_restore() {
        let mut state = ntpods_ipc::Snapshot {
            model: "A3063".into(),
            connected: true,
            playback_native_driver: true,
            playback_state: "ready".into(),
            playback_game_mode: Some(true),
            ..Default::default()
        };
        for target in [15, 30, 60] {
            state.playback_game_target_ms = Some(target);
            let request = |ms| automatic_request(&state, Some(true), true, true, Some(ms * 10), false);
            assert!(request(target).unwrap().refill);
            assert!(request(15).unwrap().refill);
            assert!(!request(61).unwrap().refill);
            assert!(request(630).is_none());
            let next = request(target + 1).unwrap();
            assert_eq!((next.target, next.restore, next.flush_ms()), (target, 150, 60));
            assert!(next.lifetime == Lifetime::Playback);
        }
        state.playback_game_target_ms = Some(16);
        assert!(automatic_request(&state, Some(true), true, true, Some(1490), false).is_none());
    }

    #[test]
    fn fixed_game_30_timeout_preserves_zero_report_resume_only_after_a_valid_hold() {
        let state = ntpods_ipc::Snapshot {
            model: "A3064".into(),
            connected: true,
            playback_native_driver: true,
            playback_state: "ready".into(),
            playback_game_mode: Some(true),
            playback_game_target_ms: Some(30),
            playback_game_adaptive: Some(false),
            ..Default::default()
        };
        let request = |delay, held| automatic_request(&state, Some(true), true, true, Some(delay), held);
        let start = Instant::now();
        let wait = ReportWait { serial: 4, deadline: start + REPORT_WAIT };
        let now = wait.deadline + Duration::from_millis(1);
        let mut held = false;
        let mut trial = Trial::new(request(1500, held).unwrap(), 7, start);
        trial.control_changed = true;
        trial.phase = Phase::AwaitReport(wait);
        assert!(request(0, held).is_none());
        assert!(trial.hold_without_report(8, now, wait, &mut held).is_err());
        assert!(!held);
        assert!(matches!(trial.phase, Phase::AwaitReport(_)));
        trial.hold_without_report(7, now, wait, &mut held).unwrap();
        assert!(trial.settled_game_hold(7, now + SETTLE));
        assert_eq!(request(0, held).unwrap().target, 30);
        assert!(!trial.refill_due(now, 5, Some(0), false));
        assert!(trial.refill_due(now + SETTLE, 5, Some(0), false));
    }

    #[test]
    fn automatic_policy_requires_a_known_model_and_streaming_delay() {
        let mut state = ntpods_ipc::Snapshot {
            model: "A3064".into(),
            connected: true,
            playback_native_driver: true,
            playback_state: "ready".into(),
            playback_game_mode: Some(true),
            ..Default::default()
        };
        let request = automatic_request(&state, None, false, true, Some(1490), false).unwrap();
        assert_eq!((request.target, request.restore), (60, 150));
        assert!(request.lifetime == Lifetime::Playback);
        for preference in [Some(false), None] {
            state.playback_game_mode = preference;
            assert!(automatic_request(&state, Some(true), true, true, Some(1490), true).is_none());
        }
        state.playback_game_mode = Some(true);
        for report in [None, Some(0), Some(u16::MAX)] {
            assert!(automatic_request(&state, None, false, true, report, false).is_none());
        }
        assert!(automatic_request(&state, None, false, true, Some(0), true).is_some());
        assert!(automatic_request(&state, None, false, true, None, true).is_none());
        for report in [280, 599, 600] {
            assert!(automatic_request(&state, None, false, true, Some(report), true).unwrap().refill);
        }
        for report in [601, 900, 1200, 1500] {
            assert!(automatic_request(&state, None, false, true, Some(report), false).is_some());
        }
        assert!(automatic_request(&state, None, false, false, Some(1490), true).is_none());
        for model in ["", "unknown", "A2084", "A3048", "A3055", "A2096"] {
            state.model = model.into();
            assert!(automatic_request(&state, None, false, true, Some(1490), true).is_none());
        }
        for model in ["A3063", "a3064", " A3065 "] {
            state.model = model.into();
            assert!(automatic_request(&state, None, false, true, Some(1490), false).is_some());
        }
        state.model = "A3048".into();
        assert!(automatic_request(&state, Some(true), true, true, Some(900), false).is_some());
        assert!(automatic_request(&state, Some(true), false, true, Some(900), false).is_none());
        assert!(automatic_request(&state, None, true, true, Some(900), false).is_none());
        state.model = "A3064".into();
        assert!(automatic_request(&state, Some(false), true, true, Some(900), false).is_none());
        assert!(automatic_request(&state, Some(false), false, true, Some(900), false).is_none());
        state.connected = false;
        assert!(automatic_request(&state, None, false, true, Some(1490), true).is_none());
        state.connected = true;
        state.link_stale = true;
        assert!(automatic_request(&state, None, false, true, Some(150), false).is_none());
        state.link_stale = false;
        state.playback_native_driver = false;
        assert!(automatic_request(&state, None, false, true, Some(1490), true).is_none());
        state.playback_native_driver = true;
        state.playback_state = "starting".into();
        assert!(automatic_request(&state, None, false, true, Some(1490), true).is_none());
    }

    #[test]
    fn sustained_hold_has_no_timer_but_every_transition_is_bounded() {
        let now = Instant::now();
        let mut sustained = Trial::new(automatic(), 1, now);
        assert!(sustained.check_deadline(now + TRANSITION).is_err());
        sustained.complete_step(now, 1);
        let later = now + Duration::from_secs(3600);
        assert!(sustained.check_deadline(later).is_ok());
        assert!(!sustained.expired(later));
        sustained.step = Step::Restore;
        sustained.phase = Phase::RestoreSend;
        sustained.deadline = later + TRANSITION;
        assert!(sustained.check_deadline(later).is_ok());
        assert!(sustained.check_deadline(later + TRANSITION).is_err());
        let mut manual = Trial::new(
            Request {
                lifetime: Lifetime::Trial,
                ..automatic()
            },
            1,
            now,
        );
        manual.complete_step(now, 1);
        assert!(!manual.expired(now + TRIAL - Duration::from_millis(1)));
        assert!(manual.expired(now + TRIAL));
    }

    #[test]
    fn automatic_setup_can_precede_audio_without_bypassing_session_guards() {
        let now = Instant::now();
        let mut shared = Shared::default();
        assert!(!shared.can_automate(now, false));
        assert!(shared.can_automate(now, true));
        shared.queue(automatic());
        assert!(!shared.can_automate(now, true));
        shared.started = Some(now);
        assert!(!shared.can_automate(now + SETTLE, false));
        shared.busy = false;
        assert!(!shared.can_automate(now, true));
        assert!(shared.can_automate(now + SETTLE, false));
        // A pause clears started; resuming prepares again before sending audio.
        shared.started = None;
        assert!(shared.can_automate(now, true));
        for blocked in [
            Shared {
                closing: true,
                ..Default::default()
            },
            Shared {
                owner_done: true,
                ..Default::default()
            },
            Shared {
                restore_failed: true,
                ..Default::default()
            },
            Shared {
                automatic_disabled: true,
                ..Default::default()
            },
            Shared {
                automatic_holds: 1,
                ..Default::default()
            },
        ] {
            assert!(!blocked.can_automate(now, true));
        }
    }

    #[test]
    fn automatic_work_reapplies_after_stop_but_not_after_failure() {
        let now = Instant::now();
        let mut shared = Shared::default();
        assert!(!shared.can_automate(now, false));
        shared.started = Some(now);
        assert!(!shared.can_automate(now + SETTLE - Duration::from_millis(1), false));
        assert!(shared.can_automate(now + SETTLE, false));
        shared.queue(automatic());
        assert!(!shared.can_automate(now + SETTLE, false));
        shared.busy = false;
        shared.started = None;
        assert!(!shared.can_automate(now + SETTLE, false));
        shared.started = Some(now + SETTLE);
        assert!(shared.can_automate(now + SETTLE * 2, false));
        shared.automatic_disabled = true;
        assert!(!shared.can_automate(now + Duration::from_secs(3600), false));
        let fresh = Shared {
            started: Some(now),
            ..Default::default()
        };
        assert!(fresh.can_automate(now + SETTLE, false));
    }

    #[test]
    fn automatic_pause_waits_for_restore_and_holds_off_reapply() {
        let active = Arc::new(Active::new(1, 2));
        {
            let mut shared = active.shared.lock().unwrap();
            shared.started = Some(Instant::now() - SETTLE);
            shared.queue(automatic());
        }
        let pause = begin_pause(active.clone()).unwrap();
        assert!(pause.is_pending());
        assert!(active.shared.lock().unwrap().cancel);
        let owner = active.clone();
        let worker = std::thread::spawn(move || loop {
            let mut shared = owner.shared.lock().unwrap();
            if shared.cancel {
                assert!(!shared.closing);
                assert_eq!(shared.automatic_holds, 1);
                shared.busy = false;
                shared.automatic = false;
                owner.changed.notify_all();
                break;
            }
            drop(shared);
            std::thread::yield_now();
        });
        pause.wait_for(Duration::from_secs(2)).unwrap();
        worker.join().unwrap();
        assert!(!pause.is_pending());
        assert!(!active
            .shared
            .lock()
            .unwrap()
            .can_automate(Instant::now(), false));
        let nested = begin_pause(active.clone()).unwrap();
        assert!(!nested.is_pending());
        nested.wait_for(Duration::ZERO).unwrap();
        drop(pause);
        assert!(!active
            .shared
            .lock()
            .unwrap()
            .can_automate(Instant::now(), false));
        drop(nested);
        assert!(active
            .shared
            .lock()
            .unwrap()
            .can_automate(Instant::now(), false));
    }

    #[test]
    fn automatic_pause_failure_does_not_clear_the_restore_guard() {
        let active = Arc::new(Active::new(1, 2));
        active.shared.lock().unwrap().queue(automatic());
        let pause = begin_pause(active.clone()).unwrap();
        assert!(pause.wait_for(Duration::ZERO).is_err());
        let mut shared = active.shared.lock().unwrap();
        assert!(shared.busy && shared.restore_failed && shared.automatic_disabled);
        assert_eq!(shared.automatic_holds, 1);
        shared.busy = false;
        shared.automatic = false;
        drop(shared);
        assert!(pause.wait_for(Duration::ZERO).is_err());
        drop(pause);
        assert_eq!(active.shared.lock().unwrap().automatic_holds, 0);
        assert!(begin_pause(active).is_err());
    }

    #[test]
    fn automatic_pause_leaves_explicit_trials_under_their_existing_guard() {
        let active = Arc::new(Active::new(1, 2));
        active.shared.lock().unwrap().queue(Request {
            lifetime: Lifetime::Trial,
            ..automatic()
        });
        let pause = begin_pause(active.clone()).unwrap();
        assert!(!pause.is_pending());
        pause.wait_for(Duration::ZERO).unwrap();
        let shared = active.shared.lock().unwrap();
        assert!(shared.busy && !shared.cancel && !shared.automatic);
        drop(shared);
        drop(pause);
    }

    #[test]
    fn automatic_pause_cannot_apply_to_a_closed_stream() {
        let active = Arc::new(Active::new(1, 2));
        let pause = begin_pause(active.clone()).unwrap();
        assert!(pause.is_current());
        active.shared.lock().unwrap().closing = true;
        assert!(!pause.is_current());
        let mut shared = active.shared.lock().unwrap();
        shared.closing = false;
        shared.owner_done = true;
        drop(shared);
        assert!(!pause.is_current());
    }
}
