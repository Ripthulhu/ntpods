use super::Result;
use super::pose::{Orientation, Pose, STALE};
use hidapi::{HidApi, HidDevice};
use std::{
    cell::Cell,
    fmt,
    os::windows::io::{FromRawHandle, OwnedHandle},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
    System::Threading::CreateEventW,
};

#[path = "mounts.rs"]
mod mounts;
pub(super) const NO_PAIRED_MOTION: &str = "No paired AirPods motion source";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PrimaryBud {
    Left,
    Right,
}

impl PrimaryBud {
    fn from_role(role: [u8; 4]) -> Option<Self> {
        match role[0] {
            1 => Some(Self::Left),
            2 => Some(Self::Right),
            _ => None,
        }
    }
}

pub(super) fn calibrate(
    serial: &str,
    prompt: impl Fn(u8, u64),
    cancel: impl Fn() -> bool,
) -> Result<Option<PrimaryBud>> {
    mounts::calibrate(serial, prompt, cancel)
}

const REQUEST_HZ: u8 = 100;
const TTL: Duration = Duration::from_secs(3);

fn requested_rate(device: &HidDevice, rate_report: u8) -> Result<u8> {
    let mut report = [0; 64];
    report[0] = rate_report;
    let length = if rate_report == 5 { 64 } else { 2 };
    if device.get_feature_report(&mut report[..length])? < 2
        || report[0] != rate_report
        || !matches!(report[1], 0 | 30 | 50 | 100)
    {
        return Err("Invalid motion lease response".into());
    }
    Ok(report[1])
}

struct Lease {
    device: HidDevice,
    rate_report: u8,
    renewed: Instant,
    release_on_drop: bool,
}

struct MotionOwner {
    serial: String,
    _handle: OwnedHandle,
}

impl MotionOwner {
    fn claim(serial: &str) -> Result<Self> {
        let name: Vec<_> = format!(
            r"Global\NTPods.DongleMotion.{}",
            serial.to_ascii_uppercase()
        )
        .encode_utf16()
        .chain([0])
        .collect();
        // The named object's lifetime is the lock. Its handle can move to the HID reader thread.
        let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        let already_owned = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        if already_owned {
            return Err("A motion reader already holds this dongle".into());
        }
        Ok(Self {
            serial: serial.to_owned(),
            _handle: handle,
        })
    }
}

fn open_collection(serial: &str, usage: u16) -> Result<HidDevice> {
    let api = HidApi::new()?;
    let mut found = api.device_list().filter(|d| {
        d.vendor_id() == 0xcafe
            && d.product_id() == 0x4015
            && d.usage_page() == 0xff31
            && d.usage() == usage
            && d.serial_number()
                .is_some_and(|s| s.eq_ignore_ascii_case(serial))
    });
    let info = found
        .next()
        .ok_or("Selected dongle lacks the required HID collection")?;
    if found.next().is_some() {
        return Err("Multiple matching interfaces have this dongle serial".into());
    }
    Ok(info.open_device(&api)?)
}

// The Pico reports only the requested rate. A slow HID read can return
// the same rate after a different owner takes the lease.
fn current_lease(
    elapsed: impl Fn() -> Duration,
    rate: impl FnOnce() -> Result<u8>,
) -> Result<bool> {
    Ok(elapsed() < TTL && rate()? == REQUEST_HZ && elapsed() < TTL)
}

impl Lease {
    fn open(owner: &MotionOwner) -> Result<Self> {
        let shared = open_collection(&owner.serial, 1).and_then(|device| {
            let rate = requested_rate(&device, 5)?;
            Ok((device, 5, rate))
        });
        let (device, rate_report, rate) = match shared {
            Ok(shared) => shared,
            Err(_) => {
                let device = open_collection(&owner.serial, 3)?;
                let rate = requested_rate(&device, 2)?;
                (device, 2, rate)
            }
        };
        if rate != 0 {
            return Err("A motion reader already holds this dongle".into());
        }
        let renewed = Instant::now();
        device.send_feature_report(&[rate_report, REQUEST_HZ])?;
        Ok(Self {
            device,
            rate_report,
            renewed,
            release_on_drop: true,
        })
    }

    fn current(&self) -> Result<bool> {
        current_lease(
            || self.renewed.elapsed(),
            || requested_rate(&self.device, self.rate_report),
        )
    }

