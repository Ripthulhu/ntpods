use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    mpsc::{self, SyncSender},
};
use std::thread;
use std::time::{Duration, Instant};
use wasapi::{Device, DeviceEnumerator};
use windows::Win32::Media::Audio::AUDIO_VOLUME_NOTIFICATION_DATA;
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::core::{GUID, implement};

const CONTEXT: GUID = GUID::from_u128(0x579b4305_c690_4078_8005_a9f65dc0903e);

#[derive(Clone, Copy, Debug, PartialEq)]
struct State {
    level: f32,
    muted: bool,
}

fn endpoint(device: &Device) -> windows::core::Result<IAudioEndpointVolume> {
    unsafe { device.as_immdevice().Activate(CLSCTX_ALL, None) }
}

trait Volume {
    fn read(&self) -> windows::core::Result<State>;
    fn set_level(&self, level: f32) -> windows::core::Result<()>;
    fn set_mute(&self, muted: bool) -> windows::core::Result<()>;
}

impl Volume for IAudioEndpointVolume {
    fn read(&self) -> windows::core::Result<State> {
        unsafe {
            Ok(State {
                level: self.GetMasterVolumeLevelScalar()?,
                muted: self.GetMute()?.as_bool(),
            })
        }
    }

    fn set_level(&self, level: f32) -> windows::core::Result<()> {
        unsafe { self.SetMasterVolumeLevelScalar(level, &CONTEXT) }
    }

    fn set_mute(&self, muted: bool) -> windows::core::Result<()> {
        unsafe { self.SetMute(muted, &CONTEXT) }
    }
}

impl State {
    fn silent(self) -> bool {
        self.muted || !(0.0..=1.0).contains(&self.level) || self.level == 0.
    }
}

fn gain_for(steam: State, dongle: State, db: f32) -> f32 {
    if steam.silent() || dongle.silent() || !db.is_finite() || db > 0. {
        return 0.;
    }
    // At very low slider positions retain some attenuation instead of amplifying noise.
    10f32.powf((-db).min(36.) / 20.)
}

fn same_level(a: f32, b: f32) -> bool {
    (a == 0.) == (b == 0.) && (a - b).abs() <= 0.0001
}

fn write(
    endpoint: &impl Volume,
    before: State,
    goal: State,
    signal: &Signal,
    changes: [u64; 2],
) -> windows::core::Result<State> {
    if before == goal || signal.stop.load(Ordering::Acquire) {
        return Ok(before);
    }
    let current = endpoint.read()?;
    // A COM read or setter can block through shutdown or another user edit.
    let live = || !signal.stop.load(Ordering::Acquire) && signal.changes() == changes;
    let level = current.level == before.level
        && !same_level(current.level, goal.level)
        && (0.0..=1.0).contains(&goal.level);
    let mute = current.muted == before.muted && current.muted != goal.muted;
    if mute && goal.muted && live() {
        endpoint.set_mute(true)?;
    }
    if level && live() {
        endpoint.set_level(goal.level)?;
    }
    if mute && !goal.muted && live() {
        endpoint.set_mute(false)?;
    }
    // The USB endpoint may round a requested scalar to a hardware step.
    endpoint.read()
}

#[derive(Default)]
struct Signal {
    stop: AtomicBool,
    sequence: AtomicU32,
    level: AtomicU64,
    mute: AtomicU64,
    // High bits fence stale worker results. Low bits carry the permitted PCM gain.
    target: AtomicU64,
    discard: AtomicBool,
    failed: AtomicBool,
}

impl Signal {
    fn changed(&self, before: State, after: State) {
        if before == after {
            return;
        }
        let revision = self.sequence.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        let stamp = u64::from(revision) << 32;
        if before.level != after.level {
            self.level
                .fetch_max(stamp | u64::from(after.level.to_bits()), Ordering::AcqRel);
        }
        if before.muted != after.muted {
            self.mute
                .fetch_max(stamp | u64::from(after.muted), Ordering::AcqRel);
        }
        let _ = self
            .target
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
                // Only a matching worker readback from both endpoints can release silence.
                let silent = after.silent() || f32::from_bits(old as u32) == 0.;
                let gain = if silent { 0.0f32 } else { -1.0f32 };
                Some(((old >> 32).wrapping_add(1) << 32) | u64::from(gain.to_bits()))
            });
        if before.silent() != after.silent() {
            self.discard.store(true, Ordering::Release);
        }
    }
    fn changes(&self) -> [u64; 2] {
        [
            self.level.load(Ordering::Acquire),
            self.mute.load(Ordering::Acquire),
        ]
    }

    fn publish_gain(&self, token: u64, published: Option<u64>, gain: f32) -> Option<u64> {
        let before = f32::from_bits(token as u32);
        // A missed notification still needs the stale-packet and mute guards.
        let missed = published == Some(token) && before != gain;
        let revision = (token >> 32) + u64::from(missed);
        let next = revision << 32 | u64::from(gain.to_bits());
        // A callback during the COM calls owns the newer state.
        self.target
            .compare_exchange(token, next, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        if missed && (before == 0. || gain == 0.) {
            self.discard.store(true, Ordering::Release);
        }
        Some(next)
    }
}

