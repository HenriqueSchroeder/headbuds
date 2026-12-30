//! From the earbud's orientation to head angles.

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

/// Unit quaternion, serialized as `[w, x, y, z]`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "[f64; 4]", into = "[f64; 4]")]
pub struct Quat {
    w: f64,
    x: f64,
    y: f64,
    z: f64,
}

type Vec3 = [f64; 3];

impl Quat {
    /// Normalizes, and refuses values that are not a rotation.
    pub fn new(w: f64, x: f64, y: f64, z: f64) -> Option<Self> {
        let norm = (w * w + x * x + y * y + z * z).sqrt();
        (norm.is_finite() && (0.9..1.1).contains(&norm)).then(|| Self {
            w: w / norm,
            x: x / norm,
            y: y / norm,
            z: z / norm,
        })
    }

    fn inverse(self) -> Self {
        Self { w: self.w, x: -self.x, y: -self.y, z: -self.z }
    }

    fn then(self, first: Self) -> Self {
        let (a, b) = (self, first);
        Self {
            w: a.w * b.w - a.x * b.x - a.y * b.y - a.z * b.z,
            x: a.w * b.x + a.x * b.w + a.y * b.z - a.z * b.y,
            y: a.w * b.y - a.x * b.z + a.y * b.w + a.z * b.x,
            z: a.w * b.z + a.x * b.y - a.y * b.x + a.z * b.w,
        }
    }

    fn rotate(self, [x, y, z]: Vec3) -> Vec3 {
        let r = self.then(Self { w: 0.0, x, y, z }).then(self.inverse());
        [r.x, r.y, r.z]
    }

    /// Degrees between two orientations.
    pub fn angle_to(self, other: Self) -> f64 {
        let dot = self.w * other.w + self.x * other.x + self.y * other.y + self.z * other.z;
        2.0 * dot.abs().min(1.0).acos().to_degrees()
    }
}

impl TryFrom<[f64; 4]> for Quat {
    type Error = &'static str;

    fn try_from([w, x, y, z]: [f64; 4]) -> Result<Self, Self::Error> {
        Self::new(w, x, y, z).ok_or("not a unit quaternion")
    }
}

impl From<Quat> for [f64; 4] {
    fn from(q: Quat) -> Self {
        [q.w, q.x, q.y, q.z]
    }
}

/// Degrees. Yaw is positive to the left, pitch down, roll towards the right ear.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Angles {
    pub yaw: f64,
    pub pitch: f64,
    pub roll: f64,
}

/// Where the face points in the earbud's own frame. Depends on how the bud sits in the ear.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Mount {
    forward: Vec3,
}

impl Default for Mount {
    /// Measured from recorded head tilts.
    fn default() -> Self {
        Self { forward: [0.21, -0.89, 0.41] }
    }
}

impl Mount {
    /// Derives the mount from looking ahead and then looking down.
    pub fn calibrate(ahead: Quat, down: Quat) -> Result<Self> {
        let angle = ahead.angle_to(down);
        ensure!((15.0..100.0).contains(&angle), "the head moved {angle:.0}°, expected 15° to 100°");
        let turn = down.then(ahead.inverse());
        let sign = if turn.w < 0.0 { -1.0 } else { 1.0 };
        let axis = [turn.x * sign, turn.y * sign, turn.z * sign];
        let horizontal = axis[0].hypot(axis[1]);
        ensure!(axis[2].abs() < horizontal * 0.35, "the head also turned sideways, look straight down");
        // Looking down turns around the left ear, and left x up = forward.
        let forward = [axis[1] / horizontal, -axis[0] / horizontal, 0.0];
        Ok(Self { forward: ahead.inverse().rotate(forward) })
    }
}

/// A pose that counts as "looking straight ahead".
#[derive(Debug, Clone, Copy)]
pub struct Reference {
    inverse: Quat,
    forward: (f64, f64),
}

impl Reference {
    pub fn new(ahead: Quat, mount: Mount) -> Self {
        let [x, y, _] = ahead.rotate(mount.forward);
        let norm = x.hypot(y);
        let forward = if norm > 1e-6 { (x / norm, y / norm) } else { (1.0, 0.0) };
        Self { inverse: ahead.inverse(), forward }
    }