    fn renew(&mut self) -> Result<()> {
        if self.renewed.elapsed() >= Duration::from_secs(1) {
            self.release_on_drop = false;
            if !self.current()? {
                return Err("Dongle motion lease expired or changed owners".into());
            }
            let renewed = Instant::now();
            self.device
                .send_feature_report(&[self.rate_report, REQUEST_HZ])?;
            self.renewed = renewed;
            self.release_on_drop = true;
        }
        Ok(())
    }

    fn read_motion(&mut self, serial: &str, state: &Shared) -> Result<()> {
        let mut profiles = mounts::Mounts::new();
        let mut pose = Pose::default();
        let mut ticket = None;
        let mut last_poll = Instant::now();
        let mut report = [0u8; 64];
        while !state.stop.load(Ordering::Relaxed) {
            self.renew()?;
            let requested = state.requested_center.load(Ordering::Acquire);
            if Some(requested) != ticket {
                pose.recenter();
                ticket = drain_reports(requested, || self.device.read_timeout(&mut report, 0))?;
                last_poll = Instant::now();
                continue;
            }
            let count = self.device.read_timeout(&mut report, 25)?;
            let now = Instant::now();
            if !state.poll_current(&mut last_poll, now) {
                ticket = None;
                continue;
            }
            if count != 0 {
                let mount = profiles.for_report(serial, &report[..count], now);
                state.record(&mut pose, requested, &report[..count], mount, now);
            }
        }
        Ok(())
    }
}

// On open, resume or a stalled read, only a report arriving after an empty
// queue can establish the center. Bound each pass so lease renewal still runs.
fn drain_reports<E>(
    ticket: u64,
    mut poll: impl FnMut() -> std::result::Result<usize, E>,
) -> std::result::Result<Option<u64>, E> {
    for _ in 0..64 {
        if poll()? == 0 {
            return Ok(Some(ticket));
        }
    }
    Ok(None)
}

impl Drop for Lease {
    fn drop(&mut self) {
        if self.release_on_drop && self.current().unwrap_or(false) {
            let _ = self.device.send_feature_report(&[self.rate_report, 0]);
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct MotionStats {
    pub samples: u64,
    pub ignored: u64,
    pub error: Option<String>,
    first: Option<Instant>,
    last: Option<Instant>,
    min_yaw: f32,
    max_yaw: f32,
    last_anchor: u64,
    anchors_confirmed: u64,
    full_tracking: bool,
}

impl fmt::Display for MotionStats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} accepted poses, {} ignored reports",
            self.samples, self.ignored
        )?;
        if let (Some(first), Some(last)) = (self.first, self.last) {
            write!(
                f,
                ", {} tracking",
                if self.full_tracking {
                    "three-axis"
                } else {
                    "horizontal"
                }
            )?;
            let span = (last - first).as_secs_f32();
            if span > 0.0 {
                write!(f, ", {:.1} Hz delivered", (self.samples - 1) as f32 / span)?;
            }
            write!(
                f,
                ", yaw {:+.1}..{:+.1} deg, last pose {} ms ago",
                self.min_yaw,
                self.max_yaw,
                last.elapsed().as_millis()
            )?;
        }
        if let Some(error) = &self.error {
            write!(f, ", waiting for motion reader: {error}")?;
        }
        if self.anchors_confirmed > 0 {
            write!(
                f,
                ", {} new forward references confirmed by motion",
                self.anchors_confirmed
            )?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Sample {
    ticket: u64,
    primary: Option<PrimaryBud>,
    calibrated: bool,
    orientation: Orientation,
    arrival: Instant,
}

impl Sample {
    fn calibration_status(sample: Option<Self>) -> &'static str {
        match sample.map(|s| (s.primary, s.calibrated)) {
            Some((Some(PrimaryBud::Left), true)) => "CAL_STATUS_LEFT_READY",
            Some((Some(PrimaryBud::Right), true)) => "CAL_STATUS_RIGHT_READY",
            Some((Some(PrimaryBud::Left), false)) => "CAL_STATUS_LEFT_MISSING",
            Some((Some(PrimaryBud::Right), false)) => "CAL_STATUS_RIGHT_MISSING",
            _ => "CAL_STATUS_PENDING",
        }
    }
}

#[derive(Default)]
struct Shared {
    managed: bool,
    stop: AtomicBool,
    latest: Mutex<Option<Sample>>,
    requested_center: AtomicU64,
    applied_center: AtomicU64,
    stats: Mutex<MotionStats>,
}

impl Shared {
    fn poll_current(&self, last: &mut Instant, now: Instant) -> bool {
        let gap = now.saturating_duration_since(*last);
        *last = now;
        if gap < STALE {
            return true;
        }
        self.applied_center.store(0, Ordering::Release);
        self.stats.lock().unwrap().ignored += 1;
        false
    }

