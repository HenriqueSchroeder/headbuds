//! Recognizes gestures from the shape of each burst of motion between two still moments.

use serde::{Deserialize, Serialize};

use crate::pose::{Angles, Mount, Quat, Reference};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Gesture {
    /// Nodding at least twice.
    Yes,
    /// Shaking to one side, the other, and back.
    No,
    TiltLeft,
    TiltRight,
    LookLeft,
    LookRight,
}

/// The head counts as moving when it turned this much (degrees) within [`WINDOW`].
const MOTION: f64 = 3.0;
const WINDOW: f64 = 0.35;
/// Longer bursts are ordinary movement, not a gesture.
const MAX_BURST: f64 = 10.0;

/// Smallest swing, in degrees, that counts as part of a gesture.
const SWING: f64 = 12.0;
/// Nods and shakes are quicker than looking around: the slowest average swing, in seconds.
const MAX_SWING_TIME: f64 = 0.9;
const MIN_NOD_SWINGS: usize = 4;
const MIN_SHAKE_SWINGS: usize = 3;
/// The main axis has to move this many times more than the others.
const DOMINANCE: f64 = 2.0;

const MIN_TILT: f64 = 25.0;
const MIN_LOOK: f64 = 35.0;
/// Tilting or looking, and coming back, has to fit in this many seconds.
const MAX_GLANCE: f64 = 3.0;
/// A shake goes at least this far to its weaker side, as a share of the stronger one. Looking
/// aside repeatedly only overshoots a little.
const MIN_SHAKE_BALANCE: f64 = 0.35;
/// How far a glance may overshoot on the way back, as a share of the peak.
const MAX_OVERSHOOT: f64 = 0.6;
/// How far from the start, as a share of the peak, a glance may end.
const MAX_RETURN: f64 = 0.35;

#[derive(Debug, Clone, Copy)]
struct Sample {
    t: f64,
    q: Quat,
}

#[derive(Debug, Default)]
pub struct Detector {
    /// The last [`WINDOW`] while still, the whole burst while moving.
    samples: Vec<Sample>,
    /// When motion was last seen, while in a burst.
    last_motion: Option<f64>,
}

impl Detector {
    /// `t` is in seconds, from any fixed origin.
    pub fn push(&mut self, t: f64, q: Quat, mount: Mount) -> Option<Gesture> {
        // The buds go quiet when the head is still, so the burst may have ended before this sample.
        let gesture = self.tick(t, mount);
        self.samples.push(Sample { t, q });
        let before = self.samples.iter().rev().find(|s| s.t <= t - WINDOW).or(self.samples.first());
        if before.is_some_and(|s| s.q.angle_to(q) > MOTION) {
            self.last_motion = Some(t);
        } else if self.last_motion.is_none() {
            let keep = self.samples.iter().rposition(|s| s.t <= t - WINDOW).unwrap_or(0);
            self.samples.drain(..keep);
        }
        gesture
    }