// Either endpoint's edit may be overwritten by an older setter already in flight.
// Replay the last external value for each field, then mirror the hardware's rounding.
fn physical_goal(dongle: State, changes: [u64; 2], done: [u64; 2]) -> State {
    State {
        level: if changes[0] != done[0] {
            f32::from_bits(changes[0] as u32)
        } else {
            dongle.level
        },
        muted: if changes[1] != done[1] {
            changes[1] as u32 != 0
        } else {
            dongle.muted
        },
    }
}

fn reflected_goal(
    steam: State,
    actual: State,
    changes: [u64; 2],
    current: [u64; 2],
    done: [u64; 2],
    previous: Option<(State, State)>,
) -> State {
    // A delayed USB readback can settle without another Core Audio callback.
    // Follow it only on a still-linked Steam slider. Polling never issues a mute edit.
    let linked =
        previous.is_none_or(|(s, d)| steam.level == s.level && same_level(s.level, d.level));
    let reflect =
        |i: usize, follow: bool| changes[i] == current[i] && (follow || changes[i] != done[i]);
    State {
        level: if reflect(0, linked) {
            actual.level
        } else {
            steam.level
        },
        muted: if reflect(1, previous.is_none()) {
            actual.muted
        } else {
            steam.muted
        },
    }
}

fn packed(s: State) -> u64 {
    u64::from(s.muted) << 32 | u64::from(s.level.to_bits())
}

#[implement(IAudioEndpointVolumeCallback)]
struct Callback {
    observed: AtomicU64,
    signal: Arc<Signal>,
    wake: SyncSender<()>,
}

impl IAudioEndpointVolumeCallback_Impl for Callback_Impl {
    fn OnNotify(&self, data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        if let Some(data) = unsafe { data.as_ref() } {
            let after = State {
                level: if (0.0..=1.0).contains(&data.fMasterVolume) {
                    data.fMasterVolume.max(0.)
                } else {
                    0.
                },
                muted: data.bMuted.as_bool(),
            };
            let old = self.observed.swap(packed(after), Ordering::AcqRel);
            let before = State {
                level: f32::from_bits(old as u32),
                muted: old >> 32 != 0,
            };
            if data.guidEventContext != CONTEXT {
                self.signal.changed(before, after);
                let _ = self.wake.try_send(());
            }
        }
        Ok(())
    }
}

struct Watch(IAudioEndpointVolume, IAudioEndpointVolumeCallback);

impl Watch {
    fn open(device: Device, signal: &Arc<Signal>, wake: &SyncSender<()>) -> super::Result<Self> {
        let volume = endpoint(&device)?;
        let cb: IAudioEndpointVolumeCallback = Callback {
            observed: AtomicU64::new(packed(volume.read()?)),
            signal: signal.clone(),
            wake: wake.clone(),
        }
        .into();
        unsafe {
            volume.RegisterControlChangeNotify(&cb)?;
        }
        Ok(Self(volume, cb))
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.UnregisterControlChangeNotify(&self.1);
        }
    }
}

fn synchronize(
    steam: &impl Volume,
    dongle: &impl Volume,
    signal: &Signal,
    done: &mut [u64; 2],
    previous: Option<(State, State)>,
) -> windows::core::Result<(State, State)> {
    let changes = signal.changes();
    let s = steam.read()?;
    let d = dongle.read()?;
    // Steam may have changed before the physical endpoint was observable.
    // Always open at the current headphone level and mute state.
    let actual = if previous.is_none() {
        d
    } else {
        let goal = physical_goal(d, changes, *done);
        write(dongle, d, goal, signal, changes)?
    };
    let goal = reflected_goal(s, actual, changes, signal.changes(), *done, previous);
    let reflected = write(steam, s, goal, signal, changes)?;
    if signal.changes() == changes {
        *done = changes;
    }
    Ok((reflected, actual))
}

fn monitor(
    ids: [String; 2],
    signal: &Arc<Signal>,
    wake: &SyncSender<()>,
    events: mpsc::Receiver<()>,
    started: SyncSender<()>,
) -> super::Result<()> {
    let enumerator = DeviceEnumerator::new()?;
    let steam = Watch::open(enumerator.get_device(&ids[0])?, signal, wake)?;
    let dongle = Watch::open(enumerator.get_device(&ids[1])?, signal, wake)?;
    let mut done = signal.changes();
    let mut startup = Some(started);
    let mut previous = None;
    let mut published = None;
    loop {
        let token = signal.target.load(Ordering::Acquire);
        if signal.stop.load(Ordering::Acquire) {
            return Ok(());
        }
        let (reflected, actual) = synchronize(&steam.0, &dongle.0, signal, &mut done, previous)?;
        if signal.stop.load(Ordering::Acquire) {
            return Ok(());
        }
        let db = unsafe { steam.0.GetMasterVolumeLevel()? };
        let gain = gain_for(reflected, actual, db);
        if let Some(next) = signal.publish_gain(token, published, gain) {
            previous = Some((reflected, actual));
            published = Some(next);
            if let Some(ready) = startup.take() {
                let _ = ready.send(());
            }
        }
        if let Err(mpsc::RecvTimeoutError::Disconnected) =
            events.recv_timeout(Duration::from_millis(500))
        {
            return Ok(());
        }
    }
}