    fn record(
        &self,
        pose: &mut Pose,
        ticket: u64,
        report: &[u8],
        mount: Option<mounts::BoundMount<'_>>,
        now: Instant,
    ) {
        let mut stats = self.stats.lock().unwrap();
        if !pose.update(report, now) {
            // A repeated USB sample leaves the last good pose in effect until it ages out.
            if pose.role().is_none() {
                self.applied_center.store(0, Ordering::Release);
            }
            stats.ignored += 1;
            return;
        }
        let mount = mount.filter(|m| Some(m.role) == pose.role());
        let profile = mount.as_ref().and_then(|m| m.profile);
        let orientation = pose.orientation(profile);
        let yaw = orientation.yaw_degrees();
        let calibrated = profile.is_some_and(|p| pose.role() == Some(p.role));
        *self.latest.lock().unwrap() = Some(Sample {
            orientation,
            ticket,
            calibrated,
            primary: mount.and_then(|m| PrimaryBud::from_role(m.role)),
            arrival: now,
        });
        stats.error = None;
        if stats.first.is_none() || stats.full_tracking != calibrated {
            if !self.managed {
                println!(
                    "{}",
                    if calibrated {
                        "Three-axis tracking is active for the current bud."
                    } else {
                        "Horizontal tracking is active. Three-axis tracking uses this pair's saved bud calibration."
                    }
                );
            }
            stats.full_tracking = calibrated;
        }
        // Zero denotes no valid published pose, including before the first report.
        self.applied_center
            .store(ticket.wrapping_add(1), Ordering::Release);
        if ticket != stats.last_anchor && ticket == self.requested_center.load(Ordering::Acquire) {
            stats.last_anchor = ticket;
            stats.anchors_confirmed += 1;
        }
        if stats.first.is_none() {
            stats.first = Some(now);
            stats.min_yaw = yaw;
            stats.max_yaw = yaw;
        }
        stats.last = Some(now);
        stats.samples += 1;
        stats.min_yaw = stats.min_yaw.min(yaw);
        stats.max_yaw = stats.max_yaw.max(yaw);
    }

    fn fresh_sample(&self, now: Instant) -> Option<Sample> {
        let ticket = self.requested_center.load(Ordering::Acquire);
        (*self.latest.lock().unwrap()).filter(|s| {
            s.ticket == ticket
                && self.applied_center.load(Ordering::Acquire) == ticket.wrapping_add(1)
                && now.saturating_duration_since(s.arrival) < STALE
        })
    }
}

pub(super) struct Motion {
    last_read: Cell<Option<Sample>>,
    shared: Arc<Shared>,
    worker: Option<(JoinHandle<()>, mpsc::Receiver<()>)>,
}

impl Motion {
    pub(super) fn open(serial: &str, managed: bool) -> Result<Self> {
        let owner = MotionOwner::claim(serial)?;
        let mut initial = if managed {
            None
        } else {
            Some(Lease::open(&owner)?)
        };
        let shared = Arc::new(Shared {
            managed,
            ..Shared::default()
        });
        let state = Arc::clone(&shared);
        let (finished, done) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("dongle-head-motion".into())
            .spawn(move || {
                let _finished = finished;
                retry_reader(&state, || {
                    let mut lease = match initial.take() {
                        Some(lease) => lease,
                        None => Lease::open(&owner)?,
                    };
                    let result = lease.read_motion(&owner.serial, &state);
                    // After an I/O error the owner is uncertain. Let the old lease expire.
                    lease.release_on_drop = result.is_ok();
                    result
                });
                drop(initial); // A stop before the first read still releases the device under the lock.
                drop(owner);
            })?;
        Ok(Self {
            last_read: Cell::new(None),
            shared,
            worker: Some((worker, done)),
        })
    }