    /// Rotation since the reference, in the head frame: x forward, y left, z up.
    pub fn relative(&self, q: Quat) -> Quat {
        let turn = q.then(self.inverse);
        let (fx, fy) = self.forward;
        Quat { w: turn.w, x: turn.x * fx + turn.y * fy, y: turn.y * fx - turn.x * fy, z: turn.z }
    }

    pub fn angles(&self, q: Quat) -> Angles {
        let Quat { w, x, y, z } = self.relative(q);
        Angles {
            yaw: (2.0 * (w * z + x * y)).atan2(1.0 - 2.0 * (y * y + z * z)).to_degrees(),
            pitch: (2.0 * (w * y - z * x)).clamp(-1.0, 1.0).asin().to_degrees(),
            roll: (2.0 * (w * x + y * z)).atan2(1.0 - 2.0 * (x * x + y * y)).to_degrees(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording::{self, Sample};

    /// Largest excursion between `from` and `to`, measured from the pose at `rest`.
    fn peak(samples: &[Sample], mount: Mount, rest: f64, from: f64, to: f64) -> (Quat, Angles) {
        let ahead = recording::at(samples, rest);
        let reference = Reference::new(ahead, mount);
        let q = recording::between(samples, from, to)
            .map(|s| s.q)
            .max_by(|a, b| ahead.angle_to(*a).total_cmp(&ahead.angle_to(*b)))
            .unwrap();
        (q, reference.angles(q))
    }

    fn assert_mostly(main: f64, others: [f64; 2]) {
        assert!(main > 30.0, "{main} {others:?}");
        assert!(others.iter().all(|o| o.abs() < main * 0.4), "{main} {others:?}");
    }

    #[test]
    fn recorded_moves_land_on_their_own_axis() {
        let samples = recording::load("axes");
        let angles = |rest, from, to| peak(&samples, Mount::default(), rest, from, to).1;
        for (rest, from, to) in [(47.5, 48.0, 49.5), (50.0, 50.5, 52.0), (52.6, 53.0, 55.0)] {
            let left = angles(rest, from, to);
            assert_mostly(left.yaw, [left.pitch, left.roll]);
        }
        for (rest, from, to) in [(57.5, 58.0, 59.4), (60.2, 60.5, 62.0), (62.5, 63.0, 64.3)] {
            let down = angles(rest, from, to);
            assert_mostly(down.pitch, [down.yaw, down.roll]);
        }
        for (rest, from, to) in [(66.5, 67.2, 68.6), (69.3, 69.6, 71.1), (71.9, 72.5, 74.0)] {
            let right = angles(rest, from, to);
            assert_mostly(right.roll, [right.yaw, right.pitch]);
        }
    }

    #[test]
    fn calibration_from_one_look_down_matches_the_measured_mount() {
        let samples = recording::load("axes");
        let (down, _) = peak(&samples, Mount::default(), 60.2, 60.5, 62.0);
        let mount = Mount::calibrate(recording::at(&samples, 60.2), down).unwrap();
        let tilt = peak(&samples, mount, 71.9, 72.5, 74.0).1;
        assert_mostly(tilt.roll, [tilt.yaw, tilt.pitch]);
    }

    #[test]
    fn calibration_refuses_stillness_and_sideways_turns() {
        let samples = recording::load("axes");
        let rest = recording::at(&samples, 47.5);
        assert!(Mount::calibrate(rest, rest).is_err());
        let (left, _) = peak(&samples, Mount::default(), 47.5, 48.0, 49.5);
        assert!(Mount::calibrate(rest, left).is_err());
    }

    #[test]
    fn refuses_values_that_are_not_rotations() {
        assert!(Quat::new(0.0, 0.0, 0.0, 0.0).is_none());
        assert!(Quat::new(f64::NAN, 0.0, 0.0, 1.0).is_none());
        assert!(serde_json::from_str::<Quat>("[5,0,0,0]").is_err());
    }
}