pub(super) struct Link {
    signal: Arc<Signal>,
    wake: SyncSender<()>,
    done: mpsc::Receiver<()>,
    envelope: Envelope,
    discard_before: Option<u64>,
}

impl Link {
    pub(super) fn start(source: &Device, sink: &Device, guard: Duration) -> super::Result<Self> {
        let ids = [source.get_id()?, sink.get_id()?];
        let (wake, events) = mpsc::sync_channel(1);
        let (ready, started) = mpsc::sync_channel(1);
        let (finished, done) = mpsc::channel();
        let signal = Arc::new(Signal::default());
        let worker_signal = signal.clone();
        let worker_wake = wake.clone();
        thread::Builder::new()
            .name("spatial-volume".into())
            .spawn(move || {
                if wasapi::initialize_mta().is_ok() {
                    if let Err(error) = monitor(ids, &worker_signal, &worker_wake, events, ready) {
                        eprintln!("Spatial volume: {error}");
                        worker_signal.failed.store(true, Ordering::Release);
                    }
                    wasapi::deinitialize();
                }
                let _ = finished.send(());
            })?;
        let link = Self {
            signal,
            wake,
            done,
            envelope: Envelope::new(guard),
            discard_before: None,
        };
        link.wait_ready(started, Duration::from_secs(3))
    }

    fn wait_ready(self, started: mpsc::Receiver<()>, timeout: Duration) -> super::Result<Self> {
        started
            .recv_timeout(timeout)
            .map_err(|_| "Could not bind the selected spatial volume endpoints")?;
        Ok(self)
    }

    pub(super) fn update(&mut self, now: Instant) -> super::Result<bool> {
        if self.signal.failed.load(Ordering::Acquire) {
            return Err("The spatial volume endpoint is unavailable".into());
        }
        let discard = self.signal.discard.swap(false, Ordering::AcqRel);
        if discard {
            self.discard_before = qpc_hns();
        }
        let token = self.signal.target.load(Ordering::Acquire);
        if discard || !f32::from_bits(token as u32).is_sign_negative() {
            self.envelope.update(token, now, discard);
        }
        Ok(discard)
    }

    pub(super) fn correct(&self, pcm: &mut [u8], now: Instant, timestamp: u64, invalid_time: bool) {
        // Muted Steam capture can contain full-scale samples. A late capture
        // packet can outlive the render queue flush and even the unmute ramp.
        if !invalid_time && timestamp != 0 && self.discard_before.is_some_and(|t| timestamp < t) {
            pcm.fill(0);
            return;
        }
        let token = self.signal.target.load(Ordering::Acquire);
        let current = f32::from_bits(token as u32).abs();
        let mut gain = self.envelope.safe_gain(token, now).min(current);
        if gain > 1. {
            // A stalled reader can receive packets from before the most recent gain change.
            let age = (!invalid_time && timestamp != 0)
                .then(qpc_hns)
                .flatten()
                .and_then(|qpc| qpc.checked_sub(timestamp))
                .map(|age| Duration::from_nanos(age.saturating_mul(100)));
            gain = gain.min(
                age.and_then(|age| now.checked_sub(age))
                    .filter(|&at| at >= self.envelope.valid_since)
                    .map_or(1., |at| self.envelope.gain(at)),
            );
        }
        for s in pcm.chunks_exact_mut(4) {
            let value = f32::from_le_bytes(s.try_into().unwrap()) * gain;
            s.copy_from_slice(
                &if value.is_finite() {
                    value.clamp(-1., 1.)
                } else {
                    0.
                }
                .to_le_bytes(),
            );
        }
    }

    pub(super) fn gated(&self, now: Instant) -> bool {
        self.signal.discard.load(Ordering::Acquire)
            || f32::from_bits(self.signal.target.load(Ordering::Acquire) as u32) == 0.
            || self.envelope.gain(now) == 0.
    }
}

fn qpc_hns() -> Option<u64> {
    use std::sync::OnceLock;
    use windows_sys::Win32::System::Performance::{
        QueryPerformanceCounter, QueryPerformanceFrequency,
    };
    static FREQUENCY: OnceLock<u64> = OnceLock::new();
    let frequency = *FREQUENCY.get_or_init(|| {
        let mut n = 0;
        unsafe {
            QueryPerformanceFrequency(&mut n);
        }
        n.max(0) as u64
    });
    let mut tick = 0;
    (frequency != 0 && unsafe { QueryPerformanceCounter(&mut tick) } != 0 && tick >= 0)
        .then(|| (tick as u128 * 10_000_000 / u128::from(frequency)) as u64)
}

