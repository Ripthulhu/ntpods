use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    mpsc::{self, SyncSender},
};
use std::thread::{self, JoinHandle};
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

fn read(endpoint: &IAudioEndpointVolume) -> windows::core::Result<State> {
    unsafe {
        Ok(State {
            level: endpoint.GetMasterVolumeLevelScalar()?,
            muted: endpoint.GetMute()?.as_bool(),
        })
    }
}

const STEAM: u32 = 1;
const DONGLE: u32 = 2;
const PHYSICAL_BIT: u32 = 1 << 31;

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

fn write(
    endpoint: &IAudioEndpointVolume,
    before: State,
    goal: State,
) -> windows::core::Result<State> {
    let current = read(endpoint)?;
    let level = current.level == before.level
        && (current.level - goal.level).abs() > 0.0001
        && (0.0..=1.0).contains(&goal.level);
    let mute = current.muted == before.muted && current.muted != goal.muted;
    unsafe {
        if mute && goal.muted {
            endpoint.SetMute(true, &CONTEXT)?;
        }
        if level {
            endpoint.SetMasterVolumeLevelScalar(goal.level, &CONTEXT)?;
        }
        if mute && !goal.muted {
            endpoint.SetMute(false, &CONTEXT)?;
        }
    }
    // The USB endpoint may round a requested scalar to a hardware step.
    read(endpoint)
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
    fn changed(&self, side: u32, before: State, after: State) {
        if before == after {
            return;
        }
        let revision = self.sequence.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        let stamp = u64::from(revision) << 32
            | if side == DONGLE {
                u64::from(PHYSICAL_BIT)
            } else {
                0
            };
        if before.level != after.level {
            self.level
                .fetch_max(stamp | u64::from(after.level.to_bits()), Ordering::AcqRel);
        }
        if before.muted != after.muted {
            self.mute
                .fetch_max(stamp | u64::from(after.muted), Ordering::AcqRel);
        }
        let edge = before.silent() != after.silent();
        if edge {
            self.discard.store(true, Ordering::Release);
        }
        let _ = self
            .target
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
                let gain = if after.silent() { -0.0f32 } else { -1.0f32 };
                Some(((old >> 32).wrapping_add(1) << 32) | u64::from(gain.to_bits()))
            });
    }
    fn changes(&self) -> [u64; 2] {
        [
            self.level.load(Ordering::Acquire),
            self.mute.load(Ordering::Acquire),
        ]
    }
}

