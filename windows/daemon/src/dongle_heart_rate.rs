//! The shared worker probes capability. Only the requesting pipe can renew a live reading.
use super::*;
use crate::dongle_protocol::spec::{heart_rate as wire, heart_rate_status as status};
use ntpods_ipc::HeartRateTarget;
use std::sync::Arc;
use wire::action;

const TIMEOUT: Duration = Duration::from_millis(300);
const LEASE: Duration = Duration::from_millis(status::LEASE_MS as u64);
type Request = [u8; wire::REQUEST_SIZE];

fn request(action: u8, session: u32, owner: u32) -> Request {
    let mut bytes = [0; wire::REQUEST_SIZE];
    bytes[wire::FEATURE_OFFSET] = feature::HEART_RATE;
    bytes[wire::ACTION_OFFSET] = action;
    bytes[wire::CONTROL_SESSION_OFFSET..wire::OWNER_OFFSET].copy_from_slice(&session.to_le_bytes());
    bytes[wire::OWNER_OFFSET..].copy_from_slice(&owner.to_le_bytes());
    bytes
}

struct Sample {
    bpm: u8,
    sequence: u32,
    age: u32,
}

struct Reply {
    session: u32,
    supported: bool,
    sample: Option<Sample>,
}

fn decode(bytes: &[u8], action: u8, session: u32, owner: u32) -> Option<Reply> {
    use status::*;
    if bytes.len() != SIZE || bytes[VERSION_OFFSET] != VERSION || bytes[LENGTH_OFFSET] as usize != SIZE {
        return None;
    }
    let word = |i| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    let control = word(CONTROL_SESSION_OFFSET);
    let flags = bytes[FLAGS_OFFSET];
    let active = matches!(action, action::START | action::RENEW);
    let supported = flags & flag::SUPPORTED != 0;
    if control == 0
        || (action != action::PROBE && control != session)
        || flags & flag::UNDEFINED_BITS != 0
        || (flags & flag::ACTIVE != 0) != active
        || (active && (!supported || owner == 0))
        || word(OWNER_OFFSET) != if active { owner } else { 0 }
    {
        return None;
    }
    let bpm = bytes[BPM_OFFSET];
    let sequence = word(SEQUENCE_OFFSET);
    let age = word(AGE_MILLISECONDS_OFFSET);
    let sample = if flags & flag::VALID != 0 {
        if action != action::RENEW
            || !(MIN_BPM..=MAX_BPM).contains(&bpm)
            || sequence == 0
            || age >= MAX_AGE_MS
        {
            return None;
        }
        Some(Sample { bpm, sequence, age })
    } else {
        if (bpm, sequence, age) != (0, 0, 0) {
            return None;
        }
        None
    };
    Some(Reply {
        session: control,
        supported,
        sample,
    })
}

fn target(view: &HeartRateTarget) -> Target {
    Target {
        session: view.session,
        generation: view.generation,
        pair: view.pair_token,
    }
}

fn model(health: &DongleHealthState) -> bool {
    device_models::find(&health.model).is_some_and(|p| p.heart_rate)
        && device_models::firmware_major(&health.firmware) == 9
}

fn eligible(d: &DongleState, health: &DongleHealthState) -> bool {
    !d.pending
        && !d.phone_pairing
        && !d.microphone_active
        && health.audio_owned != Some(false)
        && health.earbuds_in_case != Some(true)
        && health
            .audio
            .as_ref()
            .is_none_or(|audio| !audio.microphone_active && audio.input != input_ownership::PHONE)
}

#[derive(Default)]
pub(super) struct Control {
    // A zero session records a negative probe for this connection.
    probe: Option<(Target, u32)>,
    reprobe: bool,
    lease: Option<Lease>,
}

#[derive(Clone, Copy)]
struct Lease {
    view: HeartRateTarget,
    session: u32,
    owner: u32,
    until: Instant,
    last: Option<(u32, Instant)>,
}

impl Lease {
    fn matches(self, view: &HeartRateTarget, owner: u32) -> bool {
        self.owner == owner && self.view == *view
    }

