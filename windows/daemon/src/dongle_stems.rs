//! Triple presses belong to the selected pair, its control session and one Windows mapping.
use super::*;
use crate::dongle_protocol::spec::{
    setting::{conversation_awareness as ca, hold_actions},
    stem_shortcuts as wire, stem_shortcuts_status as status,
};
use status::bud;

const POLL: Duration = Duration::from_millis(250);
const TIMEOUT: Duration = Duration::from_millis(150);
const RETIRED: &str = "The triple press is no longer current.";
type Request = [u8; wire::REQUEST_SIZE];

fn request(action: u8, session: u32, owner: u32, ack: u32) -> Request {
    let mut bytes = [0; wire::REQUEST_SIZE];
    bytes[wire::FEATURE_OFFSET] = feature::STEM_SHORTCUTS;
    bytes[wire::ACTION_OFFSET] = action;
    for (offset, value) in [
        (wire::CONTROL_SESSION_OFFSET, session),
        (wire::OWNER_OFFSET, owner),
        (wire::ACK_OFFSET, ack),
    ] {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    bytes
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Press {
    sequence: u32,
    bud: u8,
    age: u16,
}

fn decode(bytes: &[u8], owner: u32) -> Option<(u32, u8, Option<Press>)> {
    use status::*;
    if bytes.len() != SIZE || bytes[VERSION_OFFSET] != VERSION {
        return None;
    }
    let word = |i| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    let session = word(CONTROL_SESSION_OFFSET);
    let flags = bytes[FLAGS_OFFSET];
    let sequence = word(SEQUENCE_OFFSET);
    let age = u16::from_le_bytes(bytes[AGE_MS_OFFSET..].try_into().unwrap());
    if session == 0 || word(OWNER_OFFSET) != owner || flags & flag::UNDEFINED_BITS != 0 {
        return None;
    }
    let ready = flag::SUPPORTED | flag::ELIGIBLE | flag::LEASED;
    if (flags & flag::ELIGIBLE != 0 && flags & flag::SUPPORTED == 0)
        || (owner == 0 && flags & (flag::LEASED | flag::MASK_SENT) != 0)
        || (owner != 0 && flags & ready != ready)
    {
        return None;
    }
    let press = match (bytes[EVENT_OFFSET], bytes[BUD_OFFSET]) {
        (event::NONE, bud::NONE) if sequence == 0 && age == 0 => None,
        (event::TRIPLE_PRESS, bud @ (bud::LEFT | bud::RIGHT))
            if flags & flag::MASK_SENT != 0 && sequence != 0 && u32::from(age) < MAX_AGE_MS =>
        {
            Some(Press { sequence, bud, age })
        }
        _ => return None,
    };
    Some((session, flags, press))
}

fn supported_model(model: &str) -> Option<&'static device_models::Profile> {
    device_models::find(model).filter(|p| {
        p.controls.contains(&hold_actions::ID) && (p.hearing_aid || p.controls.contains(&ca::ID))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shortcut {
    Previous,
    Hearing,
    Conversation,
}

impl Shortcut {
    fn ready(self, h: &DongleHealthState) -> bool {
        let Some(model) = supported_model(&h.model) else {
            return false;
        };
        if !h.stem_shortcuts_available || !h.available {
            return false;
        }
        match self {
            Self::Previous => true,
            // Enabling needs both PME flags and the assistance gate. Preserve the
            // existing Off path when a known active mode needs recovery.
            Self::Hearing => {
                model.hearing_aid
                    && h.hearing_aid_enrolled == Some(true)
                    && (h.hearing_aid_requested.is_some()
                        || h.hearing_aid_enabled == Some(true)
                        || (h.hearing_aid_enabled == Some(false) && h.media_assist_enabled.is_some()))
            }
            Self::Conversation => {
                model.controls.contains(&ca::ID)
                    && !h.device_controls_pending.contains_key(&ca::ID)
                    && matches!(h.device_controls.get(&ca::ID), Some(&ca::ON | &ca::OFF))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StemAssignments([Shortcut; 2]);

impl StemAssignments {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        use Shortcut::*;
        Some(Self(match value {
            "native" => [Previous, Previous],
            "hearing_aid_left" => [Hearing, Conversation],
            "hearing_aid_right" => [Conversation, Hearing],
            "previous_hearing" => [Previous, Hearing],
            "previous_conversation" => [Previous, Conversation],
            "hearing_previous" => [Hearing, Previous],
            "conversation_previous" => [Conversation, Previous],
            "hearing_hearing" => [Hearing, Hearing],
            "conversation_conversation" => [Conversation, Conversation],
            _ => return None,
        }))
    }

    fn native(self) -> bool {
        self.0 == [Shortcut::Previous; 2]
    }

    fn idle(d: &DongleState) -> bool {
        d.connected
            && d.controls_ready
            && !d.pending
            && !d.microphone_active
            && !d.health.hearing_aid_pending
            && !d.health.device_settings_pending
    }

    pub(crate) fn can_enable(self, d: &DongleState) -> bool {
        self.native() || (Self::idle(d) && self.0.into_iter().all(|s| s.ready(&d.health)))
    }

    fn can_poll(self, d: &DongleState) -> bool {
        // Previous Track works natively. Only take over both stems for a usable custom action.
        Self::idle(d)
            && self
                .0
                .into_iter()
                .any(|s| s != Shortcut::Previous && s.ready(&d.health))
    }

    fn side(self, bud: u8) -> Shortcut {
        self.0[usize::from(bud == bud::RIGHT)]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Binding {
    revision: u64,
    assignments: StemAssignments,
}
fn binding(ctx: &Ctx, d: &DongleState) -> Option<Binding> {
    let address = u64::from_str_radix(d.paired_device_id.as_ref()?, 16).ok()?;
    if address == 0 || address >= 0xffff_ffff_ffff {
        return None;
    }
    let preferences = ctx.companion_preferences.lock().unwrap();
    let choice = preferences.get(address, "stem_shortcuts")?;
    let assignments = StemAssignments::parse(choice.value.as_str()?)?;
    (choice.origin == "pc" && !assignments.native()).then_some(Binding {
        revision: u64::from_str_radix(&choice.rev, 16).ok()?,
        assignments,
    })
}

#[derive(Clone, Copy)]
pub(super) struct Lease {
    target: Target,
    binding: Binding,
    session: u32,
    owner: u32,
    ack: u32,
}

impl Lease {
    fn new(target: Target, binding: Binding, session: u32) -> Option<Self> {
        Some(Self {
            target,
            binding,
            session,
            owner: lease_owner()?,
            ack: 0,
        })
    }
    fn response(self, bytes: &[u8]) -> Option<Option<Press>> {
        let (session, _, press) = decode(bytes, self.owner)?;
        (session == self.session).then_some(press)
    }
}

// The USB worker also releases this lease at shutdown and before selecting another board.
pub(crate) fn take_stem_stop(ctx: &Ctx, d: &DongleState) -> Option<Request> {
    let lease = ctx.dongle_health.stem_lease.lock().unwrap().take()?;
    lease
        .target
        .matches(d)
        .then(|| request(wire::action::STOP, lease.session, lease.owner, 0))
}

fn route_clear(state: &Snapshot, target: Target) -> bool {
    let d = &state.dongle;
    !state.connected
        && target.matches(d)
        && d.selected
        && d.connected
        && d.controls_ready
        && !d.pending
        && !d.microphone_active
        && !d.phone_pairing
        && d.health.audio.as_ref().is_some_and(|audio| {
            audio.input != input_ownership::PHONE && !audio.microphone_active && !audio.pending
        })
}

fn route_current(state: &Snapshot, target: Target) -> bool {
    route_clear(state, target) && state.dongle.health.audio_owned == Some(true)
}

#[derive(Clone, Copy)]
pub(crate) struct StemAction {
    lease: Lease,
    bud: u8,
    expires: Instant,
    consumed: bool,
}
impl StemAction {
    pub(crate) fn check(self, ctx: &Ctx) -> Result<(), String> {
        let state = ctx.state.lock().unwrap();
        if route_current(&state, self.lease.target)
            && ctx.dongle.inventory_ready()
            && binding(ctx, &state.dongle) == Some(self.lease.binding)
            && Instant::now() < self.expires
        {
            Ok(())
        } else {
            Err(RETIRED.into())
        }
    }
    fn admit(self, ctx: &Ctx, rpc: &mut Session) -> Result<Self, String> {
        self.check(ctx)?;
        if self.lease.binding.assignments.side(self.bud) != Shortcut::Hearing {
            return Ok(self);
        }
        // Consume this exact, still-fresh event before doing ATT discovery. A profile
        // read can outlive the 1.5 s queue entry. Never extend an unclaimed press.
        let sent = Instant::now();
        let action = Self {
            consumed: true,
            expires: sent + Duration::from_millis(u64::from(status::LEASE_MS)),
            ..self
        };
        let reply = rpc.feature_until(&action.renew(), self.expires.min(sent + TIMEOUT))?;
        self.check(ctx)?;
        action.verify(&reply)?;
        Ok(action)
    }
    pub(crate) fn renew(self) -> Request {
        // Firmware rejects a nonzero ACK if the original lease was lost, even
        // if USB has since regained audio. Repeating it cannot consume a new press.
        let ack = if self.consumed { self.lease.ack } else { 0 };
        request(wire::action::RENEW, self.lease.session, self.lease.owner, ack)
    }
    pub(crate) fn verify(self, bytes: &[u8]) -> Result<(), String> {
        let current = match self.lease.response(bytes) {
            None => false,
            Some(None) => self.consumed,
            Some(Some(press)) if self.consumed => {
                matches!(press.sequence.wrapping_sub(self.lease.ack), 1..=0x7fff_ffff)
            }
            Some(Some(press)) => press.sequence == self.lease.ack && press.bud == self.bud,
        };
        if current {
            Ok(())
        } else {
            Err(RETIRED.into())
        }
    }
    fn previous(self, rpc: &mut Session) -> Result<(), String> {
        // Firmware consumes this exact head and queues Previous in one operation.
        // A lost receipt leaves it retired locally. Never send a second media key.
        let lease = self.lease;
        let bytes = rpc.feature_until(
            &request(wire::action::PREVIOUS, lease.session, lease.owner, lease.ack),
            self.expires.min(Instant::now() + TIMEOUT),
        )?;
        if matches!(decode(&bytes, 0), Some((session, _, None)) if session == lease.session) {
            Ok(())
        } else {
            Err("Previous Track was not confirmed.".into())
        }
    }
    fn command(self, worker: &Worker) -> Option<Command> {
        let h = &worker.health;
        let shortcut = self.lease.binding.assignments.side(self.bud);
        if !shortcut.ready(h) {
            return None;
        }
        match shortcut {
            Shortcut::Previous => None,
            Shortcut::Hearing => Some(Command::SetHearingAidMode {
                request_id: 0,
                on: !h.hearing_aid_requested.or(h.hearing_aid_enabled)?,
            }),
            Shortcut::Conversation => {
                // A silent successful CA write can supply the next value only while the
                // current control session still has a valid device report.
                let current = h
                    .device_controls_requested
                    .get(&ca::ID)
                    .or_else(|| h.device_controls.get(&ca::ID))?;
                let on = match *current {
                    ca::ON => false,
                    ca::OFF => true,
                    _ => return None,
                };
                Some(Command::SetFeature { feature: ca::ID, on })
            }
        }
    }
    pub(super) fn matches(self, worker: &Worker, command: &Command) -> bool {
        match (self.command(worker), command) {
            (
                Some(Command::SetHearingAidMode { on, .. }),
                Command::SetHearingAidMode { on: expected, .. },
            )
            | (
                Some(Command::SetFeature { on, .. }),
                Command::SetFeature {
                    feature: ca::ID,
                    on: expected,
                },
            ) => on == *expected,
            _ => false,
        }
    }
}

impl Worker {
    fn observe_stem_probe(&mut self, result: Result<Vec<u8>, String>, check_route: bool) {
        let (session, flags) = match result {
            Ok(bytes) => match decode(&bytes, 0) {
                Some((session, flags, None)) => (session, flags),
                _ => return,
            },
            Err(error) if error == crate::dongle_rpc::UNSUPPORTED_FEATURE => (0, 0),
            Err(_) => return,
        };
        // A board can implement feature 35 yet report no support for this model.
        // Metadata and connection changes invalidate both kinds of negative answer.
        self.health.stem_shortcuts_available = flags & status::flag::SUPPORTED != 0;
        // A local call can leave PC audio ownership intact while blocking delegation.
        // Keep the saved choices visible, but require a new eligible probe before Renew.
        let eligible = flags & status::flag::ELIGIBLE != 0;
        self.stem_session = (!self.health.stem_shortcuts_available || eligible).then_some(session);
        self.stem_poll = None;
        if check_route && eligible {
            // One fresh feature 20 check still needs to confirm this pair and session.
            self.health.audio_owned = None;
            self.ownership_retry = Some(Instant::now());
        }
    }

    pub(super) fn stop_stems(&mut self, ctx: &Ctx) {
        let d = ctx.state.lock().unwrap().dongle.clone();
        if let Some(stop) = take_stem_stop(ctx, &d) {
            if let Ok(mut rpc) = Session::open(ctx.clone(), d.session, d.generation) {
                let _ = rpc.feature_until(&stop, Instant::now() + TIMEOUT);
            }
        }
    }

    pub(super) fn poll_stems(&mut self, ctx: &Ctx) {
        let now = Instant::now();
        if self.stem_poll.is_some_and(|next| now < next) {
            return;
        }
        self.stem_poll = Some(now + POLL);
        let (d, route) = {
            let state = ctx.state.lock().unwrap();
            (state.dongle.clone(), route_clear(&state, self.target))
        };
        let required = capability::EXPLICIT_ROUTING_HANDOVER
            | capability::TYPED_FEATURES
            | capability::SETTINGS_TRANSPORT
            | capability::SETTINGS_WORKFLOW_LEASE;
        let connected = self.target.matches(&d)
            && d.selected
            && d.connected
            && d.controls_ready
            && d.generation != 0
            && d.pair_token != 0
            && d.capabilities & required == required
            && supported_model(&self.health.model).is_some()
            && ctx.dongle.inventory_ready();
        let choice = if connected && route && !busy(ctx) {
            binding(ctx, &d).filter(|b| b.assignments.can_poll(&d))
        } else {
            None
        };
        let owned = d.health.audio_owned == Some(true);
        let lease = *ctx.dongle_health.stem_lease.lock().unwrap();
        if lease.is_some_and(|l| {
            !owned
                || !l.target.matches(&d)
                || Some(l.binding) != choice
                || self.stem_session != Some(l.session)
        }) {
            self.stop_stems(ctx);
            return;
        }
        if !connected || busy(ctx) || d.pending || d.microphone_active {
            return;
        }
        // A call or handoff can end with both USB and AVDTP still paused. While
        // opted in, probe eligibility without renewing or claiming the route.
        let waiting = self.stem_session.is_none() && self.health.stem_shortcuts_available;
        if waiting && choice.is_none() {
            return;
        }
        if self.stem_session.is_none() || (!owned && choice.is_some()) {
            if self.stem_probe.is_some_and(|next| now < next) {
                return;
            }
            self.stem_probe = Some(now + Duration::from_secs(2));
            let probe = request(wire::action::PROBE, 0, 0, 0);
            let result = Session::open(ctx.clone(), d.session, d.generation)
                .and_then(|mut rpc| rpc.feature_until(&probe, Instant::now() + TIMEOUT));
            self.observe_stem_probe(result, waiting || (!owned && choice.is_some()));
            self.publish(ctx);
            return;
        }
        let (Some(choice), Some(session)) = (choice, self.stem_session) else {
            return;
        };
        if self.ownership_session != Some(session) {
            return;
        }
        let Ok(mut rpc) = Session::open(ctx.clone(), d.session, d.generation) else {
            return;
        };
        let Some(mut lease) = lease.or_else(|| Lease::new(self.target, choice, session)) else {
            return;
        };
        *ctx.dongle_health.stem_lease.lock().unwrap() = Some(lease);
        let renewal = request(wire::action::RENEW, session, lease.owner, lease.ack);
        let sent = Instant::now();
        let Some(press) = rpc
            .feature_until(&renewal, sent + TIMEOUT)
            .ok()
            .and_then(|bytes| lease.response(&bytes))
        else {
            self.stop_stems(ctx);
            // A handoff can precede the next stream edge. Require new evidence
            // from both routing status and the shortcut probe before re-arming.
            self.stem_session = None;
            self.stem_probe = None;
            self.health.audio_owned = None;
            ctx.dongle_health.ownership_due.store(true, Ordering::Release);
            self.publish(ctx);
            return;
        };
        let Some(press) = press else { return };
        if lease.ack != 0 && !matches!(press.sequence.wrapping_sub(lease.ack), 1..=0x7fff_ffff) {
            return;
        }
        // Retire before attempting any work. A lost receipt or a rejected action
        // must never turn a retry into a second toggle.
        lease.ack = press.sequence;
        *ctx.dongle_health.stem_lease.lock().unwrap() = Some(lease);
        let action = StemAction {
            lease,
            bud: press.bud,
            expires: sent + Duration::from_millis(u64::from(status::MAX_AGE_MS - u32::from(press.age))),
            consumed: false,
        };
        let command = action.command(self);
        let shortcut = choice.assignments.side(press.bud);
        if shortcut != Shortcut::Previous && command.is_none() {
            return;
        }
        {
            let state = ctx.state.lock().unwrap();
            if !route_current(&state, self.target)
                || !StemAssignments::idle(&state.dongle)
                || !shortcut.ready(&state.dongle.health)
                || busy(ctx)
                || Instant::now() >= action.expires
            {
                return;
            }
            ctx.dongle_health.busy.store(true, Ordering::Release);
        }
        rpc.stem = Some(action);
        let Some(command) = command else {
            if let Err(error) = action.check(ctx).and_then(|_| action.previous(&mut rpc)) {
                self.health.device_settings_error = Some(error);
            }
            ctx.dongle_health.busy.store(false, Ordering::Release);
            self.publish(ctx);
            return;
        };
        let guard = Guard {
            ctx,
            target: self.target,
            epoch: ctx.dongle_health.epoch.load(Ordering::Acquire),
            deadline: Instant::now() + Duration::from_secs(20),
            local: false,
        };
        pending(&mut self.health, &command, true, None);
        self.publish(ctx);
        let result = action.admit(ctx, &mut rpc).and_then(|accepted| {
            rpc.stem = Some(accepted);
            self.run(&mut rpc, &guard, &command)
        });
        drop(rpc);
        self.finished[feature(&command)] = Some(Instant::now());
        pending(&mut self.health, &command, false, result.err());
        ctx.dongle_health.busy.store(false, Ordering::Release);
        self.publish(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dongle_protocol::golden;

    #[test]
    fn stem_probe_caches_unsupported_models_but_retries_invalid_replies() {
        let mut worker = Worker::default();
        let mut probe = vec![0; status::SIZE];
        probe[status::VERSION_OFFSET] = status::VERSION;
        probe[status::CONTROL_SESSION_OFFSET] = 4;
        probe[status::FLAGS_OFFSET] = status::flag::ELIGIBLE;
        worker.observe_stem_probe(Ok(probe.clone()), true);
        worker.observe_stem_probe(Err("timeout".into()), true);
        assert_eq!(worker.stem_session, None);
        assert!(worker.ownership_retry.is_none());

        probe[status::FLAGS_OFFSET] = 0;
        worker.observe_stem_probe(Ok(probe), true);
        assert_eq!(worker.stem_session, Some(4));
        assert!(!worker.health.stem_shortcuts_available);
        worker.observe_metadata(Some(("A3063".into(), "8A123".into(), String::new())));
        assert_eq!(worker.stem_session, None);
        worker.health.stem_shortcuts_available = true;
        worker.observe_stem_probe(Err(crate::dongle_rpc::UNSUPPORTED_FEATURE.into()), true);
        assert_eq!(worker.stem_session, Some(0));
        assert!(!worker.health.stem_shortcuts_available);
    }

    #[test]
    fn stem_shortcut_wire_accepts_only_classified_events_from_the_armed_owner() {
        let fixtures = golden::fixtures();
        assert!(fixtures["features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|vector| vector["feature"] == "stem_shortcuts"
                && request(wire::action::PREVIOUS, 42, 0x1234_5678, 9).as_slice()
                    == golden::bytes(&vector["payload"])));
        let mut sides = Vec::new();
        for vector in fixtures["layouts"].as_array().unwrap() {
            let bytes = golden::bytes(&vector["hex"]);
            let fields = &vector["fields"];
            let owner = 0x1234_5678;
            match vector["layout"].as_str().unwrap() {
                "stem_shortcuts" => {
                    assert_eq!(request(wire::action::RENEW, 42, owner, 9).as_slice(), bytes)
                }
                "stem_shortcuts_status" => {
                    let (session, flags, press) = decode(&bytes, owner).unwrap();
                    let press = press.unwrap();
                    assert_eq!((session, flags), (42, 15));
                    assert_eq!(press.sequence, fields["sequence"].as_u64().unwrap() as u32);
                    assert_eq!(press.age, fields["age_ms"].as_u64().unwrap() as u16);
                    assert_eq!(press.bud, if fields["bud"] == "left" { 1 } else { 2 });
                    sides.push(press.bud);
                    assert!(decode(&bytes, owner + 1).is_none());
                    assert!(decode(&bytes, 0).is_none());
                    for len in 0..bytes.len() {
                        assert!(decode(&bytes[..len], owner).is_none());
                    }
                    for (offset, bad) in [
                        (0, 0),
                        (1, 0xff),
                        (1, 7),
                        (1, 13),
                        (2, 6),
                        (3, 0),
                        (3, 3),
                        (4, 0),
                        (12, 0),
                        (17, 6),
                    ] {
                        let mut malformed = bytes.clone();
                        malformed[offset] = bad;
                        assert!(decode(&malformed, owner).is_none(), "{offset}={bad}");
                    }
                }
                _ => {}
            }
        }
        sides.sort();
        assert_eq!(sides, [1, 2]);
    }

    #[test]
    fn stem_shortcuts_decode_each_side_and_only_require_the_assigned_settings() {
        use Shortcut::*;
        let mut d = DongleState {
            connected: true,
            controls_ready: true,
            health: DongleHealthState {
                model: "A3063".into(),
                available: true,
                stem_shortcuts_available: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let cases = [
            ("native", Previous, Previous),
            ("previous_hearing", Previous, Hearing),
            ("previous_conversation", Previous, Conversation),
            ("hearing_previous", Hearing, Previous),
            ("hearing_hearing", Hearing, Hearing),
            ("hearing_aid_left", Hearing, Conversation),
            ("conversation_previous", Conversation, Previous),
            ("hearing_aid_right", Conversation, Hearing),
            ("conversation_conversation", Conversation, Conversation),
        ];
        for (value, left, right) in cases {
            let assignments = StemAssignments::parse(value).unwrap();
            assert_eq!(assignments.side(bud::LEFT), left);
            assert_eq!(assignments.side(bud::RIGHT), right);
            assert_eq!(assignments.native(), value == "native");
            for hearing in [false, true] {
                for conversation in [false, true] {
                    d.health.hearing_aid_enrolled = Some(hearing);
                    d.health.hearing_aid_enabled = hearing.then_some(false);
                    d.health.media_assist_enabled = hearing.then_some(false);
                    d.health.device_controls =
                        conversation.then_some((ca::ID, ca::OFF)).into_iter().collect();
                    let available = (hearing || ![left, right].contains(&Hearing))
                        && (conversation || ![left, right].contains(&Conversation));
                    assert_eq!(
                        assignments.can_enable(&d),
                        available,
                        "{value}: {hearing}, {conversation}"
                    );
                    assert_eq!(
                        assignments.can_poll(&d),
                        (hearing && [left, right].contains(&Hearing))
                            || (conversation && [left, right].contains(&Conversation)),
                        "{value}: {hearing}, {conversation}"
                    );
                }
            }
        }
        for invalid in [
            "",
            "previous_previous",
            "conversation_hearing",
            "hearing_conversation",
            "hearing",
        ] {
            assert!(StemAssignments::parse(invalid).is_none());
        }
        d.health.model = "A3454".into();
        let mixed = StemAssignments::parse("previous_conversation").unwrap();
        assert!(supported_model(&d.health.model).is_none());
        assert!(!mixed.can_enable(&d) && !mixed.can_poll(&d));
    }

    #[test]
    fn stem_shortcuts_need_live_reports_and_an_idle_current_pc_route() {
        let mut s = Snapshot::default();
        s.dongle = DongleState {
            session: 8,
            generation: 1,
            pair_token: 7,
            selected: true,
            connected: true,
            controls_ready: true,
            present: true,
            health: DongleHealthState {
                audio_owned: Some(true),
                audio: Some(Default::default()),
                available: true,
                stem_shortcuts_available: true,
                model: "A3063".into(),
                hearing_aid_enrolled: Some(true),
                hearing_aid_enabled: Some(false),
                media_assist_enabled: Some(false),
                device_controls: [(ca::ID, ca::ON)].into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let target = Target::of(&s.dongle);
        let assignments = StemAssignments::parse("hearing_aid_left").unwrap();
        let ready =
            |state: &Snapshot| route_current(state, target) && assignments.can_enable(&state.dongle);
        assert!(ready(&s));
        let invalidate: &[fn(&mut DongleState)] = &[
            |d| d.session += 1,
            |d| d.generation += 1,
            |d| d.pair_token += 1,
            |d| d.microphone_active = true,
            |d| d.pending = true,
            |d| d.ambiguous = true,
            |d| d.phone_pairing = true,
            |d| d.health.audio_owned = Some(false),
            |d| d.health.audio.as_mut().unwrap().input = input_ownership::PHONE,
            |d| d.health.audio.as_mut().unwrap().microphone_active = true,
            |d| d.health.device_settings_pending = true,
            |d| d.health.hearing_aid_pending = true,
            |d| d.health.hearing_aid_enrolled = Some(false),
            |d| d.health.hearing_aid_enabled = None,
            |d| d.health.media_assist_enabled = None,
            |d| d.health.device_controls.clear(),
            |d| d.health.model.clear(),
        ];
        for change in invalidate {
            let mut other = s.clone();
            change(&mut other.dongle);
            assert!(!ready(&other));
        }
        s.dongle.health.hearing_aid_enabled = Some(true);
        s.dongle.health.media_assist_enabled = None;
        assert!(ready(&s));
    }
}
