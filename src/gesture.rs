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
/// Stopping this close (degrees) to where the burst began ends it right away. Stopping further
/// off may be a pause before coming back, which gets [`MAX_PAUSE`] seconds.
const HOME: f64 = 15.0;
const MAX_PAUSE: f64 = 0.8;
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
/// Side to side, in degrees. Reading and looking around reached 45 in recordings, a real shake 110.
const MIN_SHAKE_RANGE: f64 = 60.0;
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
    /// This burst already gave its gesture.
    reported: bool,
}

impl Detector {
    /// `t` is in seconds, from any fixed origin.
    pub fn push(&mut self, t: f64, q: Quat, mount: Mount) -> Option<Gesture> {
        // The buds go quiet when the head is still, so the burst may have ended before this sample.
        let ended = self.tick(t, mount);
        self.samples.push(Sample { t, q });
        let recent = self.samples.iter().rposition(|s| s.t <= t - WINDOW).unwrap_or(0);
        // Every recent sample counts: at the turning point of a nod the first and last are alike.
        if self.samples[recent..].iter().any(|s| s.q.angle_to(q) > MOTION) {
            self.last_motion = Some(t);
            return ended.or_else(|| self.report(repeated, mount));
        }
        match self.last_motion {
            Some(_) if self.is_home() => return ended.or_else(|| self.finish(mount)),
            Some(_) => {}
            None => drop(self.samples.drain(..recent)),
        }
        ended
    }

    /// Ends the burst when the head stopped or the buds went quiet. Call it between samples.
    pub fn tick(&mut self, t: f64, mount: Mount) -> Option<Gesture> {
        let last_motion = self.last_motion?;
        let quiet = self.samples.last().is_some_and(|last| t - last.t > WINDOW);
        let is_over = if self.is_home() { quiet } else { t - last_motion > MAX_PAUSE };
        if is_over { self.finish(mount) } else { None }
    }

