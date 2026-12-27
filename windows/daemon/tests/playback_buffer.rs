//! Exercise the production buffer owner without Windows devices or Bluetooth.
#![cfg(feature = "experimental-playback")]
#![allow(dead_code)]

use ntpods_ipc::Snapshot;
use protocol::StreamState;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "../src/playback/adaptive.rs"]
mod adaptive;
#[path = "../src/playback/buffer.rs"]
mod buffer;
#[path = "../src/connection_request.rs"]
mod connection_request;
#[path = "../src/playback/fractional.rs"]
mod fractional;
#[path = "../src/mic_lifecycle.rs"]
mod mic_lifecycle;
#[path = "../src/playback/selection.rs"]
mod selection;

#[derive(Debug, PartialEq)]
enum Event {
    Preflight,
    Control(u16),
    Clock(u32, u32),
    Rate(i32),
    CancelClock,
    Reopen(u16),
    Start,
    Published(Option<u16>, bool, String),
}

#[derive(Default)]
struct Hardware {
    events: Vec<Event>,
    generation: u32,
    phase: u32,
    fail_reopen: bool,
    fail_start: bool,
    fail_control: Option<u16>,
    fail_apply_reopen: bool,
    fail_preflight: bool,
    queued_delay: Option<u16>,
    reopen_delay: Option<u16>,
    poll_busy: bool,
    poll_error: Option<io::ErrorKind>,
    suspend_on_poll: bool,
    suspend_pending: bool,
    swipe_counts: Option<[u64; 5]>,
}

type SharedHardware = Arc<Mutex<Hardware>>;

#[derive(Default)]
struct TestClock(AtomicU64);

impl TestClock {
    fn elapsed(&self) -> Duration {
        Duration::from_millis(self.0.load(Ordering::Relaxed))
    }