    fn reading(
        &mut self,
        sample: Option<Sample>,
        sent: Instant,
        now: Instant,
    ) -> Option<(Option<u8>, u32)> {
        let Some(sample) = sample else {
            return Some((None, 0));
        };
        // Include USB latency. Seeing the same sequence again can never extend its lifetime.
        let mut expires = sent + Duration::from_millis(u64::from(status::MAX_AGE_MS - sample.age));
        if let Some((previous, deadline)) = self.last {
            if sample.sequence == previous {
                expires = expires.min(deadline);
            } else if !newer_revision(sample.sequence, previous) {
                return None;
            }
        }
        self.last = Some((sample.sequence, expires));
        let remaining = expires.saturating_duration_since(now).as_millis() as u32;
        Some(if remaining == 0 {
            (None, 0)
        } else {
            (Some(sample.bpm), status::MAX_AGE_MS - remaining)
        })
    }
}

pub(super) fn observe(ctx: &Ctx, d: &DongleState, health: &DongleHealthState) -> bool {
    let mut control = ctx.dongle_health.heart_rate.lock().unwrap();
    control.probe = control.probe.filter(|(target, _)| {
        target.matches(d)
            && d.selected
            && d.connected
            && d.controls_ready
            && d.capabilities & capability::TYPED_FEATURES != 0
            && model(health)
    });
    let session = control.probe.map_or(0, |(_, session)| session);
    if let Some(lease) = &mut control.lease {
        if session != lease.session || !eligible(d, health) || !target(&lease.view).matches(d) {
            lease.until = Instant::now();
        }
    }
    session != 0
}

impl Worker {
    pub(super) fn probe_heart_rate(&self, ctx: &Ctx, rpc: &mut Session) {
        if self.target.pair == 0
            || self.target.generation == 0
            || !model(&self.health)
            || !rpc.extended()
        {
            return;
        }
        {
            let control = ctx.dongle_health.heart_rate.lock().unwrap();
            if control.probe.is_some() && !control.reprobe {
                return;
            }
        }
        let session = match rpc.feature_until(&request(action::PROBE, 0, 0), Instant::now() + TIMEOUT) {
            Ok(bytes) => match decode(&bytes, action::PROBE, 0, 0) {
                Some(reply) if reply.supported => reply.session,
                Some(_) => 0,
                None => return,
            },
            Err(error) if error == crate::dongle_rpc::UNSUPPORTED_FEATURE => 0,
            Err(_) => return,
        };
        if rpc.current() {
            let mut control = ctx.dongle_health.heart_rate.lock().unwrap();
            control.probe = Some((self.target, session));
            control.reprobe = false;
        }
    }
}

pub(crate) fn heart_rate_live(control: &Controller, view: &HeartRateTarget, owner: u32) -> bool {
    let control = control.heart_rate.lock().unwrap();
    control
        .lease
        .is_some_and(|live| live.matches(view, owner) && live.until > Instant::now())
}

fn current(ctx: &Ctx, lease: Lease, stop: bool) -> bool {
    let state = ctx.state.lock().unwrap();
    let d = &state.dongle;
    if !target(&lease.view).matches(d) {
        return false;
    }
    stop || (d.health.heart_rate_supported
        && eligible(d, &d.health)
        && heart_rate_live(&ctx.dongle_health, &lease.view, lease.owner))
}

fn exchange(ctx: &Ctx, lease: Lease, action: u8, sent: Instant) -> Option<Reply> {
    let stop = action == action::STOP;
    if !current(ctx, lease, stop) {
        return None;
    }
    let mut rpc = Session::open_local(ctx.clone(), lease.view.session, lease.view.generation).ok()?;
    let guard = ctx.clone();
    rpc.restrict(Arc::new(move || current(&guard, lease, stop)));
    let bytes = rpc
        .feature_until(&request(action, lease.session, lease.owner), sent + TIMEOUT)
        .ok()?;
    if !rpc.current() || !current(ctx, lease, stop) || sent.elapsed() >= TIMEOUT {
        return None;
    }
    decode(&bytes, action, lease.session, lease.owner)
}