    fn is_home(&self) -> bool {
        match (self.samples.first(), self.samples.last()) {
            (Some(first), Some(last)) => first.q.angle_to(last.q) <= HOME,
            _ => true,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    fn finish(&mut self, mount: Mount) -> Option<Gesture> {
        let gesture = self.report(|motion| repeated(motion).or_else(|| glance(motion)), mount);
        self.samples.drain(..self.samples.len().saturating_sub(1));
        self.last_motion = None;
        self.reported = false;
        gesture
    }

    fn report(&mut self, classify: fn(&Motion) -> Option<Gesture>, mount: Mount) -> Option<Gesture> {
        let (first, last) = (self.samples.first()?, self.samples.last()?);
        if self.reported || last.t - first.t > MAX_BURST {
            return None;
        }
        let gesture = classify(&Motion::new(&self.samples, Reference::new(first.q, mount)));
        self.reported = gesture.is_some();
        gesture
    }
}

struct Motion {
    yaw: Axis,
    pitch: Axis,
    roll: Axis,
}

impl Motion {
    fn new(burst: &[Sample], reference: Reference) -> Self {
        let angles: Vec<_> = burst.iter().map(|s| (s.t, reference.angles(s.q))).collect();
        let axis = |pick: fn(&Angles) -> f64| Axis::new(angles.iter().map(|(t, a)| (*t, pick(a))).collect());
        Self { yaw: axis(|a| a.yaw), pitch: axis(|a| a.pitch), roll: axis(|a| a.roll) }
    }
}

/// Gestures made of repetition are certain before the head stops.
fn repeated(Motion { yaw, pitch, roll }: &Motion) -> Option<Gesture> {
    if pitch.dominates(yaw, roll) && pitch.is_rhythmic(MIN_NOD_SWINGS) {
        return Some(Gesture::Yes);
    }
    let is_shake = yaw.dominates(pitch, roll)
        && yaw.is_rhythmic(MIN_SHAKE_SWINGS)
        && yaw.range() >= MIN_SHAKE_RANGE
        && yaw.balance() >= MIN_SHAKE_BALANCE;
    is_shake.then_some(Gesture::No)
}

/// Gestures that go once and come back, only certain when nothing follows.
fn glance(Motion { yaw, pitch, roll }: &Motion) -> Option<Gesture> {
    if yaw.dominates(pitch, roll) {
        let peak = yaw.glance(MIN_LOOK)?;
        return Some(if peak > 0.0 { Gesture::LookLeft } else { Gesture::LookRight });
    }
    if roll.dominates(yaw, pitch) {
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
        // When each one was made. Everything else in the recording is ordinary movement.
        let made = [
            (Gesture::Yes, 79.0, 86.5),
            (Gesture::No, 88.0, 98.0),
            // A real look aside while getting ready for the tilts.
            (Gesture::LookLeft, 98.0, 102.5),
            (Gesture::TiltLeft, 98.0, 111.0),
            (Gesture::TiltRight, 112.0, 123.5),
            (Gesture::LookLeft, 123.5, 131.0),
            (Gesture::LookRight, 132.0, 139.0),
        ];
        let found = detect("gestures", 0.0, 231.0);
        for (t, gesture) in &found {
            assert!(made.iter().any(|(g, from, to)| g == gesture && (from..=to).contains(&t)), "{found:.1?}");
        }
        // Tilts and looks were repeated without a pause, so not every one stands out.
        for gesture in [Gesture::Yes, Gesture::No] {
            assert_eq!(found.iter().filter(|(_, g)| *g == gesture).count(), 1, "{found:.1?}");
        }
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
        let mut last = Sample { t: 0.0, q: recording::at(&samples, 112.7) };
        for s in recording::between(&samples, 112.7, 115.1) {
            assert_eq!(detector.push(s.t, s.q, mount), None);
            last = Sample { t: s.t, q: s.q };
        }
        assert_eq!(detector.push(last.t + 1.0, last.q, mount), Some(Gesture::TiltRight));
        assert_eq!(detector.tick(last.t + 2.0, mount), None);
    }

    /// Seconds from the end of the motion to the gesture; negative while still moving.
    fn delay(from: f64, to: f64) -> f64 {
        let samples = recording::load("gestures");
        let mount = Mount::default();
        let mut detector = Detector::default();
        let mut last = Sample { t: from - 1.0, q: recording::at(&samples, from) };
        detector.push(last.t, last.q, mount);
        for s in recording::between(&samples, from, to) {
            last = Sample { t: s.t, q: s.q };
            if detector.push(s.t, s.q, mount).is_some() {
                return s.t - to;
            }
        }
        let still = (1..80).map(|i| last.t + f64::from(i) * 0.025);
        still.into_iter().find(|&t| detector.push(t, last.q, mount).is_some()).unwrap() - last.t
    }

    #[test]
    fn a_silent_pause_while_turned_away_does_not_split_a_look() {
        let samples = recording::load("gestures");
        let mount = Mount::default();
        let mut detector = Detector::default();
        let mut found = vec![];
        for s in recording::between(&samples, 123.8, 125.6) {
            let t = if s.t > 124.8 { s.t + 0.5 } else { s.t };
            found.extend(detector.tick(t - 0.01, mount));
            found.extend(detector.push(t, s.q, mount));
        }
        found.extend(detector.tick(127.0, mount));
        assert_eq!(found, [Gesture::LookLeft]);
    }

    #[test]
    fn gestures_are_reported_promptly() {
        let (yes, no) = (delay(79.0, 82.0), delay(88.4, 90.2));
        assert!(yes <= 0.0 && no <= 0.0, "{yes:.2} {no:.2}");
        for (from, to) in [(112.7, 115.1), (123.8, 125.6), (132.3, 133.8)] {
            let delay = delay(from, to);
            assert!(delay <= WINDOW + 0.05, "{from}: {delay:.2}");
        }
    }
}