    /// Ends the burst once the head has been still for [`WINDOW`]. Call it between samples too.
    pub fn tick(&mut self, t: f64, mount: Mount) -> Option<Gesture> {
        let last_motion = self.last_motion.filter(|last| t - last > WINDOW)?;
        self.last_motion = None;
        let last = self.samples.last().copied();
        let burst = std::mem::take(&mut self.samples);
        self.samples.extend(last);
        let end = burst.partition_point(|s| s.t <= last_motion);
        classify(&burst[..end], mount)
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

fn classify(burst: &[Sample], mount: Mount) -> Option<Gesture> {
    let (first, last) = (burst.first()?, burst.last()?);
    if last.t - first.t > MAX_BURST {
        return None;
    }
    let reference = Reference::new(first.q, mount);
    let axis = |pick: fn(Angles) -> f64| {
        Axis::new(burst.iter().map(|s| (s.t, pick(reference.angles(s.q)))).collect())
    };
    let (yaw, pitch, roll) = (axis(|a| a.yaw), axis(|a| a.pitch), axis(|a| a.roll));

    if pitch.dominates(&yaw, &roll) {
        return pitch.is_rhythmic(MIN_NOD_SWINGS).then_some(Gesture::Yes);
    }
    if yaw.dominates(&pitch, &roll) {
        if yaw.is_rhythmic(MIN_SHAKE_SWINGS) && yaw.balance() >= MIN_SHAKE_BALANCE {
            return Some(Gesture::No);
        }
        let peak = yaw.glance(MIN_LOOK)?;
        return Some(if peak > 0.0 { Gesture::LookLeft } else { Gesture::LookRight });
    }
    if roll.dominates(&yaw, &pitch) {
        let peak = roll.glance(MIN_TILT)?;
        return Some(if peak > 0.0 { Gesture::TiltRight } else { Gesture::TiltLeft });
    }
    None
}

/// One angle over a burst, starting at zero.
struct Axis {
    values: Vec<(f64, f64)>,
    /// Turning points at least [`SWING`] apart, including the start and the end of the motion.
    turns: Vec<(f64, f64)>,
}

impl Axis {
    fn new(values: Vec<(f64, f64)>) -> Self {
        let mut turns: Vec<(f64, f64)> = values.first().copied().into_iter().collect();
        let mut extreme = None;
        for &point in &values {
            let Some(&from) = turns.last() else { break };
            let current: (f64, f64) = match extreme {
                Some(current) => current,
                None if (point.1 - from.1).abs() >= SWING => *extreme.insert(point),
                None => {
                    // The buds are nearly silent while still, so time starts when the head leaves.
                    if (point.1 - from.1).abs() < MOTION {
                        turns[0].0 = point.0;
                    }
                    continue;
                }
            };
            let direction = (current.1 - from.1).signum();
            if (point.1 - current.1) * direction >= 0.0 {
                extreme = Some(point);
            } else if (current.1 - point.1) * direction >= SWING {
                turns.push(current);
                extreme = Some(point);
            }
        }
        turns.extend(extreme);
        Self { values, turns }
    }

    fn sides(&self) -> (f64, f64) {
        self.values.iter().fold((0.0, 0.0), |(low, high), &(_, v)| (v.min(low), v.max(high)))
    }

    fn range(&self) -> f64 {
        let (low, high) = self.sides();
        high - low
    }

    /// 1 when the motion went equally far to both sides, 0 when it stayed on one.
    fn balance(&self) -> f64 {
        let (low, high) = self.sides();
        (-low).min(high) / (-low).max(high).max(f64::EPSILON)
    }

    fn dominates(&self, a: &Self, b: &Self) -> bool {
        self.range() >= SWING && self.range() >= DOMINANCE * a.range().max(b.range())
    }

    fn is_rhythmic(&self, min_swings: usize) -> bool {
        let swings = self.turns.len().saturating_sub(1);
        swings >= min_swings && self.turn_time() / swings as f64 <= MAX_SWING_TIME
    }

    fn turn_time(&self) -> f64 {
        match (self.turns.first(), self.turns.last()) {
            (Some(first), Some(last)) => last.0 - first.0,
            _ => 0.0,
        }
    }

    /// The peak of a single trip away and back.
    fn glance(&self, min_peak: f64) -> Option<f64> {
        let [_, (_, peak), rest @ ..] = self.turns.as_slice() else { return None };
        let end = self.values.last()?.1;
        let is_single = !rest.is_empty() && rest.iter().all(|(_, v)| v.abs() <= peak.abs() * MAX_OVERSHOOT);
        let returned = end.abs() <= peak.abs() * MAX_RETURN;
        (peak.abs() >= min_peak && is_single && returned && self.turn_time() <= MAX_GLANCE).then_some(*peak)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording;

    /// Feeds a slice of a recording, as if the head was still before and after it.
    fn detect(name: &str, from: f64, to: f64) -> Vec<(f64, Gesture)> {
        let samples = recording::load(name);
        let mut detector = Detector::default();
        let mount = Mount::default();
        let first = recording::at(&samples, from);
        let mut found: Vec<_> =
            detector.push(from - 1.0, first, mount).map(|g| (from, g)).into_iter().collect();
        let mut last = from;
        for s in recording::between(&samples, from, to) {
            found.extend(detector.push(s.t, s.q, mount).map(|g| (s.t, g)));
            last = s.t;
        }
        found.extend(detector.tick(last + 0.5, mount).map(|g| (last, g)));
        found
    }

    fn names(name: &str, from: f64, to: f64) -> Vec<Gesture> {
        detect(name, from, to).into_iter().map(|(_, gesture)| gesture).collect()
    }

    #[test]
    fn a_whole_session_yields_only_the_gestures_made() {
        // Repeated tilts and looks without a pause count as fidgeting, so they yield nothing.
        assert_eq!(names("gestures", 0.0, 231.0), [Gesture::Yes, Gesture::No]);
        assert_eq!(names("axes", 0.0, 108.0), [Gesture::LookLeft; 3]);
    }

    #[test]
    fn single_gestures_cut_from_the_recording() {
        for (from, to, gesture) in [
            (79.0, 82.0, Gesture::Yes),
            (88.4, 90.2, Gesture::No),
            (102.0, 104.0, Gesture::TiltLeft),
            (105.0, 106.1, Gesture::TiltLeft),
            (112.7, 115.1, Gesture::TiltRight),
            (123.8, 125.6, Gesture::LookLeft),
            (132.3, 133.8, Gesture::LookRight),
        ] {
            assert_eq!(names("gestures", from, to), [gesture], "{from}");
        }
    }

    #[test]
    fn a_single_look_down_is_not_a_yes() {
        assert_eq!(names("gestures", 79.0, 81.1), []);
        assert_eq!(names("axes", 57.0, 65.8), []);
    }

    #[test]
    fn gaps_while_still_do_not_hide_the_end_of_a_burst() {
        let samples = recording::load("gestures");
        let mount = Mount::default();
        let mut detector = Detector::default();
        let mut last = Sample { t: 0.0, q: recording::at(&samples, 79.0) };
        for s in recording::between(&samples, 79.0, 82.0) {
            assert_eq!(detector.push(s.t, s.q, mount), None);
            last = Sample { t: s.t, q: s.q };
        }
        assert_eq!(detector.push(last.t + 1.0, last.q, mount), Some(Gesture::Yes));
        assert_eq!(detector.tick(last.t + 2.0, mount), None);
    }
}
