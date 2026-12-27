//! Native counterpart to NTPods' windows-surround pose conversion. Device time
//! orders the reports. The receiver's monotonic clock bounds what audio can use.
use super::motion_report::Report;

#[path = "head_calibration.rs"]
mod calibration;

const STALE_MS: u64 = 250;

// Active world-from-bud attitude, encoded on the positive-w branch by LibrePods.
#[derive(Clone, Copy, Debug)]
struct Q {
    w: f64,
    x: f64,
    y: f64,
    z: f64,
}

impl Q {
    fn inverse(self) -> Self {
        Self {
            w: self.w,
            x: -self.x,
            y: -self.y,
            z: -self.z,
        }
    }

    fn mul(self, b: Self) -> Self {
        Self {
            w: self.w * b.w - self.x * b.x - self.y * b.y - self.z * b.z,
            x: self.w * b.x + self.x * b.w + self.y * b.z - self.z * b.y,
            y: self.w * b.y - self.x * b.z + self.y * b.w + self.z * b.x,
            z: self.w * b.z + self.x * b.y - self.y * b.x + self.z * b.w,
        }
    }

    fn rotate(self, [x, y, z]: [f64; 3]) -> [f64; 3] {
        let v = self.mul(Q { w: 0.0, x, y, z }).mul(self.inverse());
        [v.x, v.y, v.z]
    }

    fn dot(self, b: Self) -> f64 {
        self.w * b.w + self.x * b.x + self.y * b.y + self.z * b.z
    }

    fn distance(self, other: Self) -> f64 {
        2.0 * self.dot(other).abs().min(1.0).acos()
    }

    fn gravity_agrees(self, [x, y, z]: [f64; 3]) -> bool {
        self.rotate([x, y, z])[2] < -5.0_f64.to_radians().cos() * x.hypot(y).hypot(z)
    }

    fn listener(self, center: Self, basis: Option<calibration::Basis>) -> Option<Self> {
        if let Some(basis) = basis {
            // Rotate the delta into anatomical axes, then into Steam Audio
            // coordinates (right, up, back). The renderer rotates the room.
            let delta = self.inverse().mul(center);
            let [right, front, up] = basis.map(|[x, y, z]| x * delta.x + y * delta.y + z * delta.z);
            return Some(Self {
                w: delta.w,
                x: right,
                y: up,
                z: -front,
            });
        }
        // The fixed mounting rotation cancels, leaving twist about world up.
        // Without a measured lateral axis the remaining tilt is ambiguous.
        let delta = self.mul(center.inverse());
        let length = delta.w.hypot(delta.z);
        (length >= 1e-3).then(|| Self {
            w: delta.w / length,
            x: 0.0,
            y: -delta.z / length,
            z: 0.0,
        })
    }

    fn faded(self, age_ms: u64) -> Self {
        if age_ms <= 100 {
            return self;
        }
        let length = self.x.hypot(self.y).hypot(self.z);
        if length < 1e-10 {
            return self;
        }
        // Take the short arc across the quaternion sign boundary.
        let fraction = (STALE_MS - age_ms) as f64 / (STALE_MS - 100) as f64;
        let (s, w) = (fraction * length.atan2(self.w.abs())).sin_cos();
        let scale = s * self.w.signum() / length;
        Self {
            w,
            x: self.x * scale,
            y: self.y * scale,
            z: self.z * scale,
        }
    }

    fn degrees(self) -> [f64; 3] {
        let head = self.inverse();
        let [x, y, z] = head.rotate([0., 0., -1.]);
        let right_y = head.rotate([1., 0., 0.])[1];
        let up_y = head.rotate([0., 1., 0.])[1];
        [x.atan2(-z), y.atan2(x.hypot(z)), (-right_y).atan2(up_y)].map(f64::to_degrees)
    }
}

fn counter_follows(old: u32, new: u32, elapsed_ns: u64) -> bool {
    if (1..=0x7fff_ffff).contains(&new.wrapping_sub(old)) {
        return true;
    }
    // Pro 3 can wrap at 16 bits. LibrePods requires corroboration by the
    // 5 ms sensor clock within one tick before accepting that crossing.
    let steps = (new as u16).wrapping_sub(old as u16);
    old <= 0xffff && new < old && elapsed_ns.abs_diff(u64::from(steps) * 5_000_000) <= 5_000_000
}

struct Reference {
    center: Q,
    previous: Q,
    timestamp: u64,
    counter: Option<u32>,
    arrival_ms: u64,
    orientation: Option<Q>,
}