pub(crate) fn start_heart_rate(ctx: &Ctx, view: &HeartRateTarget) -> Option<u32> {
    let sent = Instant::now();
    let owner = lease_owner()?;
    let lease = {
        let state = ctx.state.lock().unwrap();
        let d = &state.dongle;
        let mut control = ctx.dongle_health.heart_rate.lock().unwrap();
        let (probed, session) = control.probe?;
        if session == 0
            || view.request_id == 0
            || target(view) != probed
            || !probed.matches(d)
            || !d.health.heart_rate_supported
            || !eligible(d, &d.health)
            || control.lease.is_some_and(|live| live.until > sent)
        {
            return None;
        }
        let lease = Lease {
            view: *view,
            session,
            owner,
            until: sent + LEASE,
            last: None,
        };
        control.lease = Some(lease);
        lease
    };
    if exchange(ctx, lease, action::START, sent).is_none() {
        failed(ctx, lease);
        return None;
    }
    Some(owner)
}

pub(crate) fn renew_heart_rate(
    ctx: &Ctx,
    view: &HeartRateTarget,
    owner: u32,
) -> Option<(Option<u8>, u32)> {
    let sent = Instant::now();
    let lease = ctx
        .dongle_health
        .heart_rate
        .lock()
        .unwrap()
        .lease
        .filter(|l| l.matches(view, owner))?;
    let reading = exchange(ctx, lease, action::RENEW, sent).and_then(|reply| {
        let mut control = ctx.dongle_health.heart_rate.lock().unwrap();
        let now = Instant::now();
        let live = control
            .lease
            .as_mut()
            .filter(|l| l.matches(view, owner) && l.until > now)?;
        live.until = sent + LEASE;
        live.reading(reply.sample, sent, now)
    });
    if reading.is_none() {
        failed(ctx, lease);
    }
    reading
}

fn failed(ctx: &Ctx, lease: Lease) {
    // Busy is temporary. Keep the page available while checking for a session change.
    {
        let mut control = ctx.dongle_health.heart_rate.lock().unwrap();
        if control.lease.is_some_and(|l| l.matches(&lease.view, lease.owner)) {
            control.reprobe = true;
        }
    }
    stop_heart_rate(ctx, &lease.view, lease.owner);
}

pub(crate) fn stop_heart_rate(ctx: &Ctx, view: &HeartRateTarget, owner: u32) -> bool {
    // At shutdown only the USB worker can use the retained handle to send Stop.
    if ctx.shutting_down.load(Ordering::Acquire) {
        return false;
    }
    let Some(lease) = ctx
        .dongle_health
        .heart_rate
        .lock()
        .unwrap()
        .lease
        .take_if(|l| l.matches(view, owner))
    else {
        return false;
    };
    exchange(ctx, lease, action::STOP, Instant::now()).is_some()
}