    fn sample(&self) -> Option<Sample> {
        // Never wait for HID on the audio thread. Only reuse a pose from this anchor.
        if let Ok(latest) = self.shared.latest.try_lock() {
            self.last_read.set(*latest);
        }
        let sample = self.last_read.get()?;
        let ticket = self.shared.requested_center.load(Ordering::Acquire);
        (sample.ticket == ticket
            && self.shared.applied_center.load(Ordering::Acquire) == ticket.wrapping_add(1))
        .then_some(sample)
    }

    pub(super) fn orientation(&self) -> Orientation {
        self.sample().map_or_else(Orientation::default, |s| {
            s.orientation.faded(s.arrival.elapsed())
        })
    }

    pub(super) fn reanchor_on_resume(&self) {
        self.shared.requested_center.fetch_add(1, Ordering::AcqRel);
    }

    pub(super) fn monitor_room(&self, room: Arc<super::LiveRoom>) -> Result<()> {
        let state = self.shared.clone();
        thread::Builder::new()
            .name("spatial-room-display".into())
            .spawn(move || {
                let mut fresh = Instant::now();
                let mut waiting = false;
                let mut previous = None;
                let mut last_rate = (fresh, state.stats.lock().unwrap().samples);
                let mut previous_calibration = None;
                loop {
                    thread::sleep(Duration::from_millis(100));
                    if state.stop.load(Ordering::Acquire) || room.stop.load(Ordering::Acquire) {
                        break;
                    }
                    let mask = room.format.load(Ordering::Acquire);
                    // Count unique, validated HID poses on the display worker, even
                    // when the head is still or no sample arrived this interval.
                    let now = Instant::now();
                    let elapsed = now.duration_since(last_rate.0);
                    if elapsed >= Duration::from_secs(2) {
                        let count = state.stats.lock().unwrap().samples;
                        let hz = count.saturating_sub(last_rate.1) as f64 / elapsed.as_secs_f64();
                        println!("MOTION_RATE {hz:.1}");
                        last_rate = (now, count);
                    }
                    let sample = state.fresh_sample(now);
                    let calibration = Sample::calibration_status(sample);
                    if previous_calibration != Some(calibration) {
                        println!("{calibration}");
                        previous_calibration = Some(calibration);
                    }
                    if mask == 0 {
                        fresh = Instant::now();
                        continue;
                    }
                    if sample.is_some() {
                        fresh = Instant::now();
                        if waiting {
                            println!("SPATIAL_MOTION_READY");
                            waiting = false;
                        }
                    } else if !waiting && fresh.elapsed() >= Duration::from_secs(2) {
                        println!("SPATIAL_MOTION_WAIT");
                        waiting = true;
                    }
                    let angles = sample.map(|s| (s.orientation.pose_degrees(), s.calibrated));
                    let (active, levels) = room.take_levels(mask);
                    if previous != Some((angles, mask, active, levels)) {
                        let db = levels
                            .iter()
                            .take(mask.count_ones() as usize)
                            .map(i8::to_string)
                            .collect::<Vec<_>>()
                            .join(",");
                        match angles {
                            Some(([y, p, r], true)) => {
                                println!("ROOM_POSE {y} {p} {r} {mask} {active} {db}")
                            }
                            Some(([y, _, _], false)) => {
                                println!("ROOM_POSE {y} none none {mask} {active} {db}")
                            }
                            None => println!("ROOM_POSE none none none {mask} {active} {db}"),
                        }
                        previous = Some((angles, mask, active, levels));
                    }
                }
            })?;
        Ok(())
    }

    pub(super) fn wait_ready(&self, timeout: Duration) -> Result<()> {
        let started = Instant::now();
        loop {
            let stats = self.stats();
            if self.sample().is_some()
                && stats.error.is_none()
                && stats
                    .last
                    .is_some_and(|last| last.elapsed() < Duration::from_millis(100))
            {
                return Ok(());
            }
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                if let Some(error) = stats.error {
                    return Err(error.into());
                }
                return Err(
                    "No fresh head pose. Wear your AirPods and face forward on the selected dongle"
                        .into(),
                );
            }
            thread::sleep(remaining.min(Duration::from_millis(10)));
        }
    }

    pub(super) fn stats(&self) -> MotionStats {
        self.shared.stats.lock().unwrap().clone()
    }
}

impl Drop for Motion {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some((worker, done)) = self.worker.take() {
            worker.thread().unpark();
            // The reader retains the per-dongle lock until its last HID call
            // returns. A stalled USB driver must not hold up room shutdown.
            if !matches!(
                done.recv_timeout(Duration::from_millis(350)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                let _ = worker.join();
            }
        }
    }
}