#[derive(Default)]
pub(super) struct Pose {
    reference: Option<Reference>,
    pub(super) calibration: calibration::Calibration,
}

impl Pose {
    pub(super) fn recenter(&mut self) {
        self.reference = None;
    }

    fn current(&self, now_ms: u64) -> Option<Q> {
        let r = self.reference.as_ref()?;
        let age = now_ms.checked_sub(r.arrival_ms)?;
        if age >= STALE_MS {
            return None;
        }
        Some(r.orientation?.faded(age))
    }

    pub(super) fn orientation(&self, now_ms: u64) -> Option<(u64, [f32; 4])> {
        let Q { w, x, y, z } = self.current(now_ms)?;
        let expires = self.reference.as_ref()?.arrival_ms.saturating_add(STALE_MS);
        Some((expires, [x, y, z, w].map(|n| n as f32)))
    }

    pub(super) fn yaw_degrees(&self, now_ms: u64) -> Option<f32> {
        Some(self.current(now_ms)?.degrees()[0] as f32)
    }

    pub(super) fn pose_degrees(&self, now_ms: u64) -> Option<[i16; 3]> {
        Some(self.current(now_ms)?.degrees().map(|n| n.round() as i16))
    }

    pub(super) fn update(&mut self, report: Report, now_ms: u64) {
        let Some(timestamp) = report.timestamp_ns else {
            return;
        };
        let Some([w, x, y, z]) = report.quaternion_q15_positive_w() else {
            return;
        };
        let q = Q { w, x, y, z };
        let gravity = report.gravity_raw.map(f64::from);
        let nonzero = report.attitude_q15 != [0; 3];
        if let Some(r) = &mut self.reference {
            if timestamp <= r.timestamp || now_ms < r.arrival_ms {
                return;
            }
            let dt = timestamp - r.timestamp;
            if now_ms - r.arrival_ms < STALE_MS
                && dt < STALE_MS * 1_000_000
                && r.counter
                    .zip(report.counter)
                    .is_none_or(|(old, new)| counter_follows(old, new, dt))
                && q.distance(r.previous) <= 32.0 * dt as f64 / 1e9
                && (r.orientation.is_some() || nonzero)
            {
                self.calibration.sample(q, gravity, timestamp, now_ms);
                r.orientation = q.listener(r.center, self.calibration.basis);
                r.previous = q;
                r.timestamp = timestamp;
                r.counter = report.counter;
                r.arrival_ms = now_ms;
                return;
            }
            self.calibration.interrupt();
        }
        // A retained last report can precede zero-filled startup data. Require
        // gravity at center and a second fresh attitude before publishing.
        self.reference = (nonzero && q.gravity_agrees(gravity)).then_some(Reference {
            center: q,
            previous: q,
            timestamp,
            counter: report.counter,
            arrival_ms: now_ms,
            orientation: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn z(degrees: f64) -> Q {
        let (z, w) = (degrees.to_radians() / 2.0).sin_cos();
        Q { w, x: 0., y: 0., z }
    }

    fn x(degrees: f64) -> Q {
        let (x, w) = (degrees.to_radians() / 2.0).sin_cos();
        Q { w, x, y: 0., z: 0. }
    }

    fn report(q: Q, ms: u64) -> Report {
        Report {
            timestamp_ns: Some(ms * 1_000_000),
            attitude_q15: [q.x, q.y, q.z].map(|n| (n * 32768. * q.w.signum()).round() as i16),
            gravity_raw: q
                .inverse()
                .rotate([0., 0., -4096.])
                .map(|n| n.round() as i16),
            gyro_raw: [0; 3],
            user_acceleration_raw: [0; 3],
            counter: Some((ms / 5) as u32),
        }
    }

    #[test]
    fn startup_needs_gravity_and_two_clocked_reports_then_accepts_a_short_counter_wrap() {
        let mut pose = Pose::default();
        let mut initial = report(z(5.), 10);
        initial.gravity_raw = [0; 3];
        pose.update(initial, 10);
        let mut anchor = report(z(10.), 20);
        anchor.counter = Some(65534);
        pose.update(anchor, 20);
        assert!(pose.orientation(20).is_none());
        let mut next = report(z(5.), 30);
        next.counter = Some(0);
        pose.update(next, 30);
        assert_eq!(pose.pose_degrees(30), Some([5, 0, 0]));
        assert!(counter_follows(u32::MAX - 1, 0, 10_000_000));
        assert!(!counter_follows(30000, 0, 10_000_000));
        let mut invalid = report(z(6.), 40);
        invalid.attitude_q15 = [i16::MAX; 3];
        pose.update(invalid, 40);
        assert!(pose.orientation(280).is_none());
        pose.update(report(z(5.), 300), 300);
        pose.update(report(z(100.), 320), 320);
        assert!(pose.orientation(320).is_none());
        pose.update(report(z(101.), 340), 340);
        assert_eq!(pose.pose_degrees(340), Some([-1, 0, 0]));
    }

    #[test]
    fn a_counterless_report_preserves_the_pose_and_calibration_hold() {
        let mut pose = Pose::default();
        pose.update(report(z(10.), 10), 10);
        pose.update(report(z(9.), 20), 20);
        pose.calibration.command("neutral", 20, true);

        // The 56-byte variant omits the counter present in 58-byte reports.
        let mut short = report(z(8.), 30);
        short.counter = None;
        pose.update(short, 30);
        assert_eq!(pose.pose_degrees(30), Some([2, 0, 0]));
        pose.update(report(z(7.), 40), 40);
        assert_eq!(pose.pose_degrees(40), Some([3, 0, 0]));
        assert_eq!(pose.calibration.status(true), (Some("neutral"), None));

        let mut repeated = report(z(6.), 50);
        repeated.counter = Some(8);
        pose.update(repeated, 50);
        assert!(pose.orientation(50).is_none());
        assert_eq!(pose.calibration.status(true).0, Some("failed"));
    }

    #[test]
    fn yaw_cancels_the_mount_and_crosses_the_positive_w_boundary() {
        for mount in [-103., 60.] {
            let mut pose = Pose::default();
            pose.update(report(z(176.).mul(x(mount)), 10), 10);
            pose.update(report(z(188.).mul(x(mount + 12.)), 40), 40);
            assert_eq!(pose.pose_degrees(40), Some([-12, 0, 0]));
            assert_eq!(pose.pose_degrees(215), Some([-6, 0, 0]));
        }
    }

    #[test]
    fn guided_holds_recover_three_axes_for_different_bud_mounts() {
        for mount in [x(-103.).mul(z(40.)), x(60.).mul(z(-63.))] {
            let mut pose = Pose::default();
            let heading = z(148.);
            let at = |head: Q, ms| report(heading.mul(head).mul(mount), ms);
            pose.update(at(x(0.), 20), 20);
            pose.update(at(x(0.), 40), 40);
            let mut now = 40;
            for (stage, angle) in [("neutral", 0.), ("up", 25.), ("return", 0.)] {
                assert!(!pose.calibration.command(stage, now, true));
                for _ in 0..60 {
                    now += 20;
                    pose.update(at(x(angle), now), now);
                }
                assert_eq!(pose.calibration.status(true), (Some(stage), None));
            }
            assert!(pose.calibration.command("finish", now, true));
            pose.calibration.command("neutral", now, true);
            assert_eq!(pose.calibration.status(true), (Some("neutral"), None));
            pose.calibration.cancel();
            assert_eq!(pose.calibration.status(true), (Some("calibrated"), None));
            pose.recenter();
            now += 20;
            pose.update(at(x(0.), now), now);
            let (y, w) = 7.5_f64.to_radians().sin_cos();
            let roll = Q { w, x: 0., y, z: 0. };
            for (tilt, expected) in [
                (z(-30.), [30, 0, 0]),
                (x(25.), [0, 25, 0]),
                (roll, [0, 0, 15]),
            ] {
                now += 50;
                pose.update(at(tilt, now), now);
                assert_eq!(pose.pose_degrees(now), Some(expected));
                let (expires, [x, y, z, w]) = pose.orientation(now).unwrap();
                assert_eq!(expires, now + STALE_MS);
                assert!((x * x + y * y + z * z + w * w - 1.).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn a_bad_hold_or_timeout_never_installs_a_basis() {
        let mut pose = Pose::default();
        pose.calibration.command("neutral", 1, true);
        pose.calibration.command("finish", 2, true);
        assert_eq!(pose.calibration.status(true).0, Some("neutral"));
        pose.calibration.tick(30_001);
        assert_eq!(pose.calibration.status(true).0, Some("failed"));
        pose.calibration.command("neutral", 31_000, true);
        pose.calibration.command("up", 32_000, true);
        assert_eq!(pose.calibration.status(true).0, Some("failed"));
        assert!(pose.calibration.basis.is_none());
        pose.calibration.command("cancel", 32_100, false);
        assert_eq!(pose.calibration.status(true), (Some("ready"), None));
    }
}