impl Drop for Link {
    fn drop(&mut self) {
        self.signal.stop.store(true, Ordering::Release);
        let _ = self.wake.try_send(());
        // A Windows endpoint may stop responding while the room is reconnecting.
        let _ = self.done.recv_timeout(Duration::from_millis(350));
    }
}

struct Envelope {
    token: u64,
    start: f32,
    target: f32,
    rise: Instant,
    valid_since: Instant,
    guard: Duration,
}

impl Envelope {
    const RAMP: Duration = Duration::from_millis(50);

    fn new(guard: Duration) -> Self {
        let now = Instant::now();
        Self {
            token: u64::MAX,
            start: 0.,
            target: 0.,
            rise: now,
            valid_since: now,
            guard,
        }
    }
    fn update(&mut self, token: u64, now: Instant, discard: bool) {
        if token == self.token && !discard {
            return;
        }
        let previous = self.safe_gain(token, now);
        if self.missed_change(token) {
            self.valid_since = now;
        } else if self.target > self.start && now > self.rise {
            // Fast slider moves during the guard still share the same lower bound.
            self.valid_since = (self.rise + Self::RAMP).min(now);
        }
        self.token = token;
        self.target = f32::from_bits(token as u32).abs();
        self.start = if discard {
            0.
        } else {
            previous.min(self.target)
        };
        self.rise = now + self.guard;
    }
    fn missed_change(&self, token: u64) -> bool {
        ((token >> 32) as u32).wrapping_sub((self.token >> 32) as u32) > 1
    }

    fn safe_gain(&self, token: u64, now: Instant) -> f32 {
        // A stalled reader can miss a gain drop followed by a rise, even between
        // the render loop's update and its next capture packet.
        let gain = self.gain(now);
        if self.missed_change(token) {
            gain.min(1.)
        } else {
            gain
        }
    }

    fn gain(&self, now: Instant) -> f32 {
        let ramp = (now.saturating_duration_since(self.rise).as_secs_f32()
            / Self::RAMP.as_secs_f32())
        .min(1.);
        self.start + (self.target - self.start) * ramp
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Endpoint<'a> {
        signal: &'a Signal,
        state: Cell<State>,
        during_set: Cell<Option<State>>,
    }

    impl<'a> Endpoint<'a> {
        fn new(signal: &'a Signal, state: State) -> Self {
            Self {
                signal,
                state: Cell::new(state),
                during_set: Cell::new(None),
            }
        }

        fn external(&self, value: State) {
            self.signal.changed(self.state.replace(value), value);
        }

        fn before_set(&self) -> State {
            if let Some(newer) = self.during_set.take() {
                if newer == self.state.get() {
                    // Quickly unmute then mute again before the older unmute lands.
                    self.external(State {
                        muted: !newer.muted,
                        ..newer
                    });
                }
                self.external(newer);
            }
            self.state.get()
        }
    }

    impl Volume for Endpoint<'_> {
        fn read(&self) -> windows::core::Result<State> {
            Ok(self.state.get())
        }

        fn set_level(&self, level: f32) -> windows::core::Result<()> {
            self.state.set(State {
                level,
                ..self.before_set()
            });
            Ok(())
        }