pub(crate) fn take_heart_rate_stop(ctx: &Ctx, d: &DongleState) -> Option<Request> {
    let lease = ctx.dongle_health.heart_rate.lock().unwrap().lease.take()?;
    target(&lease.view)
        .matches(d)
        .then(|| request(action::STOP, lease.session, lease.owner))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_rejects_stale_owners_sessions_and_unsolicited_or_malformed_samples() {
        let owner = 0x1234_5678;
        assert_eq!(request(action::PROBE, 0, 0), [37, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(
            request(action::START, 42, owner),
            [37, 1, 42, 0, 0, 0, 0x78, 0x56, 0x34, 0x12]
        );
        let mut bytes = [
            1, 20, 7, 72, 42, 0, 0, 0, 0x78, 0x56, 0x34, 0x12, 9, 0, 0, 0, 195, 9, 0, 0,
        ];
        let renew = |b: &[u8]| decode(b, action::RENEW, 42, owner);
        let sample = renew(&bytes).unwrap().sample.unwrap();
        assert_eq!((sample.bpm, sample.sequence, sample.age), (72, 9, 2499));
        assert!(renew(&bytes[..19]).is_none());
        for (index, bad) in [
            (0, 2),
            (1, 19),
            (2, 15),
            (2, 3),
            (2, 5),
            (2, 6),
            (3, 29),
            (3, 221),
            (4, 43),
            (8, 1),
            (12, 0),
            (16, 196),
        ] {
            let mut malformed = bytes;
            malformed[index] = bad;
            assert!(renew(&malformed).is_none());
        }
        assert!(decode(&bytes, action::START, 42, owner).is_none());
        bytes[2] = 3;
        bytes[3] = 0;
        bytes[12..].fill(0);
        assert!(renew(&bytes).unwrap().sample.is_none());
        assert!(decode(&bytes, action::START, 42, owner).is_some());
        bytes[2] = 1;
        assert!(decode(&bytes, action::PROBE, 0, 0).is_none());
        bytes[8..].fill(0);
        assert!(decode(&bytes, action::PROBE, 0, 0).unwrap().supported);
        assert!(decode(&bytes, action::STOP, 42, owner).is_some());
        bytes[2] = 0;
        assert!(!decode(&bytes, action::PROBE, 0, 0).unwrap().supported);
        bytes[4] = 0;
        assert!(decode(&bytes, action::PROBE, 0, 0).is_none());
    }

    fn lease(now: Instant) -> Lease {
        Lease {
            view: HeartRateTarget {
                session: 8,
                generation: 1,
                pair_token: 7,
                request_id: 1,
            },
            session: 42,
            owner: 9,
            until: now + LEASE,
            last: None,
        }
    }

    #[test]
    fn usb_time_counts_and_repeated_samples_cannot_refresh_an_expired_value() {
        let now = Instant::now();
        let mut live = lease(now);
        let sample = |sequence, age| {
            Some(Sample {
                bpm: 72,
                sequence,
                age,
            })
        };
        let later = now + Duration::from_millis(100);
        assert_eq!(live.reading(sample(7, 2300), now, later), Some((Some(72), 2400)));
        assert_eq!(live.reading(sample(7, 0), later, later), Some((Some(72), 2400)));
        let expired = later + Duration::from_millis(100);
        assert_eq!(live.reading(sample(7, 0), later, expired), Some((None, 0)));
        assert_eq!(live.reading(sample(6, 0), later, expired), None);
        assert_eq!(live.reading(sample(8, 2400), later, expired), Some((None, 0)));
    }

    #[test]
    fn route_changes_and_expiry_revoke_permission_even_if_the_same_pair_returns() {
        let ctx = Ctx::for_test();
        let now = Instant::now();
        let mut live = lease(now);
        let mut d = DongleState {
            present: true,
            selected: true,
            connected: true,
            controls_ready: true,
            session: 8,
            generation: 1,
            pair_token: 7,
            capabilities: capability::TYPED_FEATURES,
            ..Default::default()
        };
        d.health.model = "A3063".into();
        d.health.firmware = "9A348".into();
        d.health.heart_rate_supported = true;
        ctx.state.lock().unwrap().dongle = d.clone();
        let arm = |live| {
            *ctx.dongle_health.heart_rate.lock().unwrap() = Control {
                probe: Some((Target::of(&d), 42)),
                reprobe: false,
                lease: Some(live),
            };
        };
        for mut changed in [
            DongleState {
                microphone_active: true,
                ..d.clone()
            },
            DongleState {
                connected: false,
                ..d.clone()
            },
            DongleState {
                controls_ready: false,
                ..d.clone()
            },
            DongleState {
                pair_token: 8,
                ..d.clone()
            },
            DongleState {
                generation: 2,
                ..d.clone()
            },
            DongleState {
                session: 9,
                ..d.clone()
            },
            DongleState {
                health: DongleHealthState {
                    audio_owned: Some(false),
                    ..d.health.clone()
                },
                ..d.clone()
            },
            DongleState {
                health: DongleHealthState {
                    model: String::new(),
                    ..d.health.clone()
                },
                ..d.clone()
            },
            DongleState {
                health: DongleHealthState {
                    firmware: "8A100".into(),
                    ..d.health.clone()
                },
                ..d.clone()
            },
        ] {
            arm(live);
            assert!(current(&ctx, live, false));
            assert!(heart_rate_live(&ctx.dongle_health, &live.view, live.owner));
            observe_route(&ctx, &d, &mut changed);
            assert!(!current(&ctx, live, false));
            assert!(!heart_rate_live(&ctx.dongle_health, &live.view, live.owner));
        }
        live.until = now;
        arm(live);
        assert!(!current(&ctx, live, false));
        ctx.shutting_down.store(true, Ordering::Release);
        assert!(!stop_heart_rate(&ctx, &live.view, live.owner));
        assert_eq!(take_heart_rate_stop(&ctx, &d), Some(request(action::STOP, 42, 9)));
        assert_eq!(take_heart_rate_stop(&ctx, &d), None);
    }
}
