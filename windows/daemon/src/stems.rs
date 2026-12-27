//! Selective triple presses on the current direct AACP connection.
use crate::{aap, bt, device_models, driver::Driver, hearing, ipc, media, Ctx, Snapshot};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

const CA: u8 = ipc::feature::CONVERSATIONAL_AWARENESS;
const BUTTON_SEND: u8 = 0x05;
const GESTURES: u8 = 0x39;
const TRIPLE: u8 = 4;

fn next_conversation_value(state: &Snapshot) -> Option<u32> {
    crate::device_settings::conversation_awareness(state)
        .map(|enabled| crate::device_settings::toggle_value(CA, !enabled))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Previous,
    Hearing,
    Conversation,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Assignments([Action; 2]);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Preference {
    Automatic,
    Saved(Assignments, u64),
}

impl Preference {
    fn resolve(self, s: &Snapshot, address: u64) -> Option<(Assignments, u64)> {
        if s.device_id.len() != 12 || bt::parse_pairing_address(&s.device_id) != Some(address) {
            return None;
        }
        let (mapping, revision) = match self {
            // A saved revision is always nonzero. An explicit assignment of the
            // same actions must still revoke any press queued under the default.
            Self::Automatic => {
                let left = if device_models::hearing_aid(s) && s.hearing_aid_enrolled == Some(true)
                {
                    Action::Hearing
                } else {
                    Action::Previous
                };
                (Assignments([left, Action::Conversation]), 0)
            }
            Self::Saved(mapping, revision) => (mapping, revision),
        };
        (!mapping.native() && mapping.can_save(s)).then_some((mapping, revision))
    }
}

impl Assignments {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        use Action::*;
        Some(Self(match text {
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
        self.0 == [Action::Previous; 2]
    }

    pub(crate) fn can_save(self, s: &Snapshot) -> bool {
        if self.native() {
            return true;
        }
        // The triple mask is shared. Never take the other bud away while its
        // assigned action is unavailable or awaiting a device report.
        s.connected
            && !s.link_stale
            && !s.dongle.selected
            // An attached board moves preference selection away from the direct pair.
            && !s.dongle.present
            && !s.dongle.ambiguous
            && s.dongle.available_devices.is_empty()
            // Max can report Conversation Awareness but has no paired stem controls.
            && device_models::find(&s.model).is_some_and(|p| p.controls.contains(&0x16))
            && device_models::firmware_major(&s.firmware) > 0
            && !s.mic_capture_active
            && !s.mic_recording
            && !s.mic_uplink_active
            && !s.hearing_aid_pending
            && !s.transparency_pending
            && !s
                .headphone_accommodations
                .as_ref()
                .is_some_and(|v| v.pending)
            && self.0.into_iter().all(|action| match action {
                Action::Previous => true,
                Action::Hearing => {
                    device_models::hearing_aid(s)
                        && s.hearing_aid_enrolled == Some(true)
                        && s.hearing_aid_requested.or(s.hearing_aid_enabled).is_some()
                        && s.media_assist_available
                }
                Action::Conversation => {
                    device_models::control(s, CA, 1)
                        && s.conversational_awareness_pending.is_none()
                        && !s.device_controls_pending.contains_key(&CA)
                        && matches!(s.device_controls.get(&CA), Some(1 | 2))
                }
            })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Binding {
    mapping: Assignments,
    revision: u64,
    request: u64,
    intent: u64,
    session: u64,
    pro3: bool,
}

fn hearing_toggle_ready(
    modes: hearing::ModeState,
    displayed: Option<bool>,
    att_available: bool,
    accommodations_sent: bool,
) -> bool {
    let (Some(enabled), Some(voice), Some(media)) = (
        modes.hearing_enabled,
        modes.pme_voice_enabled,
        modes.pme_media_enabled,
    ) else {
        return false;
    };
    modes.hearing_enrolled == Some(true)
        && displayed == Some(enabled)
        && modes.assist_enabled == Some(enabled || voice || media)
        // Only enabling requires a clean ATT session and confirmed accommodations.
        && (enabled || (att_available && !accommodations_sent))
}

fn binding(ctx: &Ctx, address: u64) -> Option<Binding> {
    if !ctx.connect_requested.load(Ordering::Acquire)
        || !media::audio_owned(ctx)
        || !media::native_media_route(ctx, address)
        || ctx.wants_reconnect.load(Ordering::Acquire)
    {
        return None;
    }
    let preference = ctx
        .companion_preferences
        .lock()
        .unwrap()
        .stem_shortcuts(address)?;
    let state = ctx.state.lock().unwrap();
    let (mapping, revision) = preference.resolve(&state, address)?;
    if !crate::settings_microphone_idle(
        &state,
        ctx.capture_active.load(Ordering::Acquire),
        ctx.mic_on.load(Ordering::Acquire),
        ctx.pipe.status(),
    ) {
        return None;
    }
    if mapping.0.contains(&Action::Hearing)
        && !hearing_toggle_ready(
            hearing::display_mode_state(),
            state.hearing_aid_requested.or(state.hearing_aid_enabled),
            hearing::att_available(),
            ctx.accommodations_edits.lock().unwrap().has_sent(),
        )
    {
        return None;
    }
    let model = device_models::find(&state.model)?;
    Some(Binding {
        mapping,
        revision,
        request: ctx.connect_requested.snapshot(),
        intent: bt::playback_intent(),
        session: hearing::session(),
        pro3: model.models.iter().any(|id| id == "A3063"),
    })
}

fn side(packet: &[u8]) -> Option<usize> {
    match packet {
        [4, 0, 4, 0, 0x19, 0, 7, bud @ (1 | 2)] => Some(usize::from(*bud - 1)),
        _ => None,
    }
}

#[derive(Default)]
struct Mask {
    active: Option<Binding>,
    restore: bool,
    baseline: bool,
    lifetime: Arc<()>,
}

impl Mask {
    fn invalidate(&mut self) {
        if self.active.take().is_some() {
            self.restore = true;
            self.lifetime = Arc::new(());
        }
    }

    fn update(&mut self, next: Option<Binding>, mut send: impl FnMut(&[u8]) -> bool) {
        if self.restore || self.active.is_some() && self.active != next {
            self.invalidate();
            self.restore = !send(&aap::control_command(GESTURES, 0));
            return;
        }
        let Some(binding) = next.filter(|_| self.active.is_none()) else {
            return;
        };
        // Pro 3 Button Send must stay zero. Nonzero would also take over
        // ordinary clicks, holds and swipes. Recheck eligibility next poll.
        if binding.pro3 && !self.baseline {
            self.baseline = send(&aap::control_command(BUTTON_SEND, 0));
            return;
        }
        if send(&aap::control_command(GESTURES, TRIPLE)) {
            self.active = Some(binding);
        } else {
            // A timed-out driver completion need not mean the packet was lost.
            self.restore = true;
        }
    }
}

// A mixed assignment also intercepts Previous on the other bud. Only lease
// it when a unique Windows player on this output accepts that transport key.
// COM discovery can block, so keep it off the AACP receiver.
#[derive(Default)]
struct PlayerCheck {
    pending: Option<Receiver<bool>>,
    started: Option<Instant>,
    ready: Option<Instant>,
}

impl PlayerCheck {
    fn ready(&mut self, address: u64) -> bool {
        if let Some(result) = &self.pending {
            match result.try_recv() {
                Err(TryRecvError::Empty) => (),
                result => {
                    self.pending = None;
                    self.ready = (result == Ok(true)).then(Instant::now);
                }
            }
        }
        if self.pending.is_none()
            && self
                .started
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
        {
            self.started = Some(Instant::now());
            let (send, receive) = mpsc::channel();
            if std::thread::Builder::new()
                .spawn(move || {
                    media::init();
                    let _ = send.send(media::previous_track_available(address));
                })
                .is_ok()
            {
                self.pending = Some(receive);
            }
        }
        self.ready
            .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Primary {
    Unspecified,
    Bud(u8),
    Switching,
}

pub(crate) struct Session {
    address: u64,
    mask: Mask,
    primary: Primary,
    hosts: Vec<u64>,
    checked: Option<Instant>,
    last: [Option<Instant>; 2],
    player: Option<(Binding, PlayerCheck)>,
}

impl Session {
    pub(crate) fn new(address: u64) -> Self {
        Self {
            address,
            mask: Mask::default(),
            primary: Primary::Unspecified,
            hosts: Vec::new(),
            checked: None,
            last: [None; 2],
            player: None,
        }
    }

    pub(crate) fn poll(&mut self, ctx: &Ctx, driver: &Driver) {
        if self.primary == Primary::Switching
            || self
                .checked
                .is_some_and(|t| t.elapsed() < Duration::from_millis(100))
        {
            return;
        }
        self.checked = Some(Instant::now());
        let Ok(_write) = ctx.settings_write.try_lock() else {
            return;
        };
        let mut next = binding(ctx, self.address);
        if let Some(mixed) = next.filter(|b| b.mapping.0.contains(&Action::Previous)) {
            if self.player.as_ref().is_none_or(|(old, _)| *old != mixed) {
                self.player = Some((mixed, PlayerCheck::default()));
            }
            if !self.player.as_mut().unwrap().1.ready(self.address) {
                next = None;
            }
        } else {
            self.player = None;
        }
        self.mask
            .update(next, |packet| driver.send_settings(packet).is_ok());
    }

    pub(crate) fn close(&mut self, driver: &Driver) {
        self.mask
            .update(None, |packet| driver.send_settings(packet).is_ok());
    }

    fn invalidate(&mut self) {
        self.mask.invalidate();
        self.player = None;
        self.checked = None;
    }

    fn observe_route(&mut self, packet: &[u8]) {
        use Primary::*;
        let next = match packet {
            [4, 0, 4, 0, 0x47 | 0x48, 0, ..] => Switching,
            [4, 0, 4, 0, 0x49 | 0x4a, 0, ..] if self.primary == Switching => Unspecified,
            [4, 0, 4, 0, 8, 0, ..] => {
                let Some(aap::accessory::Report::BudRole { primary, .. }) =
                    aap::accessory::parse(packet)
                else {
                    return;
                };
                match primary {
                    1 | 2 => Bud(primary),
                    _ if self.primary != Unspecified => Switching,
                    _ => return,
                }
            }
            [4, 0, 4, 0, 0x2e, 0, ..] => {
                // A new peer can select a different 0x39 mask without taking audio.
                // Flags and list order do not identify a change of hosts.
                if let Some(devices) = aap::parse_connected_devices(packet) {
                    let mut hosts: Vec<_> = devices.into_iter().map(|(id, _)| id).collect();
                    hosts.sort_unstable();
                    if hosts != self.hosts {
                        self.hosts = hosts;
                        self.invalidate();
                    }
                }
                return;
            }
            _ => return,
        };
        // The first role report labels the current primary. A later change can
        // be the only indication that the bud accepting the mask has changed.
        if next != self.primary && (next == Switching || matches!(self.primary, Bud(_))) {
            self.invalidate();
            self.mask.baseline = false;
        }
        self.primary = next;
    }

    pub(crate) fn receive(&mut self, ctx: &Ctx, packet: &[u8]) {
        self.observe_route(packet);
        // A release and reacquisition between polls must revoke queued media
        // commands, even if the same Windows output immediately returns.
        if (self.mask.active.is_some() || self.mask.baseline || self.player.is_some())
            && (aap::parse_audio_ownership(packet).is_some()
                || aap::parse_audio_source(packet).is_some())
            && !media::audio_owned(ctx)
        {
            self.invalidate();
            self.mask.baseline = false;
            return;
        }
        let Some(index) = side(packet) else { return };
        let Some(active) = self.mask.active else {
            return;
        };
        let address = self.address;
        let now = Instant::now();
        if self.last[index].is_some_and(|t| now.duration_since(t) < Duration::from_millis(200))
            || binding(ctx, address) != Some(active)
        {
            return;
        }
        self.last[index] = Some(now);
        let owner = ctx.clone();
        let lifetime = Arc::downgrade(&self.mask.lifetime);
        let current = move || {
            now.elapsed() < Duration::from_secs(1)
                && binding(&owner, address) == Some(active)
                && lifetime.upgrade().is_some()
        };
        match active.mapping.0[index] {
            Action::Previous => {
                media::previous_track(ctx, address, current);
            }
            Action::Conversation => {
                let Some(value) = next_conversation_value(&ctx.state.lock().unwrap()) else {
                    return;
                };
                crate::set_device_control_if(ctx, CA, value, None, || {
                    current() && next_conversation_value(&ctx.state.lock().unwrap()) == Some(value)
                });
            }
            Action::Hearing => {
                let Some(enabled) = hearing::display_mode_state().hearing_enabled else {
                    return;
                };
                let request = crate::HearingRequest {
                    request_id: 0,
                    on: !enabled,
                    mode: Some(hearing::Mode::HearingAid),
                    expected: None,
                    settings: None,
                    expected_boost_request: None,
                };
                crate::hearing_request_if(ctx, Some(request), || {
                    current() && hearing::display_mode_state().hearing_enabled == Some(enabled)
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> Binding {
        Binding {
            mapping: Assignments::parse("hearing_aid_left").unwrap(),
            revision: 3,
            request: 1,
            intent: 7,
            session: 8,
            pro3: true,
        }
    }

    #[test]
    fn accepts_only_exact_triple_press_frames_and_known_choices() {
        let mut frame = [4, 0, 4, 0, 0x19, 0, 7, 1];
        assert_eq!(side(&frame), Some(0));
        frame[7] = 2;
        assert_eq!(side(&frame), Some(1));
        for i in 0..8 {
            let mut other = frame;
            other[i] = 0xff;
            assert_eq!(side(&other), None);
            assert_eq!(side(&frame[..i]), None);
        }
        assert_eq!(side(&[4, 0, 4, 0, 0x19, 0, 7, 1, 0]), None);
        assert_eq!(side(&[4, 0, 4, 0, 0x19, 0, 6, 1]), None);
        assert_eq!(Assignments::parse("left"), None);
        let mut pairs = Vec::new();
        for text in [
            "native",
            "hearing_aid_left",
            "hearing_aid_right",
            "previous_hearing",
            "previous_conversation",
            "hearing_previous",
            "conversation_previous",
            "hearing_hearing",
            "conversation_conversation",
        ] {
            let mapping = Assignments::parse(text).unwrap();
            assert_eq!(mapping.native(), text == "native");
            assert!(!pairs.contains(&mapping));
            pairs.push(mapping);
        }
        assert_eq!(example().mapping.0, [Action::Hearing, Action::Conversation]);
        assert_eq!(
            Assignments::parse("hearing_aid_right").unwrap().0,
            [Action::Conversation, Action::Hearing]
        );
    }

    #[test]
    fn silent_conversation_presses_alternate_with_the_speech_setting() {
        use crate::device_settings::{conversation_awareness, PendingSettings};

        for baseline in [1, 2] {
            let mut state = Snapshot::default();
            let mut pending = PendingSettings::default();
            assert_eq!(next_conversation_value(&state), None);
            pending.confirm_control(&mut state, CA, baseline);
            for expected in [3 - baseline, baseline] {
                let value = next_conversation_value(&state).unwrap();
                assert_eq!(value, expected);
                let token = pending.begin_control(&mut state, CA, value, false);
                assert!(pending.finish_control(&mut state, CA, value, token, true));
                assert_eq!(conversation_awareness(&state), Some(expected == 1));
                assert_eq!(state.device_controls[&CA], baseline);
                assert_ne!(next_conversation_value(&state), Some(value));
            }
        }
    }

    #[test]
    fn automatic_triples_follow_the_enrolled_pair_and_never_override_a_saved_choice() {
        let mut s = Snapshot {
            connected: true,
            device_id: "000000000001".into(),
            firmware: "9B47".into(),
            hearing_aid_enrolled: Some(true),
            hearing_aid_enabled: Some(false),
            media_assist_available: true,
            ..Snapshot::default()
        };
        s.device_controls.insert(CA, 2);
        let automatic = Preference::Automatic;
        let left = Assignments::parse("hearing_aid_left").unwrap();
        let right = Assignments::parse("hearing_aid_right").unwrap();
        let mixed = Assignments::parse("previous_conversation").unwrap();
        let disabled = Preference::Saved(Assignments::parse("native").unwrap(), 1);
        for model in ["A2931", "A3047", "A3063"] {
            s.model = model.into();
            assert_eq!(automatic.resolve(&s, 1), Some((left, 0)));
            assert_eq!(automatic.resolve(&s, 2), None);
            assert_eq!(disabled.resolve(&s, 1), None);
            assert_eq!(Preference::Saved(left, 1).resolve(&s, 1), Some((left, 1)));
            assert_eq!(Preference::Saved(right, 2).resolve(&s, 1), Some((right, 2)));
        }
        s.hearing_aid_enrolled = Some(false);
        assert_eq!(automatic.resolve(&s, 1), Some((mixed, 0)));
        assert_eq!(Preference::Saved(right, 2).resolve(&s, 1), None);
        s.model = "A3056".into();
        assert_eq!(automatic.resolve(&s, 1), Some((mixed, 0)));
        s.dongle.present = true;
        assert_eq!(automatic.resolve(&s, 1), None);
        s.dongle.present = false;
        s.device_controls.clear();
        assert_eq!(automatic.resolve(&s, 1), None);
    }

    #[test]
    fn both_sides_require_live_action_reports_but_native_always_recovers() {
        let mut state = Snapshot::default();
        let native = Assignments::parse("native").unwrap();
        let left = Assignments::parse("conversation_previous").unwrap();
        assert!(native.can_save(&state));
        state.connected = true;
        state.model = "A3063".into();
        state.firmware = "9B47".into();
        assert!(!left.can_save(&state));
        state.device_controls.insert(CA, 2);
        assert!(left.can_save(&state));
        assert!(!example().mapping.can_save(&state));
        state.hearing_aid_enrolled = Some(true);
        state.hearing_aid_enabled = Some(false);
        state.media_assist_available = true;
        assert!(example().mapping.can_save(&state));
        state.hearing_aid_enabled = None;
        state.hearing_aid_requested = Some(true);
        assert!(example().mapping.can_save(&state));
        state.hearing_aid_pending = true;
        assert!(!example().mapping.can_save(&state));
        state.hearing_aid_pending = false;
        state.device_controls_pending.insert(CA, 1);
        assert!(!left.can_save(&state));
        state.device_controls_pending.clear();
        state.mic_recording = true;
        assert!(!left.can_save(&state));
        state.mic_recording = false;
        state.model = "unknown".into();
        assert!(!left.can_save(&state));
        state.connected = false;
        assert!(native.can_save(&state));
    }

    #[test]
    fn conversation_only_stems_require_the_matching_controls_and_a_live_report() {
        let mixed = Assignments::parse("previous_conversation").unwrap();
        let both = Assignments::parse("conversation_conversation").unwrap();
        let mut state = Snapshot {
            connected: true,
            firmware: "9B47".into(),
            hearing_aid_enrolled: Some(true),
            hearing_aid_enabled: Some(false),
            media_assist_available: true,
            ..Snapshot::default()
        };
        for model in ["A3056", "A3531", "A3439"] {
            state.model = model.into();
            state.device_controls.remove(&CA);
            assert!(!both.can_save(&state));
            state.device_controls.insert(CA, 2);
            assert!(both.can_save(&state) && mixed.can_save(&state));
            assert!(!example().mapping.can_save(&state));
        }
        for model in ["A3053", "A3454", "unknown"] {
            state.model = model.into();
            assert!(!mixed.can_save(&state));
        }
    }

    #[test]
    fn blocked_hearing_enable_releases_both_stems_but_disable_stays_available() {
        let modes = |enabled| hearing::ModeState {
            hearing_enrolled: Some(true),
            hearing_enabled: Some(enabled),
            assist_enabled: Some(enabled),
            pme_voice_enabled: Some(false),
            pme_media_enabled: Some(false),
            ..Default::default()
        };
        let binding = Binding {
            pro3: false,
            ..example()
        };
        for (att, sent) in [(true, true), (false, false), (false, true)] {
            let mut mask = Mask::default();
            let ready = |on, att, sent| {
                hearing_toggle_ready(modes(on), Some(on), att, sent).then_some(binding)
            };
            mask.update(ready(false, true, false), |_| true);
            assert_eq!(mask.active, Some(binding));
            mask.update(ready(false, att, sent), |packet| {
                assert_eq!(packet, aap::control_command(GESTURES, 0));
                true
            });
            assert!(mask.active.is_none() && !mask.restore);
            mask.update(ready(false, att, sent), |_| {
                panic!("must keep native presses")
            });
            mask.update(ready(true, att, sent), |_| true);
            assert_eq!(mask.active, Some(binding));
        }
        assert!(!hearing_toggle_ready(modes(true), Some(false), true, false));
    }

    #[test]
    fn selective_mask_cannot_cross_a_reassignment_or_a_failed_restore() {
        let mut mask = Mask::default();
        let first = example();
        let replacement = Binding {
            revision: 4,
            ..first
        };
        let mut sent = vec![];
        let mut send = |p: &[u8]| {
            sent.push(p.to_vec());
            true
        };
        mask.update(None, &mut send);
        mask.update(Some(first), &mut send);
        assert!(mask.active.is_none());
        mask.update(Some(first), &mut send);
        mask.update(Some(first), &mut send);
        assert_eq!(mask.active, Some(first));
        mask.update(Some(replacement), |p| {
            assert_eq!(p, aap::control_command(0x39, 0));
            false
        });
        assert!(mask.active.is_none() && mask.restore);
        mask.update(Some(replacement), &mut send);
        assert!(mask.active.is_none());
        mask.update(Some(replacement), &mut send);
        assert_eq!(mask.active, Some(replacement));
        mask.update(None, &mut send);
        mask.update(None, &mut send);
        assert!(mask.active.is_none());
        assert_eq!(
            sent,
            [(5, 0), (0x39, 4), (0x39, 0), (0x39, 4), (0x39, 0)]
                .map(|(id, value)| aap::control_command(id, value).to_vec())
        );
    }

    #[test]
    fn ownership_loss_revokes_queued_keys_even_when_same_pair_returns() {
        let mut mask = Mask::default();
        let pair = Binding {
            pro3: false,
            ..example()
        };
        mask.update(Some(pair), |_| true);
        let first = Arc::downgrade(&mask.lifetime);
        mask.invalidate();
        mask.update(Some(pair), |p| p == aap::control_command(0x39, 0));
        assert!(mask.active.is_none());
        mask.update(Some(pair), |_| true);
        assert_eq!(mask.active, Some(pair));
        assert!(first.upgrade().is_none());
    }

    fn armed_session() -> Session {
        let mut session = Session::new(1);
        for id in [BUTTON_SEND, GESTURES] {
            session
                .mask
                .update(Some(example()), |packet| packet[6] == id);
        }
        assert_eq!(session.mask.active, Some(example()));
        session
    }

    #[test]
    fn unidentified_active_source_revokes_shortcuts_without_local_radios() {
        for activity in [1, 2, 3, 0x3f] {
            let ctx = Ctx::for_test();
            media::observe_route(&ctx, &[4, 0, 4, 0, 9, 0, 6, 1, 0, 0, 0], &[]);
            assert!(media::audio_owned(&ctx));
            let mut session = armed_session();
            let queued = Arc::downgrade(&session.mask.lifetime);
            let report = [4, 0, 4, 0, 14, 0, 42, 0, 0, 0, 0, 0, activity];
            media::observe_route(&ctx, &report, &[]);
            session.receive(&ctx, &report);
            assert!(!media::audio_owned(&ctx));
            assert!(queued.upgrade().is_none());
            assert!(session.mask.active.is_none() && session.mask.restore);
        }
    }

    #[test]
    fn primary_change_retires_queued_keys_and_repeats_the_button_baseline() {
        let mut session = armed_session();
        let first = Arc::downgrade(&session.mask.lifetime);
        session.observe_route(&[4, 0, 4, 0, 8, 0, 1, 0, 0, 0]);
        session.observe_route(&[4, 0, 4, 0, 8, 0, 1, 1, 0, 0]);
        session.observe_route(&[4, 0, 4, 0, 8, 0, 2]);
        assert!(first.upgrade().is_some());
        session.observe_route(&[4, 0, 4, 0, 8, 0, 2, 0, 0, 0]);
        assert!(first.upgrade().is_none());
        assert!(session.mask.active.is_none() && !session.mask.baseline);
        for (id, value) in [(GESTURES, 0), (BUTTON_SEND, 0), (GESTURES, TRIPLE)] {
            session.mask.update(Some(example()), |packet| {
                assert_eq!(packet, aap::control_command(id, value));
                true
            });
        }
        assert_eq!(session.mask.active, Some(example()));
    }

    #[test]
    fn coordinated_swap_waits_for_a_valid_role_or_completion() {
        for (start, end) in [(0x47, 0x49), (0x48, 0x4a)] {
            let mut session = armed_session();
            session.observe_route(&[4, 0, 4, 0, start, 0]);
            assert!(session.mask.active.is_none() && session.mask.restore);
            session.observe_route(&[4, 0, 4, 0, 8, 0, 0, 0, 0, 0]);
            session.observe_route(&[4, 0, 4, 0, end, 1]);
            assert!(session.primary == Primary::Switching);
            session.observe_route(&[4, 0, 4, 0, end, 0]);
            assert!(session.primary == Primary::Unspecified);
            session.observe_route(&[4, 0, 4, 0, start, 0]);
            session.observe_route(&[4, 0, 4, 0, 8, 0, 2, 0, 0, 0]);
            assert!(session.primary == Primary::Bud(2));
        }
    }

    #[test]
    fn host_replacement_revokes_queued_keys_but_list_order_and_flags_do_not() {
        let hosts = |a, b, flags| {
            [
                4, 0, 4, 0, 0x2e, 0, 1, 0, 2, 0, 0, 0, 0, 0, a, flags, 0, 0, 0, 0, 0, 0, b, 0, 0,
            ]
        };
        let mut session = Session::new(1);
        session.observe_route(&hosts(1, 2, 0));
        session.mask = armed_session().mask;
        let first = Arc::downgrade(&session.mask.lifetime);
        session.observe_route(&hosts(2, 1, 5));
        session.observe_route(&hosts(1, 1, 0));
        assert!(first.upgrade().is_some());
        session.observe_route(&hosts(1, 3, 0));
        assert!(first.upgrade().is_none());
        assert!(session.mask.active.is_none() && session.mask.restore && session.mask.baseline);
    }

    #[test]
    fn failed_activation_never_admits_events() {
        let mut mask = Mask::default();
        let pair = Binding {
            pro3: false,
            ..example()
        };
        mask.update(Some(pair), |p| {
            assert_eq!(p, aap::control_command(0x39, 4));
            false
        });
        assert!(mask.active.is_none() && mask.restore);
        mask.update(None, |p| p == aap::control_command(0x39, 0));
        assert!(!mask.restore && mask.active.is_none());
    }
}