        fn set_mute(&self, muted: bool) -> windows::core::Result<()> {
            self.state.set(State {
                muted,
                ..self.before_set()
            });
            Ok(())
        }
    }

    fn link() -> Link {
        Link {
            signal: Arc::new(Signal::default()),
            wake: mpsc::sync_channel(1).0,
            done: mpsc::channel().1,
            envelope: Envelope::new(Duration::from_millis(80)),
            discard_before: None,
        }
    }

    const INITIAL: State = State {
        level: 0.41,
        muted: false,
    };

    #[test]
    fn pending_mute_survives_a_level_change_beyond_the_discard_guard() {
        let mut link = link();
        let now = Instant::now();
        link.signal
            .target
            .store(u64::from(1f32.to_bits()), Ordering::Release);
        link.update(now).unwrap();
        let event = now + Duration::from_secs(1);
        assert!(!link.gated(event));
        link.signal.changed(
            INITIAL,
            State {
                muted: true,
                ..INITIAL
            },
        );
        link.signal.changed(
            INITIAL,
            State {
                level: 0.5,
                ..INITIAL
            },
        );
        assert!(link.update(event).unwrap());
        let late = event + Duration::from_millis(150);
        assert!(link.gated(late));
        let mut pcm = 0.25f32.to_le_bytes();
        link.correct(&mut pcm, late, 0, true);
        assert_eq!(f32::from_le_bytes(pcm), 0.);
    }

    #[test]
    fn stale_muted_capture_is_silent_even_after_the_unmute_ramp() {
        let mut link = link();
        let now = Instant::now();
        let muted = State {
            muted: true,
            ..INITIAL
        };
        link.signal.changed(muted, INITIAL);
        link.signal
            .target
            .store(1u64 << 32 | u64::from(1f32.to_bits()), Ordering::Release);
        assert!(link.update(now).unwrap());
        let boundary = link.discard_before.unwrap();
        let late = now + Duration::from_secs(1);
        assert!(!link.gated(late));
        let mut packet = 0.5f32.to_le_bytes();
        link.correct(&mut packet, late, boundary - 1, false);
        assert_eq!(f32::from_le_bytes(packet), 0.);
        packet = 0.5f32.to_le_bytes();
        link.correct(&mut packet, late, boundary, false);
        assert_eq!(f32::from_le_bytes(packet), 0.5);
    }

    #[test]
    fn level_rounding_never_skips_a_transition_to_or_from_silence() {
        let signal = Signal::default();
        let zero = State {
            level: 0.,
            ..INITIAL
        };
        let quiet = State {
            level: 0.00005,
            ..INITIAL
        };
        let steam = Endpoint::new(&signal, zero);
        let dongle = Endpoint::new(&signal, zero);
        let mut done = signal.changes();
        for endpoint in [&steam, &dongle] {
            for state in [quiet, zero] {
                endpoint.external(state);
                assert_eq!(
                    synchronize(&steam, &dongle, &signal, &mut done, Some((zero, zero))).unwrap(),
                    (state, state)
                );
            }
        }
    }

    #[test]
    fn late_usb_level_follows_through_without_replaying_gain_or_changing_mute() {
        let signal = Signal::default();
        let mut done = signal.changes();
        let steam = Endpoint::new(
            &signal,
            State {
                level: 0.41001,
                ..INITIAL
            },
        );
        let dongle = Endpoint::new(&signal, INITIAL);
        let initial = synchronize(&steam, &dongle, &signal, &mut done, None).unwrap();
        assert_ne!(initial.0.level, initial.1.level);
        let quiet = State {
            level: 0.12,
            ..INITIAL
        };
        // The hardware settles after the first read, without notifying the renderer.
        dongle.state.set(quiet);
        dongle.during_set.set(Some(INITIAL));
        steam.state.set(State {
            muted: true,
            ..initial.0
        });
        let pair = synchronize(&steam, &dongle, &signal, &mut done, Some(initial)).unwrap();
        assert_eq!(pair.0.level, quiet.level);
        assert!(pair.0.muted);
        assert_eq!(pair.1, quiet);
        assert_eq!(dongle.during_set.get(), Some(INITIAL));
        // A manual Steam change racing a second readback wins on that endpoint.
        let manual = State {
            level: 0.09,
            muted: true,
        };
        steam.state.set(manual);
        dongle.state.set(INITIAL);
        let pair = synchronize(&steam, &dongle, &signal, &mut done, Some(pair)).unwrap();
        assert_eq!(pair, (manual, INITIAL));
        assert_eq!(
            synchronize(&steam, &dongle, &signal, &mut done, Some(pair)).unwrap(),
            pair
        );
        assert_eq!(dongle.during_set.get(), Some(INITIAL));
    }

    #[test]
    fn missed_readbacks_fence_old_packets_and_cannot_release_a_newer_mute() {
        let signal = Signal::default();
        let first = signal.publish_gain(0, None, 4.).unwrap();
        assert_eq!(signal.publish_gain(first, Some(first), 4.), Some(first));
        let silent = signal.publish_gain(first, Some(first), 0.).unwrap();
        assert_eq!(silent >> 32, 1);
        assert!(signal.discard.swap(false, Ordering::AcqRel));
        let resumed = signal.publish_gain(silent, Some(silent), 4.).unwrap();
        assert_eq!(resumed >> 32, 2);
        assert!(signal.discard.swap(false, Ordering::AcqRel));
        signal.changed(
            INITIAL,
            State {
                muted: true,
                ..INITIAL
            },
        );
        assert_eq!(signal.publish_gain(resumed, Some(resumed), 4.), None);
        assert_eq!(signal.target.load(Ordering::Acquire) as u32, 0);
    }

    #[test]
    fn opening_the_room_adopts_the_hardware_despite_an_earlier_steam_edit() {
        let signal = Signal::default();
        let mut done = signal.changes();
        let steam = Endpoint::new(
            &signal,
            State {
                muted: true,
                ..INITIAL
            },
        );
        steam.external(State {
            level: 0.8,
            muted: false,
        });
        let quiet = State {
            level: 0.15,
            muted: true,
        };
        let dongle = Endpoint::new(&signal, quiet);
        for previous in [None, Some((quiet, quiet))] {
            let pair = synchronize(&steam, &dongle, &signal, &mut done, previous).unwrap();
            assert_eq!(pair, (quiet, quiet));
        }
    }

    #[test]
    fn a_newer_external_edit_survives_a_setter_already_in_flight() {
        for from_steam in [true, false] {
            for mute in [true, false] {
                let initial = State {
                    muted: mute,
                    ..INITIAL
                };
                let requested = State {
                    level: if mute { initial.level } else { 0.80 },
                    muted: false,
                };
                let latest = State {
                    level: if mute { initial.level } else { 0.15 },
                    ..initial
                };
                let signal = Signal::default();
                let steam = Endpoint::new(&signal, initial);
                let dongle = Endpoint::new(&signal, initial);
                let mut done = signal.changes();
                let (first, last) = if from_steam {
                    (&steam, &dongle)
                } else {
                    (&dongle, &steam)
                };
                first.external(requested);
                last.during_set.set(Some(latest));
                let previous = Some((initial, initial));
                synchronize(&steam, &dongle, &signal, &mut done, previous).unwrap();
                assert!(last.during_set.get().is_none());
                assert_eq!(last.state.get(), requested);
                let pair = synchronize(&steam, &dongle, &signal, &mut done, previous).unwrap();
                assert_eq!(pair, (latest, latest));
            }
        }
    }

    #[test]
    fn a_new_level_during_mute_cancels_the_older_setter() {
        let signal = Signal::default();
        let steam = Endpoint::new(&signal, INITIAL);
        let dongle = Endpoint::new(&signal, INITIAL);
        let mut done = signal.changes();
        steam.external(State {
            level: 0.8,
            muted: true,
        });
        dongle.during_set.set(Some(State {
            level: 0.15,
            ..INITIAL
        }));
        let previous = Some((INITIAL, INITIAL));
        synchronize(&steam, &dongle, &signal, &mut done, previous).unwrap();
        let expected = State {
            level: 0.15,
            muted: true,
        };
        assert_eq!(dongle.state.get(), expected);
        assert_eq!(
            synchronize(&steam, &dongle, &signal, &mut done, previous).unwrap(),
            (expected, expected)
        );
    }

    #[test]
    fn stalled_start_relinquishes_writes_before_the_next_session() {
        let mut old = link();
        let signal = old.signal.clone();
        let (_ready, started) = mpsc::channel();
        let (_held, done) = mpsc::channel();
        old.done = done;
        assert!(old.wait_ready(started, Duration::ZERO).is_err());
        assert!(signal.stop.load(Ordering::Acquire));
        let changed = State {
            level: 0.6,
            ..INITIAL
        };
        let steam = Endpoint::new(&signal, INITIAL);
        let dongle = Endpoint::new(&signal, changed);
        synchronize(&steam, &dongle, &signal, &mut [0; 2], None).unwrap();
        assert_eq!(steam.state.get(), INITIAL);
        let next = link();
        synchronize(&steam, &dongle, &next.signal, &mut [0; 2], None).unwrap();
        assert_eq!(steam.state.get(), changed);
    }

    #[test]
    fn successive_edits_before_a_rise_keep_the_known_gain() {
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let mut e = Envelope::new(Duration::from_millis(80));
        for (t, gain) in [(0, 4f32), (300, 8.), (310, 10.)] {
            e.update(u64::from(gain.to_bits()), ms(t), false);
        }
        assert!(e.valid_since <= ms(295));
        assert_eq!(e.gain(ms(295)), 4.);
    }

    #[test]
    fn missed_volume_drop_then_rise_cannot_boost_the_queued_packet() {
        let mut link = link();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let token = |revision: u64, gain: f32| revision << 32 | u64::from(gain.to_bits());
        link.signal.target.store(token(0, 9.), Ordering::Release);
        link.update(start).unwrap();
        assert_eq!(link.envelope.gain(at(990)), 9.);
        // The worker publishes both changes while the renderer sleeps.
        link.signal.target.store(token(1, 1.), Ordering::Release);
        link.signal.target.store(token(2, 9.), Ordering::Release);
        let old = qpc_hns().unwrap() - 1_700_000;
        for now in [1180, 1181, 1320] {
            let mut pcm = 0.25f32.to_le_bytes();
            link.correct(&mut pcm, at(now), old - (now - 1180) * 10_000, false);
            assert_eq!(f32::from_le_bytes(pcm), 0.25);
            if now == 1180 {
                link.update(at(now)).unwrap();
                assert_eq!(link.envelope.valid_since, at(now));
                assert_eq!(link.envelope.gain(at(1259)), 1.);
            }
        }
        assert_eq!(link.envelope.gain(at(1320)), 9.);
    }

    #[test]
    fn one_delayed_change_stays_at_the_lower_gain_until_the_guard_expires() {
        for (old, new) in [(9f32, 1f32), (1., 9.)] {
            let mut link = link();
            let start = Instant::now();
            link.signal
                .target
                .store(u64::from(old.to_bits()), Ordering::Release);
            link.update(start).unwrap();
            link.signal
                .target
                .store(1u64 << 32 | u64::from(new.to_bits()), Ordering::Release);
            let now = start + Duration::from_millis(1180);
            link.update(now).unwrap();
            let mut pcm = 0.25f32.to_le_bytes();
            link.correct(&mut pcm, now, qpc_hns().unwrap() - 1_700_000, false);
            assert_eq!(f32::from_le_bytes(pcm), 0.25);
            assert_eq!(link.envelope.gain(now + Duration::from_millis(79)), 1.);
            assert_eq!(link.envelope.gain(now + Duration::from_millis(140)), new);
        }
    }

    #[test]
    fn a_capture_older_than_two_gain_changes_is_never_boosted() {
        let mut link = link();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        for (rev, ms, gain) in [(0u64, 0, 1f32), (1, 1000, 8.), (2, 1150, 9.)] {
            link.signal
                .target
                .store(rev << 32 | u64::from(gain.to_bits()), Ordering::Release);
            link.update(at(ms)).unwrap();
        }
        let mut pcm = 0.25f32.to_le_bytes();
        let old = qpc_hns().unwrap() - 1_700_000;
        link.correct(&mut pcm, at(1160), old, false);
        assert_eq!(f32::from_le_bytes(pcm), 0.25);
        let mut current = 0.0625f32.to_le_bytes();
        link.correct(&mut current, at(2000), qpc_hns().unwrap(), false);
        assert_eq!(f32::from_le_bytes(current), 0.0625 * 9.);
    }

    #[test]
    fn hardware_sliders_and_mute_resolve_independently() {
        let old = State {
            level: 0.41,
            muted: false,
        };
        let level = State { level: 0.25, ..old };
        let mute = State { muted: true, ..old };
        let signal = Signal::default();
        let zero = signal.changes();
        assert_eq!(physical_goal(old, zero, zero), old);
        assert_eq!(reflected_goal(level, mute, zero, zero, zero, None), mute);
        signal.changed(old, level);
        signal.changed(old, mute);
        let changes = signal.changes();
        assert_eq!(
            physical_goal(mute, changes, zero),
            State {
                muted: true,
                ..level
            }
        );
        let physical = State {
            level: 0.50,
            ..mute
        };
        signal.changed(mute, physical);
        assert_eq!(physical_goal(physical, signal.changes(), zero), physical);
    }

    #[test]
    fn second_steam_edit_survives_the_first_hardware_acknowledgement() {
        let original = State {
            level: 0.5,
            muted: true,
        };
        let a = State {
            level: 0.314,
            ..original
        };
        let rounded_a = State {
            level: 0.31,
            ..original
        };
        let b = State {
            level: 0.126,
            ..original
        };
        let signal = Signal::default();
        let initial = signal.changes();
        signal.changed(original, a);
        let captured_a = signal.changes();
        assert_eq!(physical_goal(original, captured_a, initial), a);
        signal.changed(a, b);
        let captured_b = signal.changes();
        assert_eq!(
            reflected_goal(
                b,
                rounded_a,
                captured_a,
                captured_b,
                initial,
                Some((original, original))
            ),
            b
        );
        assert_eq!(physical_goal(rounded_a, captured_b, captured_a), b);
        let rounded_b = State {
            level: 0.13,
            ..original
        };
        assert_eq!(
            reflected_goal(
                b,
                rounded_b,
                captured_b,
                captured_b,
                captured_a,
                Some((b, rounded_a))
            ),
            rounded_b
        );
        assert_eq!(physical_goal(rounded_b, captured_b, captured_b), rounded_b);
    }

    #[test]
    fn steam_gain_is_bounded_and_stale_frames_never_receive_a_new_boost() {
        let s = State {
            level: 0.25,
            muted: false,
        };
        for db in [-4.3637_f32, -10.5086, -20.9899, -34.7547] {
            assert!((gain_for(s, s, db) * 10f32.powf(db / 20.) - 1.).abs() < 0.00001);
        }
        for db in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 20.] {
            assert_eq!(gain_for(s, s, db), 0.);
        }
        for silent in [
            State { level: 0., ..s },
            State {
                level: f32::NAN,
                ..s
            },
            State { muted: true, ..s },
        ] {
            assert_eq!(gain_for(silent, s, -40.), 0.);
            assert_eq!(gain_for(s, silent, -40.), 0.);
        }
        assert!(gain_for(s, s, -96.) < 64.);

        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let token = |rev: u64, gain: f32| rev << 32 | u64::from(gain.to_bits());
        let mut e = Envelope::new(Duration::from_millis(100));
        e.update(token(0, 3.), start, false);
        assert_eq!(e.gain(ms(99)), 0.);
        assert_eq!(e.gain(ms(160)), 3.);
        e.update(token(1, 12.), ms(200), false);
        assert_eq!(e.gain(ms(250)), 3.);
        e.update(token(2, 2.), ms(260), false);
        assert_eq!(e.gain(ms(330)), 2.);
        assert_eq!(e.gain(ms(420)), 2.);
        e.update(token(3, 0.), ms(430), true);
        e.update(token(4, 12.), ms(440), true);
        assert_eq!(e.gain(ms(535)), 0.);
        assert!(e.gain(ms(550)) < 3.);
        assert_eq!(e.gain(ms(610)), 12.);
    }

    #[test]
    #[ignore = "requires an explicitly selected idle Steam Streaming Speakers endpoint"]
    fn steam_loopback_gain() -> super::super::Result<()> {
        let Ok(id) = std::env::var("NTPODS_TEST_STEAM_ENDPOINT") else {
            return Ok(());
        };
        wasapi::initialize_mta().ok()?;
        let steam = wasapi::DeviceEnumerator::new()?.get_device(&id)?;
        assert_eq!(
            steam.get_interface_friendlyname()?,
            "Steam Streaming Speakers"
        );
        assert!(super::super::endpoint::measured_steam_driver(&steam));
        let sessions = steam
            .get_iaudiosessionmanager()?
            .get_audiosessionenumerator()?;
        for i in 0..sessions.get_count()? {
            let session = sessions.get_session(i)?;
            assert_ne!(
                session.get_state()?,
                wasapi::SessionState::Active,
                "Stop playback and the spatial room before measuring"
            );
        }
        let volume = endpoint(&steam)?;
        let original = volume.read()?;
        assert!(
            !original.muted && original.level > 0.05,
            "The Steam endpoint must begin unmuted"
        );

        struct Restore(IAudioEndpointVolume, State);
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe {
                    let _ = self.0.SetMasterVolumeLevelScalar(self.1.level, &CONTEXT);
                    let _ = self.0.SetMute(self.1.muted, &CONTEXT);
                }
            }
        }
        let restore = Restore(volume.clone(), original);
        let signal = Arc::new(Signal::default());
        let (wake, events) = mpsc::sync_channel(1);
        let _watch = Watch::open(DeviceEnumerator::new()?.get_device(&id)?, &signal, &wake)?;
        // Exercise the real COM notification path independently of the PCM measurement.
        unsafe { volume.SetMasterVolumeLevelScalar(original.level * 0.5, std::ptr::null())? };
        events.recv_timeout(Duration::from_secs(2))?;
        let edit = signal.changes();
        assert_eq!(
            physical_goal(original, edit, [0; 2]).level,
            volume.read()?.level
        );
        unsafe { volume.SetMute(true, std::ptr::null())? };
        events.recv_timeout(Duration::from_secs(2))?;
        assert!(physical_goal(original, signal.changes(), edit).muted);
        let external = signal.changes();
        unsafe {
            volume.SetMasterVolumeLevelScalar(original.level, &CONTEXT)?;
            volume.SetMute(false, &CONTEXT)?;
        }
        assert!(events.recv_timeout(Duration::from_millis(150)).is_err());
        assert_eq!(external, signal.changes());
        let measure = |label| -> super::super::Result<f64> {
            let (levels, _) = super::super::measure_ingress(&steam)?;
            let mean = levels.iter().map(|(amp, _)| amp).sum::<f64>() / levels.len() as f64;
            println!(
                "{label}: {:?}, dB {:.4}, mean marker amplitude {mean:.8}",
                volume.read()?,
                unsafe { volume.GetMasterVolumeLevel()? }
            );
            Ok(mean)
        };
        let baseline = measure("baseline")?;
        let baseline_db = unsafe { volume.GetMasterVolumeLevel()? };
        for factor in [0.75, 0.5, 0.25, 0.1, 0.02, 0.] {
            unsafe { volume.SetMasterVolumeLevelScalar(original.level * factor, &CONTEXT)? };
            let amplitude = measure("lowered")?;
            let s = volume.read()?;
            let db = unsafe { volume.GetMasterVolumeLevel()? };
            let compensated = amplitude * f64::from(gain_for(s, s, db));
            let source = baseline * 10f64.powf(-f64::from(baseline_db) / 20.);
            if db >= -36. {
                assert!((compensated / source - 1.).abs() < 0.08);
            } else {
                assert!(compensated < source);
            }
        }
        unsafe {
            volume.SetMasterVolumeLevelScalar(original.level * 0.25, &CONTEXT)?;
        }
        unsafe { volume.SetMute(true, &CONTEXT)? };
        let muted = measure("muted")?;
        let state = volume.read()?;
        assert_eq!(
            muted
                * f64::from(gain_for(state, state, unsafe {
                    volume.GetMasterVolumeLevel()?
                })),
            0.
        );
        drop(restore);
        let repeat = measure("restored")?;
        assert_eq!(
            volume.read()?,
            original,
            "Steam volume or mute did not restore"
        );
        assert!(
            baseline > 0.0002 && baseline < 0.00045,
            "Unexpected source level"
        );
        assert!((repeat / baseline - 1.).abs() < 0.08);
        Ok(())
    }
}
