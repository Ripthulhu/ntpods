//! Guided neutral, nose-up and return holds, following LibrePods'
//! SpatialPoseProfile and the NTPods windows-surround calibration.
use super::Q;
use std::collections::VecDeque;

type Vector = [f64; 3];
pub(super) type Basis = [Vector; 3];
const HOLD_NS: u64 = 500_000_000;
const TIMEOUT_MS: u64 = 30_000;

fn dot(a: Vector, b: Vector) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn unit(v: Vector) -> Option<Vector> {
    let length = dot(v, v).sqrt();
    (length > 1e-10).then(|| v.map(|n| n / length))
}

struct Sample {
    attitude: Q,
    gravity: Vector,
    timestamp: u64,
}

enum Stage {
    Neutral,
    Up(Q),
    Return(Q, Q),
}

struct Hold {
    stage: Stage,
    started_ms: u64,
    samples: VecDeque<Sample>,
}

impl Hold {
    fn new(stage: Stage, started_ms: u64) -> Self {
        Self {
            stage,
            started_ms,
            samples: VecDeque::with_capacity(128),
        }
    }

    fn mean(&self, now_ms: u64) -> Option<Q> {
        let first = self.samples.front()?;
        if self.samples.len() < 5
            || now_ms.checked_sub(self.started_ms)? < 1_000
            || self.samples.back()?.timestamp - first.timestamp < 400_000_000
        {
            return None;
        }
        let mut total = [0.0; 4];
        let mut gravity = [0.0; 3];
        for sample in &self.samples {
            let q = sample.attitude;
            let sign = if first.attitude.dot(q) < 0.0 {
                -1.0
            } else {
                1.0
            };
            for (sum, n) in total.iter_mut().zip([q.w, q.x, q.y, q.z]) {
                *sum += sign * n;
            }
            if !matches!(self.stage, Stage::Up(_)) {
                for (sum, n) in gravity.iter_mut().zip(unit(sample.gravity)?) {
                    *sum += n;
                }
            }
        }
        let norm = total.iter().map(|n| n * n).sum::<f64>().sqrt();
        if norm < 1e-10 {
            return None;
        }
        let [w, x, y, z] = total.map(|n| n / norm);
        let mean = Q { w, x, y, z };
        if self
            .samples
            .iter()
            .any(|s| mean.distance(s.attitude) > 2.0_f64.to_radians())
        {
            return None;
        }
        // Gravity can lag the attitude during the nose-up excursion.
        if !matches!(self.stage, Stage::Up(_)) {
            let down = unit(gravity)?;
            if !mean.gravity_agrees(down)
                || self.samples.iter().any(|s| {
                    unit(s.gravity).is_none_or(|v| dot(v, down) < 5.0_f64.to_radians().cos())
                })
            {
                return None;
            }
        }
        Some(mean)
    }
}

fn basis(center: Q, raised: Q, returned: Q) -> Result<Basis, &'static str> {
    if center.distance(returned) > 5.0_f64.to_radians() {
        return Err("Return to the same forward direction after looking up.");
    }
    if center.distance(raised) < 8.0_f64.to_radians() {
        return Err("Look up farther and hold the position.");
    }
    let delta = center.inverse().mul(raised);
    let axis = unit([delta.x, delta.y, delta.z].map(|n| n * delta.w.signum()))
        .ok_or("Look up and hold the position.")?;
    let up = center.inverse().rotate([0.0, 0.0, 1.0]);
    let vertical = dot(axis, up);
    if vertical.abs() > 10.0_f64.to_radians().sin() {
        return Err("Look straight up without turning left or right.");
    }
    let right = unit(std::array::from_fn(|i| axis[i] - vertical * up[i]))
        .ok_or("Look straight up without tilting to one side.")?;
    let front = [
        up[1] * right[2] - up[2] * right[1],
        up[2] * right[0] - up[0] * right[2],
        up[0] * right[1] - up[1] * right[0],
    ];
    Ok([right, front, up])
}

#[derive(Default)]
pub(crate) struct Calibration {
    pub(super) basis: Option<Basis>,
    hold: Option<Hold>,
    error: Option<&'static str>,
}

impl Calibration {
    pub(crate) fn status(&self, ready: bool) -> (Option<&'static str>, Option<&'static str>) {
        let stage = match self.hold.as_ref().map(|h| &h.stage) {
            Some(Stage::Neutral) => "neutral",
            Some(Stage::Up(_)) => "up",
            Some(Stage::Return(..)) => "return",
            None if self.error.is_some() => "failed",
            None if !ready => return (None, None),
            None if self.basis.is_some() => "calibrated",
            None => "ready",
        };
        (Some(stage), self.error)
    }

    pub(crate) fn holding(&self) -> bool {
        self.hold.is_some()
    }

    pub(crate) fn cancel(&mut self) {
        self.hold = None;
        self.error = None;
    }

    pub(crate) fn interrupt(&mut self) {
        if self.hold.take().is_some() {
            self.error = Some("Motion tracking was interrupted. Start calibration again.");
        }
    }

    pub(crate) fn tick(&mut self, now_ms: u64) {
        if self
            .hold
            .as_ref()
            .is_some_and(|h| now_ms.saturating_sub(h.started_ms) >= TIMEOUT_MS)
        {
            self.hold = None;
            self.error = Some("Calibration timed out. Start again.");
        }
    }

    pub(super) fn sample(&mut self, attitude: Q, gravity: Vector, timestamp: u64, now_ms: u64) {
        self.tick(now_ms);
        let Some(hold) = &mut self.hold else { return };
        while hold.samples.len() >= 128
            || hold
                .samples
                .front()
                .is_some_and(|s| timestamp - s.timestamp > HOLD_NS)
        {
            hold.samples.pop_front();
        }
        hold.samples.push_back(Sample {
            attitude,
            gravity,
            timestamp,
        });
    }

    pub(crate) fn command(&mut self, stage: &str, now_ms: u64, ready: bool) -> bool {
        if stage == "cancel" {
            self.cancel();
            return false;
        }
        if !ready {
            self.interrupt();
            return false;
        }
        if stage == "neutral" && self.hold.is_none() {
            self.error = None;
            self.hold = Some(Hold::new(Stage::Neutral, now_ms));
            return false;
        }
        let Some(hold) = &self.hold else { return false };
        if !matches!(
            (&hold.stage, stage),
            (Stage::Neutral, "up") | (Stage::Up(_), "return") | (Stage::Return(..), "finish")
        ) {
            return false;
        }
        let Some(q) = hold.mean(now_ms) else {
            self.hold = None;
            self.error = Some("Hold still at each step and try again.");
            return false;
        };
        let next = match hold.stage {
            Stage::Neutral => Stage::Up(q),
            Stage::Up(center) => Stage::Return(center, q),
            Stage::Return(center, raised) => {
                self.hold = None;
                match basis(center, raised, q) {
                    Ok(axes) => self.basis = Some(axes),
                    Err(error) => self.error = Some(error),
                }
                return self.error.is_none();
            }
        };
        self.hold = Some(Hold::new(next, now_ms));
        false
    }
}