// A source edit may arrive between the physical setter and its rounded readback.
// Keep the actual user request for each field until that revision is acknowledged.
fn physical_goal(dongle: State, changes: [u64; 2], done: [u64; 2]) -> State {
    let from_steam = |i: usize| changes[i] != done[i] && changes[i] as u32 & PHYSICAL_BIT == 0;
    State {
        level: if from_steam(0) {
            f32::from_bits(changes[0] as u32)
        } else {
            dongle.level
        },
        muted: if from_steam(1) {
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
    startup: bool,
) -> State {
    let reflect = |i: usize| changes[i] == current[i] && (startup || changes[i] != done[i]);
    State {
        level: if reflect(0) {
            actual.level
        } else {
            steam.level
        },
        muted: if reflect(1) {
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
    side: u32,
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
                self.signal.changed(self.side, before, after);
                let _ = self.wake.try_send(());
            }
        }
        Ok(())
    }
}

struct Watch(IAudioEndpointVolume, IAudioEndpointVolumeCallback);

impl Watch {
    fn open(
        device: Device,
        side: u32,
        signal: &Arc<Signal>,
        wake: &SyncSender<()>,
    ) -> super::Result<Self> {
        let volume = endpoint(&device)?;
        let cb: IAudioEndpointVolumeCallback = Callback {
            side,
            observed: AtomicU64::new(packed(read(&volume)?)),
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

fn monitor(
    ids: [String; 2],
    signal: &Arc<Signal>,
    wake: &SyncSender<()>,
    events: mpsc::Receiver<()>,
    started: SyncSender<()>,
) -> super::Result<()> {
    let enumerator = DeviceEnumerator::new()?;
    let steam = Watch::open(enumerator.get_device(&ids[0])?, STEAM, signal, wake)?;
    let dongle = Watch::open(enumerator.get_device(&ids[1])?, DONGLE, signal, wake)?;
    let mut done = signal.changes();
    let mut startup = Some(started);
    loop {
        let token = signal.target.load(Ordering::Acquire);
        if signal.stop.load(Ordering::Acquire) {
            return Ok(());
        }
        let changes = signal.changes();
        let s = read(&steam.0)?;
        let d = read(&dongle.0)?;
        let mut actual = d;
        if startup.is_none() {
            let goal = physical_goal(d, changes, done);
            if goal != d {
                actual = write(&dongle.0, d, goal)?;
            }
        }
        let goal = reflected_goal(
            s,
            actual,
            changes,
            signal.changes(),
            done,
            startup.is_some(),
        );
        let reflected = if s != goal {
            write(&steam.0, s, goal)?
        } else {
            s
        };
        let db = unsafe { steam.0.GetMasterVolumeLevel()? };
        let gain = gain_for(reflected, actual, db);
        // If a user edit arrived during these COM calls its callback owns the newer state.
        let _ = signal.target.compare_exchange(
            token,
            (token & !u64::from(u32::MAX)) | u64::from(gain.to_bits()),
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        done = changes;
        if let Some(ready) = startup.take() {
            let _ = ready.send(());
        }
        if events.recv().is_err() {
            return Ok(());
        }
    }
}

pub(super) struct Link {
    signal: Arc<Signal>,
    wake: SyncSender<()>,
    worker: Option<JoinHandle<()>>,
    envelope: Envelope,
}

impl Link {
    pub(super) fn start(source: &Device, sink: &Device, guard: Duration) -> super::Result<Self> {
        let ids = [source.get_id()?, sink.get_id()?];
        let (wake, events) = mpsc::sync_channel(1);
        let (ready, started) = mpsc::sync_channel(1);
        let signal = Arc::new(Signal::default());
        let worker_signal = signal.clone();
        let worker_wake = wake.clone();
        let worker = thread::Builder::new()
            .name("spatial-volume".into())
            .spawn(move || {
                if wasapi::initialize_mta().is_ok() {
                    if let Err(error) = monitor(ids, &worker_signal, &worker_wake, events, ready) {
                        eprintln!("Spatial volume: {error}");
                        worker_signal.failed.store(true, Ordering::Release);
                    }
                    wasapi::deinitialize();
                }
            })?;
        let link = Self {
            signal,
            wake,
            worker: Some(worker),
            envelope: Envelope::new(guard),
        };
        started
            .recv()
            .map_err(|_| "Could not bind the selected spatial volume endpoints")?;
        Ok(link)
    }

    pub(super) fn update(&mut self, now: Instant) -> super::Result<bool> {
        if self.signal.failed.load(Ordering::Acquire) {
            return Err("The spatial volume endpoint is unavailable".into());
        }
        let discard = self.signal.discard.swap(false, Ordering::AcqRel);
        let token = self.signal.target.load(Ordering::Acquire);
        if discard || !f32::from_bits(token as u32).is_sign_negative() {
            self.envelope.update(token, now, discard);
        }
        Ok(discard)
    }

    pub(super) fn correct(&self, pcm: &mut [u8], now: Instant, timestamp: u64, invalid_time: bool) {
        let current = f32::from_bits(self.signal.target.load(Ordering::Acquire) as u32).abs();
        let mut gain = self.envelope.gain(now).min(current);
        if gain > 1. {
            // A stalled reader can receive packets from before the most recent gain change.
            let age = (!invalid_time && timestamp != 0)
                .then(qpc_hns)
                .flatten()
                .and_then(|qpc| qpc.checked_sub(timestamp))
                .map(|age| Duration::from_nanos(age.saturating_mul(100)));
            gain = gain.min(
                age.and_then(|age| now.checked_sub(age))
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
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Envelope {
    token: u64,
    start: f32,
    target: f32,
    rise: Instant,
    guard: Duration,
}

impl Envelope {
    fn new(guard: Duration) -> Self {
        Self {
            token: u64::MAX,
            start: 0.,
            target: 0.,
            rise: Instant::now(),
            guard,
        }
    }
    fn update(&mut self, token: u64, now: Instant, discard: bool) {
        if token == self.token && !discard {
            return;
        }
        let previous = self.gain(now);
        self.token = token;
        self.target = f32::from_bits(token as u32).abs();
        self.start = if discard {
            0.
        } else {
            previous.min(self.target)
        };
        self.rise = now + self.guard;
    }
    fn gain(&self, now: Instant) -> f32 {
        let ramp = (now.saturating_duration_since(self.rise).as_secs_f32() / 0.050).min(1.);
        self.start + (self.target - self.start) * ramp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(reflected_goal(level, mute, zero, zero, zero, true), mute);
        signal.changed(STEAM, old, level);
        signal.changed(DONGLE, old, mute);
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
        signal.changed(DONGLE, mute, physical);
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
        signal.changed(STEAM, original, a);
        let captured_a = signal.changes();
        assert_eq!(physical_goal(original, captured_a, initial), a);
        signal.changed(STEAM, a, b);
        let captured_b = signal.changes();
        assert_eq!(
            reflected_goal(b, rounded_a, captured_a, captured_b, initial, false),
            b
        );
        assert_eq!(physical_goal(rounded_a, captured_b, captured_a), b);
        let rounded_b = State {
            level: 0.13,
            ..original
        };
        assert_eq!(
            reflected_goal(b, rounded_b, captured_b, captured_b, captured_a, false),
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
        let original = read(&volume)?;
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
        let _watch = Watch::open(
            DeviceEnumerator::new()?.get_device(&id)?,
            STEAM,
            &signal,
            &wake,
        )?;
        // Exercise the real COM notification path independently of the PCM measurement.
        unsafe { volume.SetMasterVolumeLevelScalar(original.level * 0.5, std::ptr::null())? };
        events.recv_timeout(Duration::from_secs(2))?;
        let edit = signal.changes();
        assert_eq!(
            physical_goal(original, edit, [0; 2]).level,
            read(&volume)?.level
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
                read(&volume)?,
                unsafe { volume.GetMasterVolumeLevel()? }
            );
            Ok(mean)
        };
        let baseline = measure("baseline")?;
        let baseline_db = unsafe { volume.GetMasterVolumeLevel()? };
        for factor in [0.75, 0.5, 0.25, 0.1, 0.02, 0.] {
            unsafe { volume.SetMasterVolumeLevelScalar(original.level * factor, &CONTEXT)? };
            let amplitude = measure("lowered")?;
            let s = read(&volume)?;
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
        let state = read(&volume)?;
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
            read(&volume)?,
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