fn retry_reader(state: &Shared, mut read: impl FnMut() -> Result<()>) {
    while !state.stop.load(Ordering::Acquire) {
        let Err(error) = read() else { return };
        state.applied_center.store(0, Ordering::Release);
        *state.latest.lock().unwrap() = None;
        state.stats.lock().unwrap().error = Some(error.to_string());
        thread::park_timeout(Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_lease_cannot_be_renewed_or_released_after_a_slow_read() {
        let age = Cell::new(Duration::from_secs(1));
        assert!(current_lease(|| age.get(), || Ok(REQUEST_HZ)).unwrap());
        assert!(!current_lease(|| age.get(), || Ok(50)).unwrap());
        let blocked = || {
            age.set(TTL);
            Ok(REQUEST_HZ)
        };
        assert!(!current_lease(|| age.get(), blocked).unwrap());
        assert!(!current_lease(|| age.get(), || panic!("already expired")).unwrap());
    }

    #[test]
    fn stalled_hid_read_cannot_hold_up_room_shutdown() {
        let (finish, done) = mpsc::channel();
        let (release, stalled) = mpsc::channel();
        let (exited, complete) = mpsc::channel();
        let worker = thread::spawn(move || {
            let _finish = finish;
            let _ = stalled.recv_timeout(Duration::from_secs(4));
            let _ = exited.send(());
        });
        let motion = Motion {
            last_read: Cell::new(None),
            shared: Arc::default(),
            worker: Some((worker, done)),
        };
        let shared = motion.shared.clone();
        drop(motion);
        assert!(shared.stop.load(Ordering::Acquire));
        release
            .send(())
            .expect("shutdown waited for the blocked read");
        complete.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn motion_owner_excludes_other_processes_until_reader_shutdown() {
        const CHILD_SERIAL: &str = "NTPODS_TEST_BUSY_MOTION_SERIAL";
        if let Ok(serial) = std::env::var(CHILD_SERIAL) {
            let busy = MotionOwner::claim(&serial.to_lowercase()).err().unwrap();
            assert_eq!(
                busy.to_string(),
                "A motion reader already holds this dongle"
            );
            let _other = MotionOwner::claim(&format!("{serial}B")).unwrap();
            return;
        }
        let serial = format!("TEST{:X}", std::process::id());
        let owner = MotionOwner::claim(&serial).unwrap();
        let (stop, stopped) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            stopped.recv().unwrap();
            drop(owner);
        });
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "motion::tests::motion_owner_excludes_other_processes_until_reader_shutdown",
            ])
            .env(CHILD_SERIAL, &serial)
            .output()
            .unwrap();
        stop.send(()).unwrap();
        worker.join().unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stdout)
        );
        assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
        let _next = MotionOwner::claim(&serial).unwrap();
    }

    fn report(turn: f32, tick: u32) -> [u8; 51] {
        let mut report = [0; 51];
        report[..4].copy_from_slice(&[1, 1, 0, 2]);
        report[15..23].copy_from_slice(&(u64::from(tick) * 33_333_333).to_le_bytes());
        let z = ((turn.to_radians() / 2.0).sin() * 32768.0).round() as i16;
        report[31..33].copy_from_slice(&z.to_le_bytes());
        report[49..51].copy_from_slice(&(-4096i16).to_le_bytes());
        report
    }

    #[test]
    fn reader_stall_discards_the_in_flight_pose_and_backlog_before_centering() {
        let state = Shared::default();
        let mut pose = Pose::default();
        let start = Instant::now();
        let mut last = start;
        for (elapsed, tick) in [(0, 1), (20, 2), (520, 3)] {
            let now = start + Duration::from_millis(elapsed);
            if state.poll_current(&mut last, now) {
                state.record(&mut pose, 0, &report(5. * tick as f32, tick), None, now);
            }
        }
        assert_eq!(state.stats.lock().unwrap().samples, 2);
        assert_eq!(state.applied_center.load(Ordering::Acquire), 0);
        let mut backlog = std::iter::repeat_n(Ok::<_, ()>(51), 65).chain([Ok(0)]);
        assert_eq!(drain_reports(0, || backlog.next().unwrap()), Ok(None));
        assert_eq!(drain_reports(0, || backlog.next().unwrap()), Ok(Some(0)));
        assert_eq!(drain_reports(0, || Err("lost")), Err("lost"));
        let fresh = start + Duration::from_millis(540);
        assert!(state.poll_current(&mut last, fresh));
        pose.recenter();
        state.record(&mut pose, 0, &report(45., 20), None, fresh);
        assert_eq!(
            state.fresh_sample(fresh).unwrap().orientation.yaw_degrees(),
            0.
        );
        let mut swapped = report(-45., 1);
        swapped[3] = 1;
        state.record(
            &mut pose,
            0,
            &swapped,
            None,
            fresh + Duration::from_millis(20),
        );
        assert_eq!(pose.role(), Some([1, 0, 0, 0]));
    }

    #[test]
    fn pose_accepts_shared_and_legacy_motion_report_ids() {
        let mut frame = report(30., 1);
        let now = Instant::now();
        assert!(Pose::default().update(&frame, now));
        frame[0] = 4;
        assert!(Pose::default().update(&frame, now));
        frame[0] = 2;
        assert!(!Pose::default().update(&frame, now));
    }

    #[test]
    fn room_calibration_status_requires_a_fresh_pose_from_the_confirmed_role() {
        use super::super::pose::Calibration;
        let state = Shared::default();
        let now = Instant::now();
        let at = |tick| now + Duration::from_millis(30 * u64::from(tick));
        let status = |tick| Sample::calibration_status(state.fresh_sample(at(tick)));
        let mut pose = Pose::default();
        let rows = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
        assert_eq!(status(0), "CAL_STATUS_PENDING");
        for (side, tick, missing, ready) in [
            (1, 1, "CAL_STATUS_LEFT_MISSING", "CAL_STATUS_LEFT_READY"),
            (2, 4, "CAL_STATUS_RIGHT_MISSING", "CAL_STATUS_RIGHT_READY"),
        ] {
            let role = [side, 0, 0, 0];
            let basis = Calibration::from_rows(role, rows).unwrap();
            let mut sample = |tick, mount| {
                let mut r = report(30., tick);
                r[3] = side;
                state.record(&mut pose, 0, &r, mount, at(tick));
            };
            sample(tick, None);
            assert_eq!(status(tick), "CAL_STATUS_PENDING");
            sample(
                tick + 1,
                Some(mounts::BoundMount {
                    role,
                    profile: None,
                }),
            );
            assert_eq!(status(tick + 1), missing);
            sample(
                tick + 2,
                Some(mounts::BoundMount {
                    role,
                    profile: Some(&basis),
                }),
            );
            assert_eq!(status(tick + 2), ready);
        }
        assert_eq!(status(15), "CAL_STATUS_PENDING"); // pose has aged out
        state.applied_center.store(0, Ordering::Release);
        assert_eq!(status(6), "CAL_STATUS_PENDING"); // reader disconnected
    }

    #[test]
    fn reader_retries_after_io_loss_and_reanchors_on_a_fresh_game_mode_pose() {
        let state = Shared::default();
        let now = Instant::now();
        let mut attempt = 0;
        retry_reader(&state, || {
            attempt += 1;
            match attempt {
                1 => {
                    state.record(&mut Pose::default(), 0, &report(60.0, 1), None, now);
                    thread::current().unpark();
                    Err("USB read failed".into())
                }
                2 => {
                    assert_eq!(state.applied_center.load(Ordering::Acquire), 0);
                    assert!(state.latest.lock().unwrap().is_none());
                    state.requested_center.store(1, Ordering::Release);
                    thread::current().unpark();
                    Err("Motion lease is busy".into())
                }
                3 => {
                    let mut fresh = Pose::default();
                    state.record(&mut fresh, 1, &report(-20.0, 8), None, now + TTL);
                    let sample = state.latest.lock().unwrap().unwrap();
                    assert_eq!(sample.ticket, 1);
                    assert_eq!(sample.orientation.yaw_degrees(), 0.0);
                    assert!(state.stats.lock().unwrap().error.is_none());
                    Ok(())
                }
                _ => panic!("Reader reopened after shutdown"),
            }
        });
        assert_eq!(attempt, 3);
    }

    #[test]
    fn resume_masks_in_flight_samples_and_recenters_on_fresh_game_mode_reports() {
        let start = Instant::now();
        let motion = Motion {
            last_read: Cell::new(None),
            shared: Arc::default(),
            worker: None,
        };
        let s = &motion.shared;
        let mut pose = Pose::default();
        let frame_time = |tick: u32| start + Duration::from_nanos(u64::from(tick) * 33_333_333);
        let sample_yaw = |tick| {
            let sample = motion.sample().unwrap();
            sample
                .orientation
                .faded(frame_time(tick).duration_since(sample.arrival))
                .yaw_degrees()
        };
        s.record(&mut pose, 0, &report(65.0, 1), None, frame_time(1));
        s.record(&mut pose, 0, &report(20.0, 2), None, frame_time(2));
        assert!((sample_yaw(2) - 45.0).abs() < 0.1);
        s.record(&mut pose, 0, &report(20.0, 2), None, frame_time(3));
        assert!((sample_yaw(3) - 45.0).abs() < 0.1);
        motion.reanchor_on_resume();
        assert!(motion.sample().is_none());
        // A read already in progress can finish after the audio thread requests a center.
        s.record(&mut pose, 0, &report(19.0, 3), None, frame_time(3));
        assert!(motion.sample().is_none());
        pose.recenter();
        motion.reanchor_on_resume();
        s.record(&mut pose, 1, &report(10.0, 4), None, frame_time(4));
        assert!(motion.sample().is_none()); // superseded request cannot acknowledge the new one
        pose.recenter();
        s.record(&mut pose, 2, &report(10.0, 4), None, frame_time(5));
        assert!(motion.sample().is_none()); // pre-resume duplicate
        for tick in [6, 7] {
            s.record(&mut pose, 2, &report(-30.0, tick), None, frame_time(tick));
            assert_eq!(sample_yaw(tick), 0.0);
        }
        s.record(&mut pose, 2, &report(-45.0, 8), None, frame_time(8));
        assert!((sample_yaw(8) - 15.0).abs() < 0.1);
        let mut no_primary = report(-45.0, 9);
        no_primary[3] = 0;
        s.record(&mut pose, 2, &no_primary, None, frame_time(9));
        assert!(motion.sample().is_none());
        let mut other_bud = report(12.0, 10);
        other_bud[3] = 1;
        s.record(&mut pose, 2, &other_bud, None, frame_time(10));
        assert_eq!(sample_yaw(10), 0.0);
    }

    #[test]
    fn audio_start_requires_a_fresh_sample_from_a_working_reader() {
        let motion = Motion {
            last_read: Cell::new(None),
            shared: Arc::new(Shared::default()),
            worker: None,
        };
        assert!(motion.wait_ready(Duration::ZERO).is_err());
        motion.shared.stats.lock().unwrap().last = Some(Instant::now() - Duration::from_secs(1));
        assert!(motion.wait_ready(Duration::ZERO).is_err());
        motion.shared.stats.lock().unwrap().last = Some(Instant::now());
        *motion.shared.latest.lock().unwrap() = Some(Sample {
            ticket: 0,
            primary: None,
            calibrated: false,
            orientation: Orientation::default(),
            arrival: Instant::now(),
        });
        motion.shared.applied_center.store(1, Ordering::Release);
        assert!(motion.wait_ready(Duration::ZERO).is_ok());
        motion.shared.stats.lock().unwrap().error = Some("USB disconnected".into());
        assert_eq!(
            motion.wait_ready(Duration::ZERO).unwrap_err().to_string(),
            "USB disconnected"
        );
    }

    #[test]
    fn render_uses_last_snapshot_during_a_write_and_never_reuses_a_pre_resume_pose() {
        let now = Instant::now();
        let motion = Motion {
            shared: Arc::default(),
            worker: None,
            last_read: Cell::new(None),
        };
        let old = Sample {
            ticket: 0,
            primary: None,
            calibrated: false,
            orientation: Orientation::from_yaw(-45.0),
            arrival: now,
        };
        *motion.shared.latest.lock().unwrap() = Some(old);
        motion.shared.applied_center.store(1, Ordering::Release);
        assert!((motion.orientation().yaw_degrees() + 45.0).abs() < 0.01);
        let _write = motion.shared.latest.lock().unwrap();
        assert!((motion.orientation().yaw_degrees() + 45.0).abs() < 0.01);
        motion.reanchor_on_resume();
        assert!(motion.sample().is_none());
        assert_eq!(
            old.orientation
                .faded(Duration::from_millis(300))
                .yaw_degrees(),
            0.0
        );
    }
}