    fn set_ms(&self, ms: u64) {
        self.0.store(ms, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Tracker {
    epoch: u64,
    primary: u64,
    reading: Option<(u64, u16)>,
}

impl Tracker {
    fn buffer_counts(&self) -> [u64; 5] {
        [0; 5]
    }

    fn buffer_epoch(&self) -> u64 {
        self.epoch
    }

    fn buffer_primary(&self) -> u64 {
        self.primary
    }

    fn buffer_reading(&self) -> Option<(u64, u16)> {
        self.reading
    }
}

#[derive(Clone)]
struct Ctx {
    state: Arc<Mutex<Snapshot>>,
    playback_buffer: Arc<Mutex<Option<Arc<buffer::Active>>>>,
    mic_preference: Arc<Mutex<()>>,
    mic_demand: Arc<Mutex<mic_lifecycle::Demand>>,
    auto_mode: Arc<AtomicBool>,
    shutting_down: Arc<AtomicBool>,
    user_disconnected: Arc<AtomicBool>,
    wants_reconnect: Arc<AtomicBool>,
    remote_audio: Arc<AtomicBool>,
    capture_active: Arc<AtomicBool>,
    mic_on: Arc<AtomicBool>,
    hq_mic_quiet: Arc<AtomicBool>,
    mic_clock: Arc<TestClock>,
    head_tracking: Arc<Mutex<Tracker>>,
    shutdown_cleanup_failed: Arc<AtomicBool>,
    hardware: SharedHardware,
}

impl Ctx {
    fn new(hardware: SharedHardware) -> Self {
        Self {
            state: Arc::new(Mutex::new(Snapshot {
                connected: true,
                playback_native_driver: true,
                playback_state: "ready".into(),
                playback_game_mode: Some(true),
                playback_delay_reporting: true,
                playback_delay_tenths_ms: Some(1500),
                ..Snapshot::default()
            })),
            playback_buffer: Arc::default(),
            mic_preference: Arc::default(),
            mic_demand: Arc::default(),
            auto_mode: Arc::default(),
            shutting_down: Arc::default(),
            user_disconnected: Arc::default(),
            wants_reconnect: Arc::default(),
            remote_audio: Arc::default(),
            capture_active: Arc::default(),
            mic_on: Arc::default(),
            hq_mic_quiet: Arc::new(AtomicBool::new(true)),
            mic_clock: Arc::default(),
            head_tracking: Arc::default(),
            shutdown_cleanup_failed: Arc::default(),
            hardware,
        }
    }

    fn mac(&self) -> u64 {
        1
    }

    fn push_state(&self) {
        let state = self.state.lock().unwrap();
        self.hardware.lock().unwrap().events.push(Event::Published(
            state.playback_buffer_target_ms,
            state.playback_buffer_error.is_some(),
            state.playback_state.clone(),
        ));
    }
}

fn log(_: &str) {}

mod device_models {
    pub fn pro_three_9b47(model: &str, firmware: &str) -> bool {
        model == "A3063" && firmware == "9B47"
    }
}

mod media {
    pub fn allows_windows_audio(ctx: &super::Ctx) -> bool {
        !ctx.remote_audio.load(super::Ordering::Acquire)
    }
}

fn persist_preference(_: &str, _: &[u8]) -> io::Result<()> {
    panic!("Playback buffer tests must inject persistence instead of writing user preferences")
}

mod bt {
    pub fn audio_request_is_current(intent: u64) -> bool {
        intent == 7
    }
}

#[path = "../src/aap"]
mod aap {
    const HEADER: [u8; 4] = [4, 0, 4, 0];
    mod microphone;
    pub use microphone::{for_each_au, is_audio_packet};

    pub fn device_control_command(id: u8, value: u32) -> [u8; 11] {
        let value = value.to_le_bytes();
        [4, 0, 4, 0, 9, 0, id, value[0], value[1], value[2], value[3]]
    }
}

mod driver {
    use super::*;

    pub struct Driver(pub SharedHardware);

    impl Driver {
        pub fn send_playback_control(&self, data: &[u8]) -> io::Result<()> {
            assert_eq!(&data[..7], &[4, 0, 4, 0, 9, 0, 0x0B]);
            let value = u16::from_le_bytes(data[7..9].try_into().unwrap());
            let mut hardware = self.0.lock().unwrap();
            hardware.events.push(Event::Control(value));
            if hardware.fail_control == Some(value) {
                Err(io::Error::other("control write failed"))
            } else {
                Ok(())
            }
        }
    }
}

mod render {
    use super::*;

    pub struct Render(pub SharedHardware);
    pub struct ClockStatus {
        pub generation: u32,
        pub phase: u32,
    }

    impl Render {
        pub fn swipe_counts(&self, generation: u32) -> Option<[u64; 5]> {
            let hardware = self.0.lock().unwrap();
            hardware.swipe_counts.filter(|_| generation == hardware.generation)
        }

        pub fn clock(&self) -> io::Result<ClockStatus> {
            let hardware = self.0.lock().unwrap();
            Ok(ClockStatus {
                generation: hardware.generation,
                phase: hardware.phase,
            })
        }

        pub fn set_clock(&self, generation: u32, interval: u32, delta: u32) -> io::Result<()> {
            let mut hardware = self.0.lock().unwrap();
            assert_eq!(generation, hardware.generation);
            hardware.events.push(Event::Clock(interval, delta));
            hardware.phase = 2;
            Ok(())
        }

        pub fn set_rate(&self, generation: u32, ppm: i32) -> io::Result<()> {
            let mut hardware = self.0.lock().unwrap();
            if generation != hardware.generation && ppm == 0 {
                return Ok(());
            }
            assert_eq!(generation, hardware.generation);
            assert!((-1000..=1000).contains(&ppm));
            assert!(!matches!(hardware.phase, 1 | 2));
            hardware.events.push(Event::Rate(ppm));
            Ok(())
        }

        pub fn cancel_clock(&self, generation: u32) -> io::Result<()> {
            let mut hardware = self.0.lock().unwrap();
            if generation != hardware.generation {
                return Ok(());
            }
            hardware.events.push(Event::CancelClock);
            hardware.phase = 5;
            Ok(())
        }
    }
}

mod codec {
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum Mode {
        Aac,
        Eld,
    }
}

mod protocol {
    #[derive(Clone, Copy)]
    pub enum StreamState {
        Streaming,
        Open,
    }
}

mod session {
    use super::*;

    pub struct Session {
        pub gaming_supported: Option<bool>,
        pub mode: super::codec::Mode,
        pub eld_aus: usize,
        pub delay_serial: u64,
        pub delay_report: Option<u16>,
        pub delay_reporting: bool,
        pub flush_ms: u16,
        pub hardware: SharedHardware,
    }

    impl Session {
        pub fn ready_for_reprime_with_flush(
            &mut self,
            _expected: protocol::StreamState,
            expected_flush_ms: u16,
        ) -> io::Result<bool> {
            Ok(self.mode == codec::Mode::Eld
                && self.flush_ms == expected_flush_ms
                && self.poll()?
                && self.coordination_allows_playback())
        }

        pub fn coordination_allows_playback(&self) -> bool {
            !self.hardware.lock().unwrap().suspend_pending
        }

        pub fn poll(&mut self) -> io::Result<bool> {
            let mut hardware = self.hardware.lock().unwrap();
            if let Some(kind) = hardware.poll_error {
                return Err(io::Error::from(kind));
            }
            if let Some(delay) = hardware.queued_delay.take() {
                self.delay_serial = self.delay_serial.wrapping_add(1);
                self.delay_report = Some(delay);
            }
            if hardware.suspend_on_poll {
                hardware.suspend_pending = true;
            }
            Ok(!hardware.poll_busy)
        }

        pub fn check_flush_support(&self) -> io::Result<()> {
            let mut hardware = self.hardware.lock().unwrap();
            hardware.events.push(Event::Preflight);
            if hardware.fail_preflight {
                Err(io::Error::new(io::ErrorKind::Unsupported, "older driver"))
            } else {
                Ok(())
            }
        }

        pub fn reopen_media(&mut self, timeout: u16) -> io::Result<()> {
            let mut hardware = self.hardware.lock().unwrap();
            hardware.events.push(Event::Reopen(timeout));
            if (timeout == 200 && hardware.fail_reopen)
                || (timeout != 200 && hardware.fail_apply_reopen)
            {
                Err(io::Error::new(
                    io::ErrorKind::ConnectionReset,
                    "reopen failed",
                ))
            } else {
                self.delay_report = hardware.reopen_delay;
                if self.delay_report.is_some() {
                    self.delay_serial = self.delay_serial.wrapping_add(1);
                }
                self.flush_ms = timeout;
                Ok(())
            }
        }

        pub fn restore_media_timeout(&mut self) -> io::Result<()> {
            if self.flush_ms != 200 {
                self.reopen_media(200)?;
            }
            Ok(())
        }

        pub(super) fn start(&mut self) -> io::Result<()> {
            let mut hardware = self.hardware.lock().unwrap();
            hardware.events.push(Event::Start);
            if hardware.fail_start {
                Err(io::Error::other("restored START failed"))
            } else {
                Ok(())
            }
        }
    }
}

#[test]
fn short_trials_share_the_transport_floor_and_stay_on_the_original_clock() {
    for (target, replace_producer) in [(15, false), (30, true)] {
        let hardware = Arc::new(Mutex::new(Hardware {
            generation: u32::MAX,
            ..Default::default()
        }));
        let ctx = Ctx::new(hardware.clone());
        let render = render::Render(hardware.clone());
        let mut session = session::Session {
            gaming_supported: None,
            mode: codec::Mode::Eld,
            eld_aus: 1,
            delay_serial: 1,
            delay_report: Some(1500),
            delay_reporting: true,
            flush_ms: 200,
            hardware: hardware.clone(),
        };
        let mut stream = buffer::Stream::new(&ctx, 1, 7, driver::Driver(hardware.clone()), false);
        stream.started(&render).unwrap();
        std::thread::sleep(Duration::from_millis(501));
        assert!(stream.can_restart());
        assert_eq!(stream.continuity_target(u32::MAX), Some(150));
        assert!(stream
            .ready_for_reprime(&mut session, u32::MAX, StreamState::Streaming)
            .unwrap());
        buffer::set(&ctx, Some(target), Some(150), || true);
        assert!(!stream.can_restart());
        assert!(!stream
            .ready_for_reprime(&mut session, u32::MAX, StreamState::Streaming)
            .unwrap());
        assert!(stream.poll(&mut session, &render).unwrap());
        assert_eq!(session.flush_ms, 60);
        session.start().unwrap();
        stream.started(&render).unwrap();
        std::thread::sleep(Duration::from_millis(501));
        assert!(!stream.poll(&mut session, &render).unwrap());
        assert!(hardware
            .lock()
            .unwrap()
            .events
            .contains(&Event::Control(target)));
        session.delay_serial += 1;
        session.delay_report = Some(0);
        assert!(!stream.poll(&mut session, &render).unwrap());
        session.delay_serial += 1;
        if replace_producer {
            hardware.lock().unwrap().generation = 0;
            session.delay_report = Some(100);
            assert!(stream.poll(&mut session, &render).is_err());
        } else {
            session.delay_report = Some(1490);
            assert!(!stream.poll(&mut session, &render).unwrap());
        }
        assert!(!stream.can_restart());
        assert_eq!(stream.continuity_target(u32::MAX), None);
        assert!(!stream
            .ready_for_reprime(&mut session, u32::MAX, StreamState::Streaming)
            .unwrap());
        stream
            .cleanup_before(&render, || session.restore_media_timeout())
            .unwrap();
        assert_eq!(session.flush_ms, 200);
        let events = &hardware.lock().unwrap().events;
        assert!(events.contains(&Event::Control(150)));
        assert!(!events
            .iter()
            .any(|e| matches!(e, Event::Clock(..) | Event::CancelClock)));
    }
}

fn settled_game_hold(target: u16) -> (Ctx, render::Render, session::Session, buffer::Stream) {
    game_hold(target, None, 1, false)
}

fn begin_game_request(
    target: u16,
    adaptive: Option<bool>,
    eld_aus: usize,
    fractional: bool,
) -> (Ctx, render::Render, session::Session, buffer::Stream) {
    let hardware = SharedHardware::default();
    let ctx = Ctx::new(hardware.clone());
    if fractional {
        let mut state = ctx.state.lock().unwrap();
        state.model = "A3063".into();
        state.firmware = "9B47".into();
    }
    ctx.state.lock().unwrap().playback_game_target_ms = Some(target);
    ctx.state.lock().unwrap().playback_game_adaptive = adaptive;
    let render = render::Render(hardware.clone());
    let mut session = session::Session {
        gaming_supported: Some(true),
        mode: codec::Mode::Eld,
        eld_aus,
        delay_serial: u64::MAX - 1,
        delay_report: Some(1500),
        delay_reporting: true,
        flush_ms: 200,
        hardware: hardware.clone(),
    };
    let mut stream = buffer::Stream::new(&ctx, 1, 7, driver::Driver(hardware.clone()), fractional);
    stream.prepare(&mut session, &render).unwrap();
    assert_eq!(
        stream.entering_game_with_short_primer(&session),
        matches!(target, 30 | 60) && eld_aus == 1
    );
    session.start().unwrap();
    stream.started(&render).unwrap();
    std::thread::sleep(Duration::from_millis(501));
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert_eq!(stream.continuity_target(0), None);
    assert!(!stream.entering_game_with_short_primer(&session));
    (ctx, render, session, stream)
}

fn game_hold(
    target: u16,
    adaptive: Option<bool>,
    eld_aus: usize,
    fractional: bool,
) -> (Ctx, render::Render, session::Session, buffer::Stream) {
    let (ctx, render, mut session, mut stream) =
        begin_game_request(target, adaptive, eld_aus, fractional);
    let hardware = &ctx.hardware;
    session.delay_serial = u64::MAX;
    session.delay_report = Some(match (target, eld_aus) {
        (30 | 60, 1) => target * 10,
        _ => 1400,
    });
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert_eq!(stream.continuity_target(0), None);
    std::thread::sleep(Duration::from_millis(501));
    assert_eq!(stream.continuity_target(0), Some(target));
    assert_eq!(stream.continuity_target(1), None);
    assert!(!hardware
        .lock()
        .unwrap()
        .events
        .iter()
        .any(|e| matches!(e, Event::Clock(..))));
    (ctx, render, session, stream)
}

#[test]
fn settled_eld_steers_the_same_stream_and_stops_on_a_late_microphone_packet() {
    use fractional::Source;
    let (ctx, render, session, mut stream) = game_hold(15, Some(false), 1, true);
    ctx.hardware.lock().unwrap().events.clear();
    let sample = |stream: &mut buffer::Stream, now| {
        ctx.mic_clock.set_ms(now);
        stream.sample_receiver(&session, &render, 0, true)
    };
    // A brief microphone preference poll must not consume the first renewal.
    {
        let _poll = ctx.mic_preference.lock().unwrap();
        assert_eq!(sample(&mut stream, 501).ppm, 0);
        assert!(!buffer::feedback_requested(&ctx));
    }
    let initial = sample(&mut stream, 510);
    assert_eq!((initial.source, initial.ppm), (Source::Initial, 88));
    assert!(buffer::feedback_requested(&ctx));
    for slot in 0..25 {
        let now = 610 + slot * 200;
        ctx.head_tracking.lock().unwrap().reading = Some((now, 140));
        assert_eq!(sample(&mut stream, now).wx_ms, Some(140));
    }
    let feedback = sample(&mut stream, 5510);
    assert_eq!((feedback.source, feedback.ppm), (Source::Feedback, -1000));
    assert!(buffer::feedback_requested(&ctx));
    ctx.hq_mic_quiet.store(false, Ordering::Release);
    assert_eq!(sample(&mut stream, 5520).ppm, 0);
    assert!(!buffer::feedback_requested(&ctx));
    assert_eq!(
        ctx.hardware.lock().unwrap().events,
        [Event::Rate(88), Event::Rate(-1000), Event::Rate(0)]
    );
    stream.cleanup(&render).unwrap();
}

#[test]
fn motion_feedback_expires_without_sends_and_keeps_sampling_at_zero_ppm() {
    use fractional::Source;
    let (ctx, render, session, mut stream) = game_hold(15, Some(false), 1, true);
    let sample = |stream: &mut buffer::Stream, now| {
        ctx.mic_clock.set_ms(now);
        stream.sample_receiver(&session, &render, 0, true)
    };
    assert!(!buffer::feedback_requested(&ctx));
    assert_eq!(sample(&mut stream, 501).source, Source::Initial);
    ctx.mic_clock.set_ms(800);
    assert!(buffer::feedback_requested(&ctx));
    ctx.mic_clock.set_ms(801);
    assert!(!buffer::feedback_requested(&ctx));
    assert_eq!(sample(&mut stream, 5501).source, Source::Fallback);
    assert!(buffer::feedback_requested(&ctx));
    for slot in 0..25 {
        let now = 5601 + slot * 200;
        ctx.head_tracking.lock().unwrap().reading = Some((now, 20));
        sample(&mut stream, now);
    }
    let reading = sample(&mut stream, 10501);
    assert_eq!((reading.source, reading.ppm), (Source::Feedback, 0));
    assert!(buffer::feedback_requested(&ctx));
    stream.cleanup(&render).unwrap();
    assert!(!buffer::feedback_requested(&ctx));
}

#[test]
fn motion_feedback_follows_the_current_owner_and_render_generation() {
    let (ctx, render, session, mut stream) = game_hold(15, Some(false), 1, true);
    ctx.mic_clock.set_ms(501);
    stream.sample_receiver(&session, &render, 0, true);
    assert!(buffer::feedback_requested(&ctx));
    ctx.remote_audio.store(true, Ordering::Release);
    assert!(!buffer::feedback_requested(&ctx));
    ctx.remote_audio.store(false, Ordering::Release);
    ctx.wants_reconnect.store(true, Ordering::Release);
    assert!(!buffer::feedback_requested(&ctx));
    ctx.wants_reconnect.store(false, Ordering::Release);
    assert!(buffer::feedback_requested(&ctx));
    stream.clear_feedback();
    assert!(!buffer::feedback_requested(&ctx));
    stream.sample_receiver(&session, &render, 0, true);
    assert!(buffer::feedback_requested(&ctx));
    stream.sample_receiver(&session, &render, 1, true);
    assert!(!buffer::feedback_requested(&ctx));
    stream.cleanup(&render).unwrap();
}

#[test]
fn replacement_playback_does_not_inherit_the_previous_motion_lease() {
    let (ctx, render, session, mut first) = game_hold(15, Some(false), 1, true);
    ctx.mic_clock.set_ms(501);
    first.sample_receiver(&session, &render, 0, true);
    assert!(buffer::feedback_requested(&ctx));
    let next = buffer::Stream::new(&ctx, 1, 7, driver::Driver(ctx.hardware.clone()), true);
    assert!(!buffer::feedback_requested(&ctx));
    drop(first);
    assert!(ctx.playback_buffer.lock().unwrap().is_some());
    assert!(!buffer::feedback_requested(&ctx));
    drop(next);
    assert!(ctx.playback_buffer.lock().unwrap().is_none());
}

fn accepted_gap(
    stream: &mut buffer::Stream,
    session: &mut session::Session,
    render: &render::Render,
    at: Instant,
    gap_ms: u64,
) -> bool {
    stream.accepted(session, 0, at);
    stream.accepted(session, 0, at + Duration::from_millis(gap_ms));
    stream
        .refill_if_needed(session, render, 0, false, || Ok(true))
        .unwrap()
}

#[test]
fn game_30_uses_one_finite_correction_without_changing_the_stream_or_fractional_rate() {
    check_game_correction(30, 1500, 110);
}

#[test]
fn game_60_corrects_a_high_report_and_preserves_a_fresh_zero_until_settled() {
    check_game_correction(60, 1400, 70);
}

fn check_game_correction(target: u16, report: u16, drift: u32) {
    let (ctx, render, mut session, mut stream) = begin_game_request(target, Some(false), 1, true);
    // A cached value and a newer invalid report cannot steer the source.
    session.delay_report = Some(report);
    assert!(!stream.poll(&mut session, &render).unwrap());
    session.delay_serial = u64::MAX;
    session.delay_report = Some(0);
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert_eq!(ctx.hardware.lock().unwrap().phase, 0);
    session.delay_serial = 0;
    session.delay_report = Some(report);
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert!(ctx.hardware.lock().unwrap().events.contains(&Event::Clock(11, drift)));
    assert_eq!(stream.continuity_target(0), None);
    assert_eq!(stream.fixed_eld_pacing(&session, 0, Instant::now()), None);
    session.delay_serial += 1;
    session.delay_report = Some(0);
    ctx.hardware.lock().unwrap().phase = 3;
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert!(!stream.refill_if_needed(&mut session, &render, 0, false, || Ok(true)).unwrap());
    std::thread::sleep(Duration::from_millis(510));
    assert_eq!(stream.continuity_target(0), Some(target));
    assert_eq!(stream.fixed_eld_pacing(&session, 0, Instant::now()), Some(target));
    assert_eq!(stream.fixed_eld_pacing(&session, 1, Instant::now()), None);
    session.eld_aus = 2;
    assert_eq!(stream.fixed_eld_pacing(&session, 0, Instant::now()), None);
    session.eld_aus = 1;
    session.mode = codec::Mode::Aac;
    assert_eq!(stream.fixed_eld_pacing(&session, 0, Instant::now()), None);
    session.mode = codec::Mode::Eld;
    ctx.mic_clock.set_ms(10000);
    stream.sample_receiver(&session, &render, 0, true);
    assert!(!buffer::feedback_requested(&ctx));
    assert!(stream.refill_if_needed(&mut session, &render, 0, false, || Ok(true)).unwrap());
    assert_eq!(stream.fixed_eld_pacing(&session, 0, Instant::now()), None);
    assert!(!stream.poll(&mut session, &render).unwrap());
    stream.cleanup_before(&render, || session.restore_media_timeout()).unwrap();
    let events = std::mem::take(&mut ctx.hardware.lock().unwrap().events);
    assert_eq!(
        events.into_iter().filter(|e| !matches!(e, Event::Published(..))).collect::<Vec<_>>(),
        [Event::Preflight, Event::Reopen(60), Event::Start, Event::Control(target),
         Event::Clock(11, drift), Event::CancelClock, Event::Control(150), Event::Reopen(200)]
    );
}

#[test]
fn game_30_missing_report_keeps_transport_and_ignores_late_feedback() {
    let (ctx, render, mut session, mut stream) = begin_game_request(30, Some(false), 1, false);
    std::thread::sleep(Duration::from_millis(2010));
    session.delay_serial = u64::MAX;
    session.delay_report = Some(1400);
    assert!(!stream.poll(&mut session, &render).unwrap());
    std::thread::sleep(Duration::from_millis(510));
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert_eq!(stream.continuity_target(0), Some(30));
    assert_eq!(stream.fixed_eld_pacing(&session, 0, Instant::now()), Some(30));
    assert_eq!(session.flush_ms, 60);
    assert!(!ctx.hardware.lock().unwrap().events.iter().any(|e| matches!(e, Event::Clock(..))));
    stream.cleanup_before(&render, || session.restore_media_timeout()).unwrap();
    assert!(ctx.hardware.lock().unwrap().events.contains(&Event::Control(150)));
    assert_eq!(session.flush_ms, 200);
}

#[test]
fn game_30_timeout_preserves_a_new_zero_for_guarded_recovery() {
    let (_, render, mut session, mut stream) = begin_game_request(30, Some(false), 1, false);
    session.delay_serial = u64::MAX;
    session.delay_report = Some(0);
    assert!(!stream.poll(&mut session, &render).unwrap());
    std::thread::sleep(Duration::from_millis(2010));
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert!(!stream.refill_if_needed(&mut session, &render, 0, false, || Ok(true)).unwrap());
    std::thread::sleep(Duration::from_millis(510));
    assert!(stream.refill_if_needed(&mut session, &render, 0, false, || Ok(true)).unwrap());
    stream.cleanup(&render).unwrap();
}

#[test]
fn phone_takeover_prevents_or_cancels_the_game_slowdown() {
    for (target, drift, in_progress) in [
        (30, 100, false),
        (30, 100, true),
        (60, 70, false),
        (60, 70, true),
    ] {
        let (ctx, render, mut session, mut stream) =
            begin_game_request(target, Some(false), 1, false);
        session.delay_serial = u64::MAX;
        session.delay_report = Some(1400);
        if in_progress {
            assert!(!stream.poll(&mut session, &render).unwrap());
        }
        ctx.remote_audio.store(true, Ordering::Release);
        assert!(!stream.poll(&mut session, &render).unwrap());
        let events = std::mem::take(&mut ctx.hardware.lock().unwrap().events);
        assert_eq!(events.contains(&Event::Clock(11, drift)), in_progress);
        assert_eq!(events.contains(&Event::CancelClock), in_progress);
        stream.cleanup(&render).unwrap();
    }
}

#[test]
fn adaptive_30_stages_at_60_and_changes_both_ways_on_one_channel() {
    let (ctx, render, mut session, mut stream) = begin_game_request(30, Some(true), 1, true);
    assert_eq!(ctx.state.lock().unwrap().playback_buffer_target_ms, Some(60));
    let at = Instant::now();
    for (target, report, interval, drift) in [(60, 1500, 11, 80), (30, 600, 11, 20), (60, 300, 9, 20)] {
        session.delay_serial = session.delay_serial.wrapping_add(1);
        session.delay_report = Some(report);
        assert!(!stream.poll(&mut session, &render).unwrap());
        assert!(ctx.hardware.lock().unwrap().events.contains(&Event::Clock(interval, drift)));
        ctx.hardware.lock().unwrap().phase = 3;
        assert!(!stream.poll(&mut session, &render).unwrap());
        std::thread::sleep(Duration::from_millis(510));
        assert_eq!(stream.continuity_target(0), Some(target));
        assert_eq!(stream.fixed_eld_pacing(&session, 0, Instant::now()), None);
        if report == 1500 {
            for tick in 0..=6000 {
                stream.accepted(&session, 0, at + Duration::from_millis(1000 + tick * 10));
            }
            assert!(stream.refill_if_needed(&mut session, &render, 0, false, || Ok(true)).unwrap());
        } else if target == 30 {
            assert!(accepted_gap(&mut stream, &mut session, &render, at + Duration::from_secs(65), 35));
        }
    }
    assert_eq!(ctx.state.lock().unwrap().playback_game_target_ms, Some(30));
    assert_eq!(session.flush_ms, 60);
    stream.cleanup_before(&render, || session.restore_media_timeout()).unwrap();
    let events = std::mem::take(&mut ctx.hardware.lock().unwrap().events);
    assert_eq!(
        events.into_iter().filter(|e| !matches!(e, Event::Published(..))).collect::<Vec<_>>(),
        [Event::Preflight, Event::Reopen(60), Event::Start, Event::Control(60),
         Event::Clock(11, 80), Event::CancelClock, Event::Control(30),
         Event::Clock(11, 20), Event::CancelClock, Event::Control(60),
         Event::Clock(9, 20), Event::CancelClock, Event::Control(150), Event::Reopen(200)]
    );
}

#[test]
fn adaptive_requests_keep_the_saved_minimum_and_wait_for_fresh_feedback_on_the_same_channel() {
    let (ctx, render, mut session, mut stream) = game_hold(15, Some(true), 1, false);
    let at = Instant::now();
    ctx.hardware.lock().unwrap().queued_delay = Some(1200);
    assert!(accepted_gap(&mut stream, &mut session, &render, at, 20));
    assert_eq!(
        ctx.state.lock().unwrap().playback_buffer_target_ms,
        Some(30)
    );
    assert_eq!(ctx.state.lock().unwrap().playback_game_target_ms, Some(15));
    stream.reset_adaptive();
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert_eq!(stream.continuity_target(0), None);
    assert!(!stream.can_restart());
    assert!(!mic_lifecycle::playback_allows_microphone(
        &ctx.state.lock().unwrap()
    ));
    session.delay_serial = session.delay_serial.wrapping_add(1);
    session.delay_report = Some(150);
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert_eq!(stream.continuity_target(0), None);
    std::thread::sleep(Duration::from_millis(501));
    assert_eq!(stream.continuity_target(0), Some(30));
    assert!(stream
        .ready_for_reprime(&mut session, 0, StreamState::Streaming)
        .unwrap());
    assert!(accepted_gap(
        &mut stream,
        &mut session,
        &render,
        at + Duration::from_secs(3),
        35
    ));
    assert_eq!(
        ctx.state.lock().unwrap().playback_buffer_target_ms,
        Some(60)
    );
    assert_eq!(session.flush_ms, 60);
    stream
        .cleanup_before(&render, || session.restore_media_timeout())
        .unwrap();
    assert_eq!(ctx.state.lock().unwrap().playback_game_target_ms, Some(15));
    assert_eq!(ctx.state.lock().unwrap().playback_buffer_target_ms, None);
    let events = std::mem::take(&mut ctx.hardware.lock().unwrap().events);
    assert_eq!(
        events
            .into_iter()
            .filter(|e| !matches!(e, Event::Published(..)))
            .collect::<Vec<_>>(),
        [
            Event::Preflight,
            Event::Reopen(60),
            Event::Start,
            Event::Control(15),
            Event::Control(30),
            Event::Control(60),
            Event::Control(150),
            Event::Reopen(200),
        ]
    );
}

#[test]
fn adaptive_failure_keeps_the_restore_guard_and_does_not_repeat_writes() {
    for failure in ["preflight", "write", "feedback"] {
        let (ctx, render, mut session, mut stream) = game_hold(15, Some(true), 1, false);
        {
            let mut hw = ctx.hardware.lock().unwrap();
            hw.poll_busy = failure == "preflight";
            hw.fail_control = (failure == "write").then_some(30);
        }
        let at = Instant::now();
        assert_eq!(
            accepted_gap(&mut stream, &mut session, &render, at, 20),
            failure != "preflight"
        );
        ctx.hardware.lock().unwrap().poll_busy = false;
        if failure == "feedback" {
            std::thread::sleep(Duration::from_millis(2001));
            assert!(!stream.poll(&mut session, &render).unwrap());
        }
        std::thread::sleep(Duration::from_millis(501));
        assert!(!accepted_gap(
            &mut stream,
            &mut session,
            &render,
            at + Duration::from_secs(5),
            35
        ));
        let requested = if failure == "feedback" { 30 } else { 15 };
        assert_eq!(
            ctx.state.lock().unwrap().playback_buffer_target_ms,
            Some(requested)
        );
        assert_eq!(stream.continuity_target(0), Some(requested));
        assert!(!stream.can_restart());
        stream
            .cleanup_before(&render, || session.restore_media_timeout())
            .unwrap();
        let events = &ctx.hardware.lock().unwrap().events;
        assert_eq!(
            events.iter().filter(|e| **e == Event::Control(30)).count(),
            usize::from(failure != "preflight")
        );
        assert!(!events.contains(&Event::Control(60)));
        assert!(events.contains(&Event::Control(150)));
        assert!(events.contains(&Event::Reopen(200)));
    }
}

#[test]
fn adaptive_changes_require_opt_in_and_single_unit_eld_packets() {
    for (enabled, units) in [(None, 1), (Some(false), 1), (Some(true), 2)] {
        let (ctx, render, mut session, mut stream) = game_hold(30, enabled, units, false);
        assert!(!accepted_gap(
            &mut stream,
            &mut session,
            &render,
            Instant::now(),
            35
        ));
        assert!(!ctx
            .hardware
            .lock()
            .unwrap()
            .events
            .contains(&Event::Control(60)));
        stream
            .cleanup_before(&render, || session.restore_media_timeout())
            .unwrap();
    }
}

#[test]
fn game_reprime_keeps_the_trial_owned_and_only_settled_holds_can_park() {
    let (ctx, render, mut session, mut stream) = settled_game_hold(30);
    let ready = |session: &mut session::Session| {
        stream
            .ready_for_reprime(session, 0, StreamState::Streaming)
            .unwrap()
    };
    assert!(!stream.can_restart());
    assert!(stream.can_park(0));
    assert!(!stream.can_park(1));
    assert!(ready(&mut session));
    assert!(!stream
        .ready_for_reprime(&mut session, 1, StreamState::Streaming)
        .unwrap());
    session.flush_ms = 200;
    assert!(!ready(&mut session));
    session.flush_ms = 60;
    ctx.state.lock().unwrap().playback_game_target_ms = Some(15);
    assert!(!ready(&mut session));
    ctx.state.lock().unwrap().playback_game_target_ms = Some(30);
    for flag in [
        &ctx.mic_on,
        &ctx.capture_active,
        &ctx.remote_audio,
        &ctx.wants_reconnect,
    ] {
        flag.store(true, Ordering::Release);
        assert!(!stream.can_park(0));
        assert!(!ready(&mut session));
        flag.store(false, Ordering::Release);
    }
    {
        let _pending = ctx.mic_preference.lock().unwrap();
        assert!(!ready(&mut session));
    }
    ctx.hardware.lock().unwrap().suspend_on_poll = true;
    assert!(!ready(&mut session));
    {
        let mut hw = ctx.hardware.lock().unwrap();
        hw.suspend_on_poll = false;
        hw.suspend_pending = false;
    }
    assert!(stream
        .ready_for_reprime(&mut session, 0, StreamState::Open)
        .unwrap());
    stream.started(&render).unwrap();
    assert!(!stream.can_park(0));
    assert!(!stream
        .ready_for_reprime(&mut session, 0, StreamState::Streaming)
        .unwrap());
    assert_eq!(
        ctx.state.lock().unwrap().playback_buffer_target_ms,
        Some(30)
    );
    assert!(!stream.can_restart());
    stream
        .cleanup_before(&render, || session.restore_media_timeout())
        .unwrap();
    assert!(ctx
        .hardware
        .lock()
        .unwrap()
        .events
        .contains(&Event::Control(150)));
}

#[test]
fn fixed_60_reprime_keeps_the_short_primer_without_an_extra_refill() {
    let (ctx, render, mut session, mut stream) = settled_game_hold(60);
    ctx.hardware.lock().unwrap().events.clear();
    for state in [StreamState::Streaming, StreamState::Open] {
        assert!(stream.ready_for_reprime(&mut session, 0, state).unwrap());
    }
    session.start().unwrap();
    assert_eq!(stream.fixed_eld_pacing(&session, 0, Instant::now()), Some(60));
    stream.after_reprime(&session, 0);
    stream.started(&render).unwrap();
    let now = Instant::now();
    assert_eq!(stream.fixed_eld_pacing(&session, 0, now), None);
    assert_eq!(stream.fixed_eld_pacing(&session, 0, now + Duration::from_secs(1)), Some(60));
    assert_eq!(ctx.hardware.lock().unwrap().events, [Event::Start]);
    stream.cleanup_before(&render, || session.restore_media_timeout()).unwrap();
}

#[test]
fn game_parking_restores_before_suspend_and_prepares_again_on_sound() {
    let (ctx, render, mut session, mut stream) = settled_game_hold(30);
    let quiet = Some([310, 0, 310, 0, 0]);
    {
        let mut hw = ctx.hardware.lock().unwrap();
        hw.events.clear();
        hw.reopen_delay = Some(1500);
        hw.swipe_counts = quiet;
    }
    session.flush_ms = 200;
    assert!(!stream.ready_for_park(&mut session, &render, 0, quiet).unwrap());
    session.flush_ms = 60;
    assert!(!stream.ready_for_park(&mut session, &render, 1, quiet).unwrap());
    assert!(!stream.ready_for_park(&mut session, &render, 0, None).unwrap());
    ctx.hardware.lock().unwrap().swipe_counts = Some([311, 0, 310, 1, 0]);
    assert!(!stream.ready_for_park(&mut session, &render, 0, quiet).unwrap());
    ctx.hardware.lock().unwrap().swipe_counts = quiet;
    assert!(ctx.hardware.lock().unwrap().events.is_empty());

    assert!(!stream.ready_for_park(&mut session, &render, 0, quiet).unwrap());
    assert_eq!(stream.continuity_target(0), None);
    assert!(!stream.ready_for_park(&mut session, &render, 0, quiet).unwrap());
    assert_eq!(ctx.hardware.lock().unwrap().events, [Event::Control(150)]);
    std::thread::sleep(Duration::from_millis(501));
    let quiet = Some([370, 0, 370, 0, 0]);
    ctx.hardware.lock().unwrap().swipe_counts = quiet;
    assert!(stream.ready_for_park(&mut session, &render, 0, quiet).unwrap());
    stream.cleanup_before(&render, || session.restore_media_timeout()).unwrap();
    assert_eq!(session.flush_ms, 200);
    assert_eq!(ctx.state.lock().unwrap().playback_buffer_target_ms, None);

    stream.prepare(&mut session, &render).unwrap();
    session.start().unwrap();
    stream.started(&render).unwrap();
    assert!(!stream.can_park(0));
    std::thread::sleep(Duration::from_millis(501));
    assert!(!stream.poll(&mut session, &render).unwrap());
    let events = std::mem::take(&mut ctx.hardware.lock().unwrap().events);
    assert_eq!(
        events.into_iter().filter(|e| !matches!(e, Event::Published(..))).collect::<Vec<_>>(),
        [Event::Control(150), Event::Reopen(200), Event::Preflight, Event::Reopen(60),
         Event::Start, Event::Control(30)]
    );
    stream.cleanup_before(&render, || session.restore_media_timeout()).unwrap();
}

#[test]
fn sound_during_the_park_restore_keeps_media_running_and_reapplies_the_target() {
    let (ctx, render, mut session, mut stream) = settled_game_hold(60);
    let quiet = Some([320, 0, 320, 0, 0]);
    ctx.hardware.lock().unwrap().swipe_counts = quiet;
    ctx.hardware.lock().unwrap().events.clear();
    assert!(!stream.ready_for_park(&mut session, &render, 0, quiet).unwrap());
    std::thread::sleep(Duration::from_millis(501));
    ctx.hardware.lock().unwrap().swipe_counts = Some([371, 0, 370, 1, 0]);
    assert!(!stream.ready_for_park(&mut session, &render, 0, quiet).unwrap());
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert_eq!(ctx.hardware.lock().unwrap().events, [Event::Control(150), Event::Control(60)]);
    stream.cleanup_before(&render, || session.restore_media_timeout()).unwrap();
}

#[test]
fn busy_microphone_poll_preserves_only_the_latest_empty_report() {
    for superseded in [false, true] {
        let (ctx, render, mut session, mut stream) = settled_game_hold(30);
        let idle = || Ok(ctx.mic_preference.try_lock().is_ok());
        session.delay_serial = 0;
        session.delay_report = Some(0);
        let poll = ctx.mic_preference.lock().unwrap();
        assert!(!stream.refill_if_needed(&mut session, &render, 0, false, idle).unwrap());
        drop(poll);
        if superseded {
            session.delay_serial += 1;
            session.delay_report = Some(250);
        }
        assert_eq!(
            stream.refill_if_needed(&mut session, &render, 0, false, idle).unwrap(),
            !superseded
        );
        stream.cleanup(&render).unwrap();
    }
}

#[test]
fn sustained_debt_or_a_new_zero_can_refill_once_on_the_same_channel() {
    for (target, debt) in [(15, true), (60, false)] {
        let (ctx, render, mut session, mut stream) = settled_game_hold(target);
        let refill = |stream: &mut buffer::Stream, session: &mut session::Session, debt| {
            stream
                .refill_if_needed(session, &render, 0, debt, || Ok(true))
                .unwrap()
        };
        session.delay_report = Some(0);
        assert!(!refill(&mut stream, &mut session, false));
        session.delay_serial = 0;
        ctx.hardware.lock().unwrap().queued_delay = Some(1350);
        assert!(!refill(&mut stream, &mut session, false));
        assert!(!stream
            .refill_if_needed(&mut session, &render, 0, true, || Ok(false))
            .unwrap());
        if !debt {
            session.delay_serial += 1;
            session.delay_report = Some(0);
        }
        assert!(refill(&mut stream, &mut session, debt));
        assert_eq!(stream.continuity_target(0), None);
        assert!(!stream.entering_game_with_short_primer(&session));
        assert!(!stream.poll(&mut session, &render).unwrap());
        session.delay_serial += 1;
        session.delay_report = Some(1200);
        assert!(!stream.poll(&mut session, &render).unwrap());
        assert!(ctx
            .hardware
            .lock()
            .unwrap()
            .events
            .contains(&Event::Clock(9, 30)));
        ctx.hardware.lock().unwrap().phase = 3;
        assert!(!stream.poll(&mut session, &render).unwrap());
        std::thread::sleep(Duration::from_millis(501));
        assert!(!stream.poll(&mut session, &render).unwrap());
        session.delay_serial += 1;
        session.delay_report = Some(1390);
        assert!(!stream.poll(&mut session, &render).unwrap());
        std::thread::sleep(Duration::from_millis(501));
        assert_eq!(stream.continuity_target(0), Some(target));
        assert_eq!(stream.fixed_eld_pacing(&session, 0, Instant::now()), (target == 60).then_some(60));
        session.delay_serial += 1;
        session.delay_report = Some(0);
        assert!(!refill(&mut stream, &mut session, true));
        assert_eq!(
            ctx.state.lock().unwrap().playback_buffer_target_ms,
            Some(target)
        );
        assert_eq!(session.flush_ms, 60);
        stream
            .cleanup_before(&render, || session.restore_media_timeout())
            .unwrap();
        let events = std::mem::take(&mut ctx.hardware.lock().unwrap().events);
        assert_eq!(
            events
                .into_iter()
                .filter(|e| !matches!(e, Event::Published(..)))
                .collect::<Vec<_>>(),
            [
                Event::Preflight,
                Event::Reopen(60),
                Event::Start,
                Event::Control(target),
                Event::Control(150),
                Event::Clock(9, 30),
                Event::CancelClock,
                Event::Control(target),
                Event::Control(150),
                Event::Reopen(200),
            ]
        );
    }
}

#[test]
fn an_overrun_after_a_live_refill_checks_the_new_start_without_reopening_again() {
    for target in [15, 30] {
        check_overrun_after_refill(target);
    }
}

fn check_overrun_after_refill(target: u16) {
    let (ctx, render, mut session, mut stream) = settled_game_hold(target);
    assert!(stream
        .refill_if_needed(&mut session, &render, 0, true, || Ok(true))
        .unwrap());
    // Reproduce a live refill, then another loss requiring a same-channel START.
    for pass in 0..2 {
        assert!(!stream.poll(&mut session, &render).unwrap());
        session.delay_serial = session.delay_serial.wrapping_add(1);
        session.delay_report = Some(if pass == 0 { 1500 } else { 80 });
        assert!(!stream.poll(&mut session, &render).unwrap());
        if pass == 1 {
            assert!(ctx
                .hardware
                .lock()
                .unwrap()
                .events
                .contains(&Event::Clock(9, 142)));
            ctx.hardware.lock().unwrap().phase = 3;
            assert!(!stream.poll(&mut session, &render).unwrap());
        }
        std::thread::sleep(Duration::from_millis(510));
        assert!(!stream.poll(&mut session, &render).unwrap());
        session.delay_serial = session.delay_serial.wrapping_add(1);
        session.delay_report = Some(if target == 30 { 300 } else { 1330 });
        assert!(!stream.poll(&mut session, &render).unwrap());
        std::thread::sleep(Duration::from_millis(510));
        assert_eq!(stream.continuity_target(0), Some(target));
        assert!(!stream
            .refill_if_needed(&mut session, &render, 0, true, || Ok(true))
            .unwrap());
        if pass == 0 {
            ctx.hardware.lock().unwrap().events.clear();
            stream.after_reprime(&session, 1);
            assert_eq!(stream.continuity_target(0), Some(target));
            stream.after_reprime(&session, 0);
            stream.started(&render).unwrap();
            assert_eq!(stream.continuity_target(0), None);
            assert!(!stream.poll(&mut session, &render).unwrap());
            assert!(ctx.hardware.lock().unwrap().events.is_empty());
            std::thread::sleep(Duration::from_millis(510));
        }
    }
    assert_eq!(
        ctx.hardware.lock().unwrap().events,
        [
            Event::Control(150),
            Event::Clock(9, 142),
            Event::CancelClock,
            Event::Control(target)
        ]
    );
    assert_eq!(session.flush_ms, 60);
    stream.cleanup(&render).unwrap();
}

#[test]
fn cancellation_or_a_failed_live_refill_keeps_the_previous_restore_obligation() {
    for fail_write in [false, true] {
        let (ctx, render, mut session, mut stream) = settled_game_hold(60);
        assert!(stream
            .refill_if_needed(&mut session, &render, 0, true, || Ok(true))
            .unwrap());
        if fail_write {
            ctx.hardware.lock().unwrap().fail_control = Some(150);
            assert!(stream.poll(&mut session, &render).is_err());
            ctx.hardware.lock().unwrap().fail_control = None;
        } else {
            buffer::set(&ctx, None, None, || true);
            assert!(!stream.poll(&mut session, &render).unwrap());
        }
        assert!(!stream
            .ready_for_reprime(&mut session, 0, StreamState::Streaming)
            .unwrap());
        let cleanup = stream.cleanup_before(&render, || session.restore_media_timeout());
        assert_eq!(cleanup.is_err(), fail_write);
        let events = &ctx.hardware.lock().unwrap().events;
        assert_eq!(
            events.iter().filter(|e| **e == Event::Control(150)).count(),
            if fail_write { 3 } else { 2 }
        );
        assert_eq!(
            events.iter().filter(|e| **e == Event::Control(60)).count(),
            1
        );
    }
}

#[test]
fn capture_during_adjustment_keeps_gate_until_restored_start_or_cleanup() {
    for failure in [None, Some("reopen"), Some("start"), Some("cleanup")] {
        let hardware = Arc::new(Mutex::new(Hardware::default()));
        let ctx = Ctx::new(hardware.clone());
        let render = render::Render(hardware.clone());
        let mut session = session::Session {
            gaming_supported: None,
            mode: codec::Mode::Eld,
            eld_aus: 1,
            delay_serial: 1,
            delay_report: Some(1500),
            delay_reporting: true,
            flush_ms: 200,
            hardware: hardware.clone(),
        };
        let mut stream = buffer::Stream::new(&ctx, 1, 7, driver::Driver(hardware.clone()), false);
        stream.started(&render).unwrap();
        std::thread::sleep(Duration::from_millis(501));
        buffer::set(&ctx, Some(60), Some(150), || true);
        assert_eq!(
            ctx.state.lock().unwrap().playback_buffer_target_ms,
            Some(60)
        );
        assert!(!mic_lifecycle::playback_allows_microphone(
            &ctx.state.lock().unwrap()
        ));
        assert!(stream.poll(&mut session, &render).unwrap());
        session.start().unwrap();
        stream.started(&render).unwrap();
        std::thread::sleep(Duration::from_millis(501));
        assert!(!stream.poll(&mut session, &render).unwrap());
        session.delay_report = Some(1500);
        session.delay_serial += 1;
        assert!(!stream.poll(&mut session, &render).unwrap());
        assert_eq!(hardware.lock().unwrap().phase, 2);

        ctx.capture_active.store(true, Ordering::Release);
        assert!(!stream.poll(&mut session, &render).unwrap());
        assert_eq!(hardware.lock().unwrap().phase, 5);
        assert!(!mic_lifecycle::playback_allows_microphone(
            &ctx.state.lock().unwrap()
        ));
        std::thread::sleep(Duration::from_millis(501));
        assert!(!stream.poll(&mut session, &render).unwrap());
        session.delay_serial += 1;
        assert!(!stream.poll(&mut session, &render).unwrap());
        std::thread::sleep(Duration::from_millis(501));

        {
            let mut hardware = hardware.lock().unwrap();
            assert!(hardware.events.contains(&Event::Control(150)));
            hardware.fail_reopen = failure == Some("reopen");
            hardware.fail_start = matches!(failure, Some("start" | "cleanup"));
            assert!(!hardware
                .events
                .iter()
                .any(|event| matches!(event, Event::Published(None, false, _))));
        }
        assert_eq!(
            ctx.state.lock().unwrap().playback_buffer_target_ms,
            Some(60)
        );
        assert!(!mic_lifecycle::playback_allows_microphone(
            &ctx.state.lock().unwrap()
        ));
        let restored = stream.poll(&mut session, &render).and_then(|reopened| {
            assert!(reopened);
            assert!(!mic_lifecycle::playback_allows_microphone(
                &ctx.state.lock().unwrap()
            ));
            session.start()?;
            assert!(!mic_lifecycle::playback_allows_microphone(
                &ctx.state.lock().unwrap()
            ));
            stream.started(&render).unwrap();
            Ok(())
        });
        if failure.is_none() {
            restored.unwrap();
            let state = ctx.state.lock().unwrap();
            assert_eq!(state.playback_buffer_target_ms, None);
            assert_eq!(state.playback_buffer_error, None);
            assert_eq!(state.playback_state, "ready");
            assert!(mic_lifecycle::playback_allows_microphone(&state));
        } else {
            assert!(restored.is_err());
            assert_eq!(
                ctx.state.lock().unwrap().playback_buffer_target_ms,
                Some(60)
            );
            assert!(!mic_lifecycle::playback_allows_microphone(
                &ctx.state.lock().unwrap()
            ));
            ctx.state.lock().unwrap().playback_state = "stopping".into();
            let cleanup = stream.cleanup_before(&render, || {
                assert_eq!(
                    ctx.state.lock().unwrap().playback_buffer_target_ms,
                    Some(60)
                );
                assert!(!mic_lifecycle::playback_allows_microphone(
                    &ctx.state.lock().unwrap()
                ));
                if failure == Some("cleanup") {
                    Err(io::Error::other("transport cleanup failed"))
                } else {
                    Ok(())
                }
            });
            assert_eq!(cleanup.is_err(), failure == Some("cleanup"));
            let mut state = ctx.state.lock().unwrap();
            assert_eq!(state.playback_state, "stopping");
            assert!(!mic_lifecycle::playback_allows_microphone(&state));
            assert_eq!(
                state.playback_buffer_target_ms,
                (failure == Some("cleanup")).then_some(60)
            );
            if failure == Some("cleanup") {
                state.playback_state = "ready".into();
                assert!(!mic_lifecycle::playback_allows_microphone(&state));
                state.playback_state = "stopping".into();
            }
            let events = &hardware.lock().unwrap().events;
            assert_eq!(
                events
                    .iter()
                    .filter(|event| **event == Event::Control(150))
                    .count(),
                2
            );
            assert!(!events.iter().any(
                |event| matches!(event, Event::Published(None, false, name) if name == "ready")
            ));
        }
        if failure == Some("cleanup") {
            assert!(stream.cleanup(&render).is_err());
            buffer::stop(&ctx);
            assert!(ctx.shutdown_cleanup_failed.load(Ordering::Acquire));
        } else {
            stream.cleanup(&render).unwrap();
        }
    }
}

#[test]
fn automatic_policy_restores_for_capture_then_reapplies_afterward() {
    let hardware = Arc::new(Mutex::new(Hardware::default()));
    let ctx = Ctx::new(hardware.clone());
    ctx.state.lock().unwrap().model = "A3064".into();
    let render = render::Render(hardware.clone());
    let mut session = session::Session {
        gaming_supported: None,
        mode: codec::Mode::Eld,
        eld_aus: 1,
        delay_serial: 1,
        delay_report: Some(1500),
        delay_reporting: true,
        flush_ms: 200,
        hardware: hardware.clone(),
    };
    let mut stream = buffer::Stream::new(&ctx, 1, 7, driver::Driver(hardware.clone()), false);
    stream.started(&render).unwrap();
    std::thread::sleep(Duration::from_millis(501));
    assert!(stream.poll(&mut session, &render).unwrap());
    assert_eq!(session.flush_ms, 60);
    assert!(stream.entering_game_with_short_primer(&session));
    session.start().unwrap();
    stream.started(&render).unwrap();
    std::thread::sleep(Duration::from_millis(501));
    {
        let mut hardware = hardware.lock().unwrap();
        hardware.queued_delay = Some(1400);
        hardware.poll_busy = true;
    }
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert!(!hardware
        .lock()
        .unwrap()
        .events
        .contains(&Event::Control(60)));
    hardware.lock().unwrap().poll_busy = false;
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert!(hardware
        .lock()
        .unwrap()
        .events
        .contains(&Event::Control(60)));
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert_eq!(hardware.lock().unwrap().phase, 0);
    session.delay_report = Some(0);
    session.delay_serial += 1;
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert_eq!(hardware.lock().unwrap().phase, 0);
    session.delay_report = Some(390);
    session.delay_serial += 1;
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert!(hardware
        .lock()
        .unwrap()
        .events
        .contains(&Event::Clock(9, 11)));
    hardware.lock().unwrap().phase = 3;
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert_eq!(
        ctx.state.lock().unwrap().playback_buffer_target_ms,
        Some(60)
    );

    ctx.capture_active.store(true, Ordering::Release);
    assert!(!stream.poll(&mut session, &render).unwrap());
    std::thread::sleep(Duration::from_millis(501));
    {
        let mut hardware = hardware.lock().unwrap();
        hardware.queued_delay = Some(1400);
        hardware.poll_busy = true;
    }
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert!(!hardware
        .lock()
        .unwrap()
        .events
        .contains(&Event::Control(150)));
    hardware.lock().unwrap().poll_busy = false;
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert!(hardware
        .lock()
        .unwrap()
        .events
        .contains(&Event::Control(150)));
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert_eq!(hardware.lock().unwrap().phase, 5);
    session.delay_report = Some(1290);
    session.delay_serial += 1;
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert!(hardware
        .lock()
        .unwrap()
        .events
        .contains(&Event::Clock(9, 21)));
    hardware.lock().unwrap().phase = 3;
    assert!(!stream.poll(&mut session, &render).unwrap());
    std::thread::sleep(Duration::from_millis(501));
    hardware.lock().unwrap().reopen_delay = Some(0);
    assert!(stream.poll(&mut session, &render).unwrap());
    assert_eq!(session.flush_ms, 200);
    assert!(!mic_lifecycle::playback_allows_microphone(
        &ctx.state.lock().unwrap()
    ));
    session.start().unwrap();
    stream.started(&render).unwrap();
    assert!(mic_lifecycle::playback_allows_microphone(
        &ctx.state.lock().unwrap()
    ));
    assert!(!stream.poll(&mut session, &render).unwrap());

    ctx.capture_active.store(false, Ordering::Release);
    std::thread::sleep(Duration::from_millis(501));
    assert!(stream.poll(&mut session, &render).unwrap());
    assert_eq!(session.flush_ms, 60);
    stream
        .cleanup_before(&render, || session.restore_media_timeout())
        .unwrap();
}

#[test]
fn automatic_policy_reapplies_after_zero_report_on_pause() {
    for outcome in [
        "fresh_report",
        "zero_timeout",
        "restore_failed",
        "shorter_delay",
    ] {
        let hardware = Arc::new(Mutex::new(Hardware::default()));
        let ctx = Ctx::new(hardware.clone());
        ctx.state.lock().unwrap().model = "A3063".into();
        let render = render::Render(hardware.clone());
        let mut session = session::Session {
            gaming_supported: None,
            mode: codec::Mode::Eld,
            eld_aus: 1,
            delay_serial: 1,
            delay_report: Some(0),
            delay_reporting: true,
            flush_ms: 200,
            hardware: hardware.clone(),
        };
        let mut stream = buffer::Stream::new(&ctx, 1, 7, driver::Driver(hardware.clone()), false);
        stream.started(&render).unwrap();
        std::thread::sleep(Duration::from_millis(501));
        assert!(!stream.poll(&mut session, &render).unwrap());
        assert!(hardware.lock().unwrap().events.is_empty());

        session.delay_report = Some(1500);
        session.delay_serial += 1;
        std::thread::sleep(Duration::from_millis(501));
        assert!(stream.poll(&mut session, &render).unwrap());
        assert_eq!(session.delay_report, None);
        session.start().unwrap();
        stream.started(&render).unwrap();
        std::thread::sleep(Duration::from_millis(501));
        assert!(!stream.poll(&mut session, &render).unwrap());
        session.delay_report = Some(380);
        session.delay_serial += 1;
        assert!(!stream.poll(&mut session, &render).unwrap());
        assert!(hardware
            .lock()
            .unwrap()
            .events
            .contains(&Event::Clock(9, 12)));
        hardware.lock().unwrap().phase = 3;
        assert!(!stream.poll(&mut session, &render).unwrap());

        {
            let mut hardware = hardware.lock().unwrap();
            hardware.reopen_delay = Some(0);
            hardware.fail_reopen = outcome == "restore_failed";
        }
        let restored = stream.cleanup_before(&render, || session.restore_media_timeout());
        assert_eq!(restored.is_err(), outcome == "restore_failed");
        if outcome == "restore_failed" {
            assert!(ctx.state.lock().unwrap().playback_buffer_error.is_some());
            session.delay_report = Some(1500);
            session.start().unwrap();
            stream.started(&render).unwrap();
            std::thread::sleep(Duration::from_millis(501));
            assert!(!stream.poll(&mut session, &render).unwrap());
            assert_eq!(
                hardware
                    .lock()
                    .unwrap()
                    .events
                    .iter()
                    .filter(|event| **event == Event::Reopen(60))
                    .count(),
                1
            );
            continue;
        }
        assert_eq!(session.delay_report, Some(0));
        assert_eq!(session.flush_ms, 200);
        assert_eq!(ctx.state.lock().unwrap().playback_buffer_target_ms, None);
        assert_eq!(ctx.state.lock().unwrap().playback_buffer_error, None);
        session.start().unwrap();
        stream.started(&render).unwrap();
        std::thread::sleep(Duration::from_millis(501));
        if outcome == "shorter_delay" {
            session.delay_report = Some(150);
            session.delay_serial += 1;
            assert!(stream.poll(&mut session, &render).unwrap());
            assert_eq!(ctx.state.lock().unwrap().playback_buffer_target_ms, Some(60));
            assert_eq!(
                hardware
                    .lock()
                    .unwrap()
                    .events
                    .iter()
                    .filter(|event| **event == Event::Reopen(60))
                    .count(),
                2
            );
            stream.cleanup_before(&render, || session.restore_media_timeout()).unwrap();
            continue;
        }

        assert!(stream.poll(&mut session, &render).unwrap());
        assert_eq!(session.flush_ms, 60);
        session.start().unwrap();
        stream.started(&render).unwrap();
        std::thread::sleep(Duration::from_millis(501));
        assert!(!stream.poll(&mut session, &render).unwrap());
        session.delay_report = Some(0);
        session.delay_serial += 1;
        assert!(!stream.poll(&mut session, &render).unwrap());
        assert_eq!(
            hardware
                .lock()
                .unwrap()
                .events
                .iter()
                .filter(|event| matches!(event, Event::Clock(_, _)))
                .count(),
            1
        );

        if outcome == "zero_timeout" {
            std::thread::sleep(Duration::from_millis(2001));
            assert!(stream.poll(&mut session, &render).unwrap());
            assert_eq!(session.flush_ms, 200);
            assert!(!mic_lifecycle::playback_allows_microphone(
                &ctx.state.lock().unwrap()
            ));
            session.start().unwrap();
            stream.started(&render).unwrap();
            assert_eq!(ctx.state.lock().unwrap().playback_buffer_target_ms, None);
            assert!(ctx.state.lock().unwrap().playback_buffer_error.is_some());
            assert!(mic_lifecycle::playback_allows_microphone(
                &ctx.state.lock().unwrap()
            ));
            session.delay_report = Some(1500);
            session.delay_serial += 1;
            std::thread::sleep(Duration::from_millis(501));
            assert!(!stream.poll(&mut session, &render).unwrap());
            assert_eq!(
                hardware
                    .lock()
                    .unwrap()
                    .events
                    .iter()
                    .filter(|event| **event == Event::Reopen(60))
                    .count(),
                2
            );
            assert_eq!(
                hardware
                    .lock()
                    .unwrap()
                    .events
                    .iter()
                    .filter(|event| matches!(event, Event::Clock(_, _)))
                    .count(),
                1
            );
        } else {
            session.delay_report = Some(380);
            session.delay_serial += 1;
            assert!(!stream.poll(&mut session, &render).unwrap());
            assert_eq!(
                hardware
                    .lock()
                    .unwrap()
                    .events
                    .iter()
                    .filter(|event| **event == Event::Clock(9, 12))
                    .count(),
                2
            );
            hardware.lock().unwrap().phase = 3;
            assert!(!stream.poll(&mut session, &render).unwrap());
            stream
                .cleanup_before(&render, || session.restore_media_timeout())
                .unwrap();
        }
    }
}

#[test]
fn diagnostic_cancel_does_not_wait_or_allow_a_deferred_start() {
    let hardware = Arc::new(Mutex::new(Hardware::default()));
    let ctx = Ctx::new(hardware.clone());
    ctx.state.lock().unwrap().model = "A3064".into();
    let render = render::Render(hardware.clone());
    let mut session = session::Session {
        gaming_supported: None,
        mode: codec::Mode::Eld,
        eld_aus: 1,
        delay_serial: 1,
        delay_report: Some(1500),
        delay_reporting: true,
        flush_ms: 200,
        hardware: hardware.clone(),
    };
    let mut stream = buffer::Stream::new(&ctx, 1, 7, driver::Driver(hardware.clone()), false);
    stream.started(&render).unwrap();
    std::thread::sleep(Duration::from_millis(501));
    assert!(stream.poll(&mut session, &render).unwrap());
    let pause = buffer::begin_automatic_pause(&ctx).unwrap().unwrap();
    assert!(pause.is_pending() && pause.is_current());
    buffer::set(&ctx, None, None, || true);
    assert!(pause.is_pending());
    assert!(!pause.is_current());
    assert!(!ctx.shutdown_cleanup_failed.load(Ordering::Acquire));
    stream
        .cleanup_before(&render, || session.restore_media_timeout())
        .unwrap();
    pause.wait().unwrap();
    buffer::set(&ctx, Some(60), Some(150), || pause.is_current());
    let state = ctx.state.lock().unwrap();
    assert_eq!(state.playback_buffer_target_ms, None);
    assert_eq!(state.playback_buffer_error, None);
    assert!(!hardware
        .lock()
        .unwrap()
        .events
        .contains(&Event::Control(60)));
}

#[test]
fn a_suspend_discovered_during_poll_blocks_control_and_media() {
    for restoring in [false, true] {
        let hardware = SharedHardware::default();
        let ctx = Ctx::new(hardware.clone());
        ctx.state.lock().unwrap().model = "A3064".into();
        let render = render::Render(hardware.clone());
        let mut session = session::Session {
            gaming_supported: None,
            mode: codec::Mode::Eld,
            eld_aus: 1,
            delay_serial: 1,
            delay_report: Some(1500),
            delay_reporting: true,
            flush_ms: 200,
            hardware: hardware.clone(),
        };
        let mut stream = buffer::Stream::new(&ctx, 1, 7, driver::Driver(hardware.clone()), false);
        stream.prepare(&mut session, &render).unwrap();
        assert_eq!(session.flush_ms, 60);
        session.start().unwrap();
        stream.started(&render).unwrap();
        std::thread::sleep(Duration::from_millis(501));
        if restoring {
            assert_eq!(
                stream.poll_for_playback(&mut session, &render).unwrap(),
                Some(false)
            );
            assert!(hardware
                .lock()
                .unwrap()
                .events
                .contains(&Event::Control(60)));
            buffer::set(&ctx, None, None, || true);
            std::thread::sleep(Duration::from_millis(501));
        }

        assert!(session.coordination_allows_playback());
        hardware.lock().unwrap().suspend_on_poll = true;
        assert_eq!(
            stream.poll_for_playback(&mut session, &render).unwrap(),
            None
        );
        assert!(!session.coordination_allows_playback());
        {
            let hardware = hardware.lock().unwrap();
            assert_eq!(hardware.events.contains(&Event::Control(60)), restoring);
            assert!(!hardware.events.contains(&Event::Control(150)));
        }
        // The suspend barrier restores only changes made before the request.
        stream
            .cleanup_before(&render, || session.restore_media_timeout())
            .unwrap();
        assert_eq!(session.flush_ms, 200);
        assert_eq!(
            hardware
                .lock()
                .unwrap()
                .events
                .contains(&Event::Control(150)),
            restoring
        );
        assert_eq!(ctx.state.lock().unwrap().playback_buffer_target_ms, None);
    }
}

#[test]
fn signaling_errors_prevent_target_and_restore_writes() {
    for (automatic, restoring) in [(false, false), (false, true), (true, false), (true, true)] {
        for kind in [
            io::ErrorKind::ConnectionAborted,
            io::ErrorKind::Interrupted,
            io::ErrorKind::NotConnected,
        ] {
            let hardware = Arc::new(Mutex::new(Hardware::default()));
            let ctx = Ctx::new(hardware.clone());
            if automatic {
                ctx.state.lock().unwrap().model = "A3064".into();
            }
            let render = render::Render(hardware.clone());
            let mut session = session::Session {
                gaming_supported: None,
                mode: codec::Mode::Eld,
                eld_aus: 1,
                delay_serial: 1,
                delay_report: Some(1500),
                delay_reporting: true,
                flush_ms: 200,
                hardware: hardware.clone(),
            };
            let mut stream = buffer::Stream::new(&ctx, 1, 7, driver::Driver(hardware.clone()), false);
            stream.started(&render).unwrap();
            std::thread::sleep(Duration::from_millis(501));
            let target = 60;
            if !automatic {
                buffer::set(&ctx, Some(target), Some(150), || true);
            }
            assert!(stream.poll(&mut session, &render).unwrap());
            session.start().unwrap();
            stream.started(&render).unwrap();
            std::thread::sleep(Duration::from_millis(501));
            if restoring {
                assert!(!stream.poll(&mut session, &render).unwrap());
                buffer::set(&ctx, None, None, || true);
                std::thread::sleep(Duration::from_millis(501));
            }
            hardware.lock().unwrap().poll_error = Some(kind);
            assert_eq!(stream.poll(&mut session, &render).unwrap_err().kind(), kind);
            assert_eq!(
                ctx.state.lock().unwrap().playback_buffer_target_ms,
                Some(target)
            );
            {
                let hardware = hardware.lock().unwrap();
                assert_eq!(hardware.events.contains(&Event::Control(target)), restoring);
                assert!(!hardware.events.contains(&Event::Control(150)));
                assert!(!hardware.events.contains(&Event::Reopen(200)));
                assert!(!hardware
                    .events
                    .iter()
                    .any(|event| matches!(event, Event::Clock(_, _))));
            }
            ctx.state.lock().unwrap().playback_state = "stopping".into();
            stream.cleanup(&render).unwrap();
        }
    }
}

#[test]
fn automatic_errors_fall_back_once_or_stop_without_reconnect_loops() {
    for failure in ["control", "apply_reopen", "restore_reopen"] {
        let hardware = Arc::new(Mutex::new(Hardware {
            fail_control: Some(60),
            fail_apply_reopen: failure == "apply_reopen",
            fail_reopen: failure == "restore_reopen",
            ..Default::default()
        }));
        let ctx = Ctx::new(hardware.clone());
        ctx.state.lock().unwrap().model = "A3064".into();
        let render = render::Render(hardware.clone());
        let mut session = session::Session {
            gaming_supported: None,
            mode: codec::Mode::Eld,
            eld_aus: 1,
            delay_serial: 1,
            delay_report: Some(1500),
            delay_reporting: true,
            flush_ms: 200,
            hardware: hardware.clone(),
        };
        let mut stream = buffer::Stream::new(&ctx, 1, 7, driver::Driver(hardware.clone()), false);
        stream.started(&render).unwrap();
        std::thread::sleep(Duration::from_millis(501));
        let first = stream.poll(&mut session, &render);
        if failure == "apply_reopen" {
            assert_eq!(first.unwrap_err().kind(), io::ErrorKind::ConnectionReset);
            assert_eq!(
                ctx.state.lock().unwrap().playback_buffer_target_ms,
                Some(60)
            );
            ctx.state.lock().unwrap().playback_state = "stopping".into();
            stream.cleanup(&render).unwrap();
            continue;
        }
        assert!(first.unwrap());
        session.start().unwrap();
        stream.started(&render).unwrap();
        std::thread::sleep(Duration::from_millis(501));
        let fallback = stream.poll(&mut session, &render);
        assert_eq!(
            ctx.state.lock().unwrap().playback_buffer_target_ms,
            Some(60)
        );
        assert!(!mic_lifecycle::playback_allows_microphone(
            &ctx.state.lock().unwrap()
        ));
        assert!(hardware
            .lock()
            .unwrap()
            .events
            .contains(&Event::Control(150)));
        if failure == "restore_reopen" {
            assert_eq!(fallback.unwrap_err().kind(), io::ErrorKind::Other);
            assert!(buffer::pause_automatic(&ctx).is_err());
            ctx.state.lock().unwrap().playback_state = "stopping".into();
            assert!(stream.cleanup(&render).is_err());
        } else {
            assert!(fallback.unwrap());
            assert_eq!(session.flush_ms, 200);
            session.start().unwrap();
            stream.started(&render).unwrap();
            assert!(mic_lifecycle::playback_allows_microphone(
                &ctx.state.lock().unwrap()
            ));
            assert!(ctx.state.lock().unwrap().playback_buffer_error.is_some());
            std::thread::sleep(Duration::from_millis(501));
            assert!(!stream.poll(&mut session, &render).unwrap());
            assert_eq!(
                hardware
                    .lock()
                    .unwrap()
                    .events
                    .iter()
                    .filter(|event| **event == Event::Reopen(60))
                    .count(),
                1
            );
            stream.cleanup(&render).unwrap();
        }
    }
}

#[test]
fn automatic_setup_reopens_before_start_and_does_not_restart_audible_playback() {
    for (mode, eld_aus, short_primer) in [
        (codec::Mode::Aac, 1, false),
        (codec::Mode::Eld, 2, false),
        (codec::Mode::Eld, 1, true),
    ] {
        let hardware = Arc::new(Mutex::new(Hardware::default()));
        let ctx = Ctx::new(hardware.clone());
        ctx.state.lock().unwrap().model = "A3064".into();
        let render = render::Render(hardware.clone());
        let mut session = session::Session {
            gaming_supported: None,
            mode,
            eld_aus,
            delay_serial: 1,
            delay_report: Some(1500),
            delay_reporting: true,
            flush_ms: 200,
            hardware: hardware.clone(),
        };
        let mut stream = buffer::Stream::new(&ctx, 1, 7, driver::Driver(hardware.clone()), false);
        for resumed in [false, true] {
            hardware.lock().unwrap().events.clear();
            if resumed {
                session.delay_report = Some(0);
            }
            stream.prepare(&mut session, &render).unwrap();
            assert_eq!(session.flush_ms, 60);
            assert_eq!(stream.entering_game_with_short_primer(&session), short_primer);
            assert!(hardware.lock().unwrap().events.contains(&Event::Reopen(60)));
            assert!(!hardware
                .lock()
                .unwrap()
                .events
                .contains(&Event::Control(60)));
            assert!(!mic_lifecycle::playback_allows_microphone(
                &ctx.state.lock().unwrap()
            ));
            session.start().unwrap();
            stream.started(&render).unwrap();
            assert!(!stream.poll(&mut session, &render).unwrap());
            assert!(!hardware
                .lock()
                .unwrap()
                .events
                .contains(&Event::Control(60)));
            std::thread::sleep(Duration::from_millis(501));
            assert!(!stream.poll(&mut session, &render).unwrap());
            assert!(hardware
                .lock()
                .unwrap()
                .events
                .contains(&Event::Control(60)));
            session.delay_serial += 1;
            session.delay_report = Some(1400);
            assert!(!stream.poll(&mut session, &render).unwrap());
            if short_primer {
                hardware.lock().unwrap().phase = 3;
            }
            assert!(!stream.poll(&mut session, &render).unwrap());
            {
                let hardware = hardware.lock().unwrap();
                let transitions: Vec<_> = hardware
                    .events
                    .iter()
                    .filter(|event| matches!(event, Event::Reopen(_) | Event::Start))
                    .collect();
                assert_eq!(transitions, [&Event::Reopen(60), &Event::Start]);
                assert_eq!(
                    hardware.events.iter().any(|e| matches!(e, Event::Clock(..))),
                    short_primer
                );
            }
            stream
                .cleanup_before(&render, || session.restore_media_timeout())
                .unwrap();
            assert_eq!(session.flush_ms, 200);
            assert_eq!(ctx.state.lock().unwrap().playback_buffer_target_ms, None);
        }
    }
}

#[test]
fn short_reconnect_refills_and_settles_before_setting_the_saved_receiver_target() {
    for target in [15, 30, 60] {
        let hardware = Arc::new(Mutex::new(Hardware::default()));
        let ctx = Ctx::new(hardware.clone());
        {
            let mut state = ctx.state.lock().unwrap();
            state.model = "A3063".into();
            state.playback_game_target_ms = Some(target);
        }
        let render = render::Render(hardware.clone());
        let mut session = session::Session {
            gaming_supported: Some(true),
            mode: codec::Mode::Eld,
            eld_aus: 1,
            delay_serial: 1,
            delay_report: Some(150),
            delay_reporting: true,
            flush_ms: 200,
            hardware: hardware.clone(),
        };
        let mut stream = buffer::Stream::new(&ctx, 1, 7, driver::Driver(hardware.clone()), false);
        stream.prepare(&mut session, &render).unwrap();
        assert_eq!(session.flush_ms, 60);
        assert_eq!(stream.entering_game_with_short_primer(&session), target != 15);
        assert_eq!(ctx.state.lock().unwrap().playback_buffer_target_ms, Some(target));
        session.start().unwrap();
        stream.started(&render).unwrap();
        std::thread::sleep(Duration::from_millis(501));
        hardware.lock().unwrap().queued_delay = Some(150);
        assert!(!stream.poll(&mut session, &render).unwrap());
        assert!(hardware.lock().unwrap().events.contains(&Event::Control(150)));
        // A report drained before the write and a fresh zero can't drive the clock.
        assert!(!stream.poll(&mut session, &render).unwrap());
        session.delay_report = Some(0);
        session.delay_serial += 1;
        assert!(!stream.poll(&mut session, &render).unwrap());
        assert_eq!(hardware.lock().unwrap().phase, 0);
        session.delay_report = Some(150);
        session.delay_serial += 1;
        assert!(!stream.poll(&mut session, &render).unwrap());
        assert!(hardware.lock().unwrap().events.contains(&Event::Clock(9, 135)));
        hardware.lock().unwrap().phase = 3;
        assert!(!stream.poll(&mut session, &render).unwrap());
        assert!(!stream.poll(&mut session, &render).unwrap());
        assert!(!hardware.lock().unwrap().events.contains(&Event::Control(target)));
        std::thread::sleep(Duration::from_millis(501));
        assert!(!stream.poll(&mut session, &render).unwrap());
        session.delay_serial += 1;
        session.delay_report = Some(1260);
        assert!(!stream.poll(&mut session, &render).unwrap());
        stream.cleanup_before(&render, || session.restore_media_timeout()).unwrap();
        let events = std::mem::take(&mut hardware.lock().unwrap().events);
        let mut expected = vec![Event::Reopen(60), Event::Control(150), Event::Clock(9, 135),
            Event::CancelClock, Event::Control(target)];
        match target {
            30 => expected.extend([Event::Clock(11, 86), Event::CancelClock]),
            60 => expected.extend([Event::Clock(11, 56), Event::CancelClock]),
            _ => {}
        }
        expected.extend([Event::Control(150), Event::Reopen(200)]);
        assert_eq!(events.into_iter().filter(|event| matches!(event,
            Event::Control(_) | Event::Clock(..) | Event::CancelClock | Event::Reopen(_)
        )).collect::<Vec<_>>(), expected);
    }
}

#[test]
fn interrupted_refill_cancels_the_clock_without_lowering_the_receiver() {
    for handoff in [true, false] {
        let hardware = Arc::new(Mutex::new(Hardware::default()));
        let ctx = Ctx::new(hardware.clone());
        ctx.state.lock().unwrap().model = "A3063".into();
        let render = render::Render(hardware.clone());
        let mut session = session::Session {
            gaming_supported: Some(true),
            mode: codec::Mode::Eld,
            eld_aus: 1,
            delay_serial: 1,
            delay_report: Some(150),
            delay_reporting: true,
            flush_ms: 200,
            hardware: hardware.clone(),
        };
        let mut stream = buffer::Stream::new(&ctx, 1, 7, driver::Driver(hardware.clone()), false);
        ctx.remote_audio.store(true, Ordering::Release);
        stream.prepare(&mut session, &render).unwrap();
        assert_eq!(session.flush_ms, 200);
        ctx.remote_audio.store(false, Ordering::Release);
        stream.prepare(&mut session, &render).unwrap();
        session.start().unwrap();
        stream.started(&render).unwrap();
        std::thread::sleep(Duration::from_millis(501));
        assert!(!stream.poll(&mut session, &render).unwrap());
        session.delay_serial += 1;
        session.delay_report = Some(210);
        assert!(!stream.poll(&mut session, &render).unwrap());
        assert_eq!(hardware.lock().unwrap().phase, 2);
        ctx.remote_audio.store(handoff, Ordering::Release);
        ctx.capture_active.store(!handoff, Ordering::Release);
        std::thread::sleep(Duration::from_millis(501));
        assert!(stream.poll(&mut session, &render).unwrap());
        assert_eq!(session.flush_ms, 200);
        session.start().unwrap();
        stream.started(&render).unwrap();
        assert_eq!(ctx.state.lock().unwrap().playback_buffer_target_ms, None);
        let events = std::mem::take(&mut hardware.lock().unwrap().events);
        assert!(events.contains(&Event::CancelClock));
        assert_eq!(events.iter().filter(|event| matches!(event, Event::Control(_))).count(), 1);
        assert!(events.contains(&Event::Control(150)));
    }
}

#[test]
fn saved_game_mode_applies_short_targets_only_when_enabled_and_restores_on_exit() {
    for (enabled, target) in [(false, 15), (true, 15), (true, 30), (true, 60)] {
        let hardware = Arc::new(Mutex::new(Hardware::default()));
        let ctx = Ctx::new(hardware.clone());
        {
            let mut state = ctx.state.lock().unwrap();
            state.model = "A3064".into();
            state.playback_game_mode = Some(enabled);
            state.playback_game_target_ms = Some(target);
        }
        let render = render::Render(hardware.clone());
        let mut session = session::Session {
            gaming_supported: Some(true),
            mode: codec::Mode::Eld,
            eld_aus: 1,
            delay_serial: 1,
            delay_report: Some(1500),
            delay_reporting: true,
            flush_ms: 200,
            hardware: hardware.clone(),
        };
        let mut stream = buffer::Stream::new(&ctx, 1, 7, driver::Driver(hardware.clone()), false);
        stream.prepare(&mut session, &render).unwrap();
        assert_eq!(session.flush_ms, if enabled { 60 } else { 200 });
        assert_eq!(
            ctx.state.lock().unwrap().playback_buffer_target_ms,
            enabled.then_some(target)
        );
        if enabled && target < 60 {
            session.start().unwrap();
            stream.started(&render).unwrap();
            std::thread::sleep(Duration::from_millis(501));
            assert!(!stream.poll(&mut session, &render).unwrap());
            assert!(hardware.lock().unwrap().events.contains(&Event::Control(target)));
            session.delay_serial += 1;
            session.delay_report = Some(1260);
            assert!(!stream.poll(&mut session, &render).unwrap());
            let hw = hardware.lock().unwrap();
            if target == 30 {
                assert!(hw.events.contains(&Event::Clock(11, 86)));
            } else {
                assert!(!hw.events.iter().any(|e| matches!(e, Event::Clock(..))));
            }
        }
        stream
            .cleanup_before(&render, || session.restore_media_timeout())
            .unwrap();
        assert_eq!(session.flush_ms, 200);
        assert_eq!(ctx.state.lock().unwrap().playback_buffer_target_ms, None);
        let hardware = hardware.lock().unwrap();
        let changed = enabled && target < 60;
        assert_eq!(hardware.events.contains(&Event::Control(target)), changed);
        assert_eq!(hardware.events.contains(&Event::Control(150)), changed);
        assert_eq!(ctx.state.lock().unwrap().playback_game_target_ms, Some(target));
    }
}

#[test]
fn automatic_policy_waits_for_microphone_demand_and_suppresses_unsupported_drivers() {
    let hardware = Arc::new(Mutex::new(Hardware {
        fail_preflight: true,
        ..Default::default()
    }));
    let ctx = Ctx::new(hardware.clone());
    ctx.state.lock().unwrap().model = "A3064".into();
    ctx.auto_mode.store(true, Ordering::Release);
    let render = render::Render(hardware.clone());
    let mut session = session::Session {
        gaming_supported: None,
        mode: codec::Mode::Eld,
        eld_aus: 1,
        delay_serial: 1,
        delay_report: Some(1500),
        delay_reporting: true,
        flush_ms: 200,
        hardware: hardware.clone(),
    };
    let mut stream = buffer::Stream::new(&ctx, 1, 7, driver::Driver(hardware.clone()), false);
    stream.started(&render).unwrap();
    for mode in [ntpods_ipc::MicMode::Manual, ntpods_ipc::MicMode::KeepActive] {
        {
            let mut demand = ctx.mic_demand.lock().unwrap();
            demand.mode = mode;
            demand.manual_active = true;
        }
        std::thread::sleep(Duration::from_millis(501));
        assert!(!stream.can_restart());
        assert!(!stream.poll(&mut session, &render).unwrap());
        assert!(!hardware.lock().unwrap().events.contains(&Event::Preflight));
    }
    ctx.auto_mode.store(false, Ordering::Release);
    {
        let _updating_mic = ctx.mic_preference.lock().unwrap();
        assert!(!stream.can_restart());
        stream.prepare(&mut session, &render).unwrap();
        assert!(!hardware.lock().unwrap().events.contains(&Event::Preflight));
    }
    std::thread::sleep(Duration::from_millis(501));
    assert!(!stream.poll(&mut session, &render).unwrap());
    assert_eq!(ctx.state.lock().unwrap().playback_buffer_target_ms, None);
    assert!(ctx.state.lock().unwrap().playback_buffer_error.is_some());
    std::thread::sleep(Duration::from_millis(501));
    assert!(!stream.poll(&mut session, &render).unwrap());
    let events = &hardware.lock().unwrap().events;
    assert_eq!(
        events
            .iter()
            .filter(|event| **event == Event::Preflight)
            .count(),
        1
    );
    assert!(!events
        .iter()
        .any(|event| matches!(event, Event::Control(_) | Event::Reopen(_))));
}
