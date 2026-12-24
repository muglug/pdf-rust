//! Scrolling with a trackpad the way macOS's own scroll views do it.
//!
//! The laws here were fitted to recordings of PDFKit's view, the one in Preview, on macOS 27. That
//! view coasts by a law of its own, a good deal less far than the events that the system sends to
//! other apps after the fingers left. Of those events only the first counts here: it doesn't come
//! if the user has turned inertia off, and then nothing coasts.
//!
//! Browsers don't tell of fingers that land or leave, only how far to scroll. There the content
//! coasts by the system's events, as on any other page, and [`Hearing`] tells from their sizes when
//! what is past an end has to spring back.

use std::collections::VecDeque;

use rune::Live;

/// AppKit's `NSScrollingBehaviorHyperbolicCoefficientTrackpad`.
const GIVE: f64 = 0.075;
/// How fast a stretch springs back, per second.
const SPRING: f64 = 12.5;
/// How much of its speed carries content past an edge.
const IMPACT: f64 = 0.31;
/// Coasting content loses `DRAG * v + FRICTION * sqrt(v)` of its speed `v` per second.
const DRAG: f64 = 1.4;
const FRICTION: f64 = 103.0;
/// The weight of the latest move in the speed that the fingers leave behind.
const RECENT: f64 = 0.2;
/// Fingers that rested this long, in seconds, leave none.
const RESTED: f64 = 0.1;
/// How far fingers move before it's clear which way they are going.
const DECIDED: f64 = 2.0;

/// The system starts to coast this soon after the fingers left, in seconds, if it does. It was
/// under 0.01 in recordings, and no fingers are back as fast.
const PROMPT: f64 = 0.03;
/// How long to wait for that by the clock of the frames, which may lag.
const PATIENCE: f64 = 0.06;
/// The system's coasting fades to moves this small, unless a finger stops it.
const FADED: f32 = 2.0;

// What follows was tried on recordings of swipes, with and without inertia. The start of every
// coasting was noticed, some 80 ms late, and next to no fingers were taken for one.

/// Events further apart than this, in seconds, aren't of one swipe.
const QUIET: f64 = 0.1;
/// Coasting is this many events in a row that didn't grow,
const STEADY: u32 = 4;
/// of which this many shrank,
const SHRUNK: u32 = 2;
/// but none by more than to this part and some. Fingers aren't as smooth.
const SMOOTH: f32 = 0.7;
const SOME: f32 = 2.0;
/// It never grows again, so this many events that have grown to this and some are new fingers.
const REGROWN: u32 = 2;
const GROWTH: (f32, f32) = (2.0, 3.0);

/// What the sizes of a trackpad's events tell of the fingers.
#[derive(Default)]
struct Hearing {
    recent: VecDeque<([f32; 2], f64)>,
    steady: u32,
    shrunk: u32,
    /// The least size since the content coasts, if it does.
    least: Option<f32>,
    grown: u32,
}

impl Hearing {
    /// Takes an event. Returns whether another swipe begins with it.
    fn hear(&mut self, by: [f32; 2], time: f64) -> bool {
        let size = |by: [f32; 2]| by[0].abs().max(by[1].abs());
        let now = size(by);
        let last = self.recent.back().copied();
        let turned = |last: [f32; 2]| last[0] * by[0] + last[1] * by[1] < 0.0;
        self.grown = match self.least {
            Some(least) if now > GROWTH.0 * least + GROWTH.1 => self.grown + 1,
            _ => 0,
        };
        let is_new = last.is_none_or(|(_, at)| time - at > QUIET)
            || self.least.is_some() && last.is_some_and(|(by, _)| turned(by))
            || self.grown >= REGROWN;
        if is_new {
            *self = Self::default();
        } else if let Some((last, _)) = last {
            let last = size(last);
            if now <= last && now >= SMOOTH * last - SOME && !turned(self.recent[0].0) {
                self.steady += 1;
                self.shrunk += u32::from(now < last);
            } else {
                (self.steady, self.shrunk) = (0, 0);
            }
            if self.least.is_some() || self.steady >= STEADY && self.shrunk >= SHRUNK {
                self.least = Some(self.least.unwrap_or(now).min(now));
            }
        }
        self.recent.push_back((by, time));
        while self.recent.len() > 6 {
            self.recent.pop_front();
        }
        is_new
    }

    fn coasts(&self) -> bool {
        self.least.is_some()
    }

    /// How fast the content has been moving, over more than one event as these may come in pairs.
    fn speed(&self, axis: usize) -> f64 {
        let (Some(first), Some(last)) = (self.recent.front(), self.recent.back()) else {
            return 0.0;
        };
        let far: f64 = (self.recent.iter().skip(1))
            .map(|(by, _)| -f64::from(by[axis]))
            .sum();
        if last.1 > first.1 {
            far / (last.1 - first.1)
        } else {
            0.0
        }
    }
}

/// Whether this system's own scroll views follow these laws. Rune has those of older ones, but not
/// in browsers, which don't say what version it is.
#[cfg(target_arch = "wasm32")]
pub fn is_needed() -> bool {
    crate::web::is_mac()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn is_needed() -> bool {
    static NEEDED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *NEEDED.get_or_init(|| {
        if !cfg!(target_os = "macos") {
            return false;
        }
        let about = std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist");
        about.is_ok_and(|text| major_version(&text).is_some_and(|v| v >= 27))
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn major_version(plist: &str) -> Option<u32> {
    let (_, rest) = plist.split_once("<key>ProductVersion</key>")?;
    let (_, rest) = rest.split_once("<string>")?;
    rest.split(['.', '<']).next()?.trim().parse().ok()
}

/// What holds content at its ends.
#[derive(Clone, Copy)]
struct Elastic {
    give: f64,
    spring: f64,
}

/// As Preview has it.
const HEARD: Elastic = Elastic {
    give: GIVE,
    spring: SPRING,
};
/// In a browser it's stiffer. That fingers left is noticed late there, and the system's coasting is
/// harder than Preview's, so with the same give content would go up to twice as far.
const UNHEARD: Elastic = Elastic {
    give: 0.045,
    spring: 18.0,
};

impl Elastic {
    /// How far content stretches when pulled `pull` past an edge of a view `view` long.
    fn stretch(self, pull: f64, view: f64) -> f64 {
        pull * self.give / (1.0 + pull.abs() * self.give / view)
    }

    /// The pull behind a stretch.
    fn pull(self, stretch: f64, view: f64) -> f64 {
        // It never quite gets as far as the length of the view.
        let stretch = stretch.clamp(-0.99 * view, 0.99 * view);
        stretch / self.give / (1.0 - stretch.abs() / view)
    }
}

/// How far content that starts at `speed` has come after `t` seconds, and its speed then.
fn coast(speed: f64, t: f64) -> (f64, f64) {
    // In terms of the square root of the speed the law is linear.
    let (b, k) = (DRAG / 2.0, FRICTION / DRAG);
    let whole = speed.abs().sqrt() + k;
    let t = t.min((whole / k).ln() / b);
    let left = (-b * t).exp();
    let far = whole * whole * (1.0 - left * left) / (2.0 * b) - 2.0 * k * whole * (1.0 - left) / b
        + k * k * t;
    let root = (whole * left - k).max(0.0);
    (far.copysign(speed), (root * root).copysign(speed))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Motion {
    Still,
    /// Under the fingers.
    Held,
    /// Let go, and to coast if the system says so.
    Waiting {
        from: f64,
        speed: f64,
        since: f64,
    },
    Coasting {
        from: f64,
        speed: f64,
        since: f64,
    },
    Springing {
        from: f64,
        speed: f64,
        since: f64,
    },
}

/// A scroll area moved by a trackpad.
pub struct Glide {
    /// Where the content is, which can be past its ends.
    at: [f64; 2],
    max: [f64; 2],
    view: [f64; 2],
    motion: Motion,
    /// The way this swipe goes, once that is clear.
    axis: Option<usize>,
    undecided: [f64; 2],
    /// Whether the swipe began during a bounce.
    caught: bool,
    speed: f64,
    heard: f64,
    lifted: f64,
    /// The size of the latest move of the system's own coasting, while that lasts.
    system: Option<f32>,
    /// Whether there are fingers on the trackpad.
    pub fingers: bool,
    /// What tells of them in a browser.
    hearing: Hearing,
    unheard: bool,
    /// Whether this swipe has done what it can, and the rest is the system's coasting.
    spent: bool,
    /// Whether content may go past its ends.
    pub bounces: bool,
    /// What to move the content by for the part that scrolling can't show.
    pub shift: Live<[f32; 2]>,
}

impl Glide {
    pub fn new() -> Self {
        Self {
            at: [0.0; 2],
            max: [0.0; 2],
            view: [1.0; 2],
            motion: Motion::Still,
            axis: None,
            undecided: [0.0; 2],
            caught: false,
            speed: 0.0,
            heard: 0.0,
            lifted: f64::NEG_INFINITY,
            system: None,
            fingers: false,
            hearing: Hearing::default(),
            unheard: false,
            spent: false,
            bounces: true,
            shift: Live::new([0.0; 2]),
        }
    }

    /// Where to scroll to.
    pub fn offset(&self) -> [f32; 2] {
        [0, 1].map(|i| self.at[i].clamp(0.0, self.max[i]) as f32)
    }

    /// Whether it moves by itself.
    pub fn is_moving(&self) -> bool {
        matches!(
            self.motion,
            Motion::Waiting { .. } | Motion::Coasting { .. } | Motion::Springing { .. }
        ) || self.unheard && self.motion == Motion::Held
    }

    pub fn is_active(&self) -> bool {
        self.motion != Motion::Still
    }

    /// Ends all motion, and any stretch at once.
    pub fn stop(&mut self) {
        self.motion = Motion::Still;
        self.at = self.offset().map(f64::from);
        self.show();
    }

    /// Moves by a turn of a mouse wheel, at once.
    pub fn nudge(&mut self, by: [f32; 2]) {
        for (at, by) in self.at.iter_mut().zip(by) {
            *at -= f64::from(by);
        }
        self.at = self.offset().map(f64::from);
        self.show();
    }

    /// Forgets the speed of the fingers.
    pub fn rest(&mut self) {
        self.speed = 0.0;
    }

    fn show(&self) {
        let offset = self.offset();
        self.shift
            .set([0, 1].map(|i| offset[i] - self.at[i] as f32));
    }

    fn elastic(&self) -> Elastic {
        if self.unheard { UNHEARD } else { HEARD }
    }

    fn past(&self, axis: usize) -> f64 {
        self.at[axis] - self.at[axis].clamp(0.0, self.max[axis])
    }

    /// Fingers land on an area that is scrolled to `offset`.
    pub fn begin(&mut self, offset: [f32; 2], max: [f32; 2], view: [f32; 2], time: f64) {
        if !self.is_active() {
            self.at = offset.map(f64::from);
        }
        self.max = max.map(|v| f64::from(v.max(0.0)));
        self.view = view.map(|v| f64::from(v.max(1.0)));
        self.caught = self.past(0) != 0.0 || self.past(1) != 0.0;
        self.motion = Motion::Held;
        self.fingers = true;
        self.system = None;
        self.axis = None;
        self.undecided = [0.0; 2];
        self.speed = 0.0;
        self.heard = time;
        self.show();
    }

    /// The fingers move the content by `by`.
    pub fn drag(&mut self, by: [f32; 2], time: f64) {
        if self.motion != Motion::Held {
            return;
        }
        let axis = if let Some(axis) = self.axis {
            self.undecided = by.map(f64::from);
            axis
        } else {
            for (sum, by) in self.undecided.iter_mut().zip(by) {
                *sum += f64::from(by);
            }
            let [x, y] = self.undecided.map(f64::abs);
            if x.max(y) < DECIDED {
                return;
            }
            let axis = usize::from(y >= x);
            self.axis = Some(axis);
            if self.past(1 - axis) != 0.0 {
                // Left over from a bounce the other way.
                self.at[1 - axis] = self.at[1 - axis].clamp(0.0, self.max[1 - axis]);
            }
            axis
        };
        let by = -self.undecided[axis];
        let gap = time - self.heard;
        if gap > RESTED {
            self.speed = 0.0;
        }
        self.speed += RECENT * (by / gap.max(1e-3) - self.speed);
        self.heard = time;
        if self.max[axis] < 0.5 {
            return;
        }
        let (past, view) = (self.past(axis), self.view[axis]);
        let edge = self.at[axis] - past;
        // What the fingers have pulled, as if nothing resisted. Fingers that catch a bounce and
        // take the content back in do so without the resistance, or nothing would seem to happen.
        let pulled = if self.caught && past * by < 0.0 {
            past + by
        } else {
            self.elastic().pull(past, view) + by
        };
        let eased = self.caught && past * by < 0.0 && past * pulled > 0.0;
        let to = edge + pulled;
        let end = to.clamp(0.0, self.max[axis]);
        self.at[axis] = if eased {
            to
        } else if self.bounces {
            end + self.elastic().stretch(to - end, view)
        } else {
            end
        };
        if self.past(axis) == 0.0 {
            self.caught = false;
        }
        self.show();
    }

    /// The fingers leave. `now` is the time of the frame.
    pub fn lift(&mut self, time: f64, now: f64) {
        self.fingers = false;
        self.lifted = time;
        if self.motion != Motion::Held {
            return;
        }
        let axis = self.axis.unwrap_or(1);
        let axis = if self.past(1 - axis) == 0.0 {
            axis
        } else {
            1 - axis
        };
        self.axis = Some(axis);
        let is_scrolling = self.max[axis] >= 0.5 && time - self.heard <= RESTED;
        let speed = if is_scrolling { self.speed } else { 0.0 };
        let (from, past) = (self.at[axis], self.past(axis));
        let returns = past * speed < 0.0 && speed.abs() > self.elastic().spring * past.abs();
        self.motion = if past != 0.0 && !returns {
            // The way back is the spring's alone.
            let speed = if past * speed > 0.0 { speed } else { 0.0 };
            Motion::Springing {
                from: past,
                speed,
                since: now,
            }
        } else if speed == 0.0 {
            Motion::Still
        } else {
            Motion::Waiting {
                from,
                speed,
                since: now,
            }
        };
    }

    /// Whether what begins now is the system's coasting, rather than another swipe.
    pub fn is_prompt(&self, time: f64) -> bool {
        !self.fingers && time - self.lifted <= PROMPT
    }

    /// Moves by an event that doesn't tell of the fingers, in an area as in [`Self::begin`]. `now`
    /// is the time of the frame.
    pub fn feel(
        &mut self,
        by: [f32; 2],
        (offset, max, view): ([f32; 2], [f32; 2], [f32; 2]),
        time: f64,
        now: f64,
    ) {
        let is_new = self.hearing.hear(by, time);
        if !is_new && self.spent {
            return;
        }
        // Something else may have scrolled during the swipe, as a key.
        if is_new || !self.is_active() {
            if self.motion == Motion::Held && self.past(0) == 0.0 && self.past(1) == 0.0 {
                self.motion = Motion::Still;
            }
            self.begin(offset, max, view, time);
            self.unheard = true;
            self.spent = false;
        }
        let before = [self.past(0), self.past(1)];
        self.drag(by, time);
        let Some(axis) = self.axis else { return };
        let (past, speed) = (self.past(axis), self.hearing.speed(axis));
        if !self.hearing.coasts() || past * speed <= 0.0 {
            return;
        }
        let speed = if before[axis] == 0.0 {
            speed
        } else {
            // The fingers left a little ago, so go on as fast as it was seen to move.
            let view = self.view[axis];
            let Elastic { give, spring } = self.elastic();
            let give = give * (1.0 - past.abs() / view).powi(2);
            (speed * give + spring * past) / IMPACT
        };
        self.fingers = false;
        self.spent = true;
        self.motion = Motion::Springing {
            from: past,
            speed,
            since: now,
        };
    }

    /// The system begins to coast.
    pub fn coast(&mut self) {
        self.system = Some(0.0);
        if let Motion::Waiting { from, speed, since } = self.motion {
            self.motion = Motion::Coasting { from, speed, since };
        }
    }

    /// Takes an event of the system's coasting. Returns whether it was one.
    pub fn system_moves(&mut self, by: [f32; 2], ended: bool) -> bool {
        let Some(last) = &mut self.system else {
            return false;
        };
        let size = by[0].abs().max(by[1].abs());
        if size > 0.0 {
            *last = size;
        }
        if ended {
            let stopped = *last > FADED;
            self.system = None;
            if stopped && matches!(self.motion, Motion::Coasting { .. }) {
                self.motion = Motion::Still;
            }
        }
        true
    }

    /// Moves on to the time of a frame.
    pub fn step(&mut self, now: f64) {
        if self.unheard && self.motion == Motion::Held && now - self.heard > QUIET {
            self.rest();
            self.lift(self.heard, now);
        }
        let axis = self.axis.unwrap_or(1);
        let max = self.max[axis];
        if let Motion::Waiting { since, .. } = self.motion
            && now - since > PATIENCE
        {
            let past = self.past(axis);
            self.motion = if past == 0.0 {
                Motion::Still
            } else {
                Motion::Springing {
                    from: past,
                    speed: 0.0,
                    since: now,
                }
            };
        }
        if let Motion::Coasting { from, speed, since } = self.motion {
            let t = (now - since).max(0.0);
            let (far, left) = coast(speed, t);
            let to = from + far;
            let end = if speed > 0.0 { max } else { 0.0 };
            if (to - end) * speed > 0.0 {
                // Find when it got to the edge, for the same bounce at any frame rate.
                let (mut before, mut after) = (0.0, t);
                for _ in 0..40 {
                    let middle = f64::midpoint(before, after);
                    if (from + coast(speed, middle).0 - end) * speed > 0.0 {
                        after = middle;
                    } else {
                        before = middle;
                    }
                }
                self.at[axis] = end;
                self.motion = if self.bounces {
                    Motion::Springing {
                        from: 0.0,
                        speed: coast(speed, after).1,
                        since: since + after,
                    }
                } else {
                    Motion::Still
                };
            } else {
                self.at[axis] = to;
                if left == 0.0 {
                    self.motion = Motion::Still;
                }
            }
        }
        if let Motion::Springing { from, speed, since } = self.motion {
            let t = (now - since).max(0.0);
            let spring = self.elastic().spring;
            let past = (from + IMPACT * speed * t) * (-spring * t).exp();
            let end = self.at[axis].clamp(0.0, max);
            // On its way out it starts from nothing.
            if past.abs() < 0.25 && t > 1.0 / spring {
                self.at[axis] = end;
                self.motion = Motion::Still;
            } else {
                self.at[axis] = end + past;
            }
        }
        self.show();
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const FRAME: f64 = 1.0 / 120.0;

    /// A swipe as it was recorded: moves of the fingers, and then of the system's coasting.
    pub const FINGERS: &[f32] = &[
        1.0, 5.0, 9.0, 26.0, 32.0, 35.0, 39.0, 41.0, 32.0, 28.0, 25.0, 28.0, 25.0,
    ];
    pub const COASTING: &[f32] = &[
        52.0, 57.0, 60.0, 58.0, 58.0, 56.0, 56.0, 53.0, 53.0, 50.0, 50.0, 49.0, 47.0, 46.0, 46.0,
        45.0, 43.0, 41.0, 40.0, 40.0, 38.0, 38.0, 36.0, 34.0, 34.0, 32.0, 32.0, 30.0, 30.0, 28.0,
        27.0, 27.0, 26.0, 25.0, 24.0, 23.0, 21.0, 21.0, 21.0, 20.0, 19.0, 17.0, 17.0, 17.0, 17.0,
        15.0, 15.0, 13.0, 13.0, 13.0, 13.0, 11.0, 11.0, 11.0, 10.0, 10.0, 10.0, 8.0, 8.0, 8.0, 8.0,
        7.0, 7.0, 7.0, 7.0, 6.0, 6.0, 6.0, 5.0, 5.0, 5.0, 5.0, 5.0, 4.0, 4.0, 4.0, 4.0, 4.0,
    ];

    fn glide(at: f32) -> Glide {
        let mut g = Glide::new();
        g.begin([0.0, at], [0.0, 10_000.0], [800.0, 600.0], 0.0);
        g
    }

    /// Moves the content by `by` for each of `count` events, and returns the time of the last.
    fn drag(g: &mut Glide, by: f32, count: usize, mut time: f64) -> f64 {
        for _ in 0..count {
            time += FRAME;
            g.drag([0.0, by], time);
        }
        time
    }

    #[test]
    fn stretches_as_appkit_does() {
        // By `_NSHyperbolicElasticDeltaForReboundDelta`.
        for (pulled, stretched) in [
            (10.0, 0.749_063_670),
            (400.0, 28.571_428_571),
            (1200.0, 78.260_869_565),
        ] {
            assert!((HEARD.stretch(pulled, 600.0) - stretched).abs() < 1e-6);
            assert!((HEARD.stretch(-pulled, 600.0) + stretched).abs() < 1e-6);
            assert!((HEARD.pull(stretched, 600.0) - pulled).abs() < 1e-5);
        }
        let mut g = glide(0.0);
        drag(&mut g, 10.0, 40, 0.0);
        assert!((g.at[1] + 28.57).abs() < 0.01, "{}", g.at[1]);
        assert_eq!(g.offset(), [0.0, 0.0]);
        assert!((g.shift.get()[1] - 28.57).abs() < 0.01);
    }

    #[test]
    fn coasts_as_far_as_preview() {
        // The speeds and distances of coasts recorded in PDFKit's view.
        for (speed, seconds, distance) in [
            (1005.0, 0.392, 155.0),
            (1774.0, 0.558, 340.0),
            (4575.0, 0.633, 1166.0),
            (7281.0, 0.458, 1850.0),
            (4040.0, 0.792, 1015.0),
            (13791.0, 0.592, 4140.0),
        ] {
            let (far, _) = coast(speed, seconds);
            assert!((far / distance - 1.0).abs() < 0.04, "{far} for {distance}");
            assert!((coast(-speed, seconds).0 + far).abs() < 1e-9);
        }
    }

    #[test]
    fn a_swipe_coasts_to_a_stop() {
        let mut g = glide(3000.0);
        let time = drag(&mut g, -10.0, 20, 0.0);
        assert!((g.at[1] - 3200.0).abs() < 1e-6);
        g.lift(time, time);
        g.coast();
        let mut last = g.at[1];
        let mut now = time;
        while g.is_moving() {
            now += FRAME;
            g.step(now);
            assert!(g.at[1] >= last);
            last = g.at[1];
        }
        // As AppKit's own does after the same events.
        assert!((last - 3400.0).abs() < 8.0, "{last}");
        assert!((0.5..1.2).contains(&(now - time)), "{now}");
    }

    #[test]
    fn fingers_that_rest_leave_no_speed() {
        let mut g = glide(3000.0);
        let time = drag(&mut g, -10.0, 20, 0.0);
        g.lift(time + 0.2, time + 0.2);
        assert!(!g.is_active());
    }

    #[test]
    fn nothing_coasts_unless_the_system_does() {
        let mut g = glide(3000.0);
        let time = drag(&mut g, -10.0, 20, 0.0);
        g.lift(time, time);
        g.step(time + 0.01);
        g.step(time + 0.1);
        assert!(!g.is_active());
        assert!((g.at[1] - 3200.0).abs() < 1e-6);
        assert!(!g.is_prompt(time + 0.1));

        // Flung back from a stretch, it still returns.
        let mut g = glide(0.0);
        let time = drag(&mut g, 10.0, 4, 0.0);
        let time = drag(&mut g, -10.0, 3, time);
        g.lift(time, time);
        for i in 1..200 {
            g.step(time + f64::from(i) * FRAME);
        }
        assert_eq!(g.at[1], 0.0);
        assert!(!g.is_active());
    }

    #[test]
    fn a_finger_stops_a_coast() {
        for (last, stops) in [(-20.0, true), (-1.0, false)] {
            let mut g = glide(3000.0);
            let time = drag(&mut g, -10.0, 20, 0.0);
            g.lift(time, time);
            assert!(g.is_prompt(time + 0.008));
            g.coast();
            g.step(time + 0.1);
            assert!(g.system_moves([0.0, last], false));
            assert!(g.system_moves([0.0, 0.0], true));
            assert_eq!(!g.is_active(), stops);
            assert!(!g.system_moves([0.0, last], false));
        }
    }

    #[test]
    fn a_coast_bounces_off_the_edge_the_same_at_any_frame_rate() {
        let furthest = |rate: f64| {
            let mut g = glide(300.0);
            let time = drag(&mut g, 30.0, 6, 0.0);
            g.lift(time, time);
            g.coast();
            let (mut now, mut top) = (time, 0.0_f64);
            while g.is_moving() {
                now += 1.0 / rate;
                g.step(now);
                top = top.min(g.at[1]);
            }
            assert_eq!(g.at[1], 0.0);
            assert_eq!(g.shift.get(), [0.0, 0.0]);
            top
        };
        let (slow, fast) = (furthest(60.0), furthest(240.0));
        assert!((slow - fast).abs() < 0.5, "{slow} {fast}");
        assert!((-32.0..-18.0).contains(&fast), "{fast}");
    }

    #[test]
    fn a_swipe_that_catches_a_bounce_goes_with_the_fingers() {
        let mut g = glide(0.0);
        let time = drag(&mut g, 10.0, 40, 0.0);
        g.lift(time, time);
        g.step(time + 0.05);
        let from = g.at[1];
        assert!(from < -20.0);
        g.begin([0.0; 2], [0.0, 10_000.0], [800.0, 600.0], time + 0.05);
        drag(&mut g, -10.0, 10, time + 0.05);
        assert!((g.at[1] - (from + 100.0)).abs() < 0.01, "{}", g.at[1]);
    }

    #[test]
    fn pushing_back_without_lifting_retraces_the_stretch() {
        let mut g = glide(0.0);
        let time = drag(&mut g, 10.0, 40, 0.0);
        let time = drag(&mut g, -10.0, 20, time);
        assert!((g.at[1] + HEARD.stretch(200.0, 600.0)).abs() < 1e-6);
        drag(&mut g, -10.0, 30, time);
        assert!((g.at[1] - 100.0).abs() < 1e-6);
    }

    #[test]
    fn a_swipe_keeps_to_one_axis() {
        let mut g = Glide::new();
        g.begin([300.0; 2], [1000.0; 2], [800.0, 600.0], 0.0);
        g.drag([0.0, -1.0], 0.01);
        assert_eq!(g.at, [300.0; 2]);
        for i in 2..12 {
            g.drag([-3.0, -10.0], f64::from(i) * 0.01);
        }
        assert_eq!(g.at, [300.0, 401.0]);
    }

    #[test]
    fn nothing_moves_where_everything_shows() {
        let mut g = glide(0.0);
        g.begin([0.0; 2], [0.0; 2], [800.0, 600.0], 0.0);
        let time = drag(&mut g, 10.0, 20, 0.0);
        g.lift(time, time);
        assert_eq!(g.at, [0.0; 2]);
        assert!(!g.is_active());
    }

    #[test]
    fn reads_the_version_of_the_system() {
        let plist = "<key>ProductVersion</key>\n\t<string>27.2.1</string>";
        assert_eq!(major_version(plist), Some(27));
        assert_eq!(major_version("<dict/>"), None);
    }

    const AREA: ([f32; 2], [f32; 2], [f32; 2]) = ([0.0, 300.0], [0.0, 10_000.0], [800.0, 600.0]);

    /// Feels moves, one a frame, and returns where they took the content.
    fn feel(g: &mut Glide, moves: &[f32], from: f32, time: &mut f64) -> Vec<f64> {
        let at = |&by: &f32| {
            *time += FRAME;
            g.step(*time);
            let (_, max, view) = AREA;
            g.feel([0.0, by], ([0.0, from], max, view), *time, *time);
            g.at[1]
        };
        moves.iter().map(at).collect()
    }

    fn rest(g: &mut Glide, time: &mut f64, seconds: f64) -> Vec<f64> {
        let end = *time + seconds;
        let mut places = vec![];
        while *time < end {
            *time += FRAME;
            g.step(*time);
            places.push(g.at[1]);
        }
        places
    }

    #[test]
    fn bounces_once_where_nothing_tells_of_the_fingers() {
        let (mut g, mut time) = (Glide::new(), 0.0);
        let mut places = feel(&mut g, FINGERS, 700.0, &mut time);
        let moved: f32 = FINGERS.iter().sum();
        assert!((places.last().unwrap() - f64::from(700.0 - moved)).abs() < 0.01);
        places.extend(feel(&mut g, COASTING, 700.0, &mut time));
        places.extend(rest(&mut g, &mut time, 0.5));
        let top = places.iter().copied().fold(0.0, f64::min);
        assert!((-80.0..-20.0).contains(&top), "{top}");
        // It goes there and back without a turn on the way.
        let out = places.iter().position(|&p| p == top).unwrap();
        assert!(places[..out].is_sorted_by(|a, b| a >= b));
        assert!(places[out..].is_sorted());
        assert_eq!((g.at[1], g.motion), (0.0, Motion::Still));
    }

    #[test]
    fn springs_back_soon_after_an_unheard_pull() {
        let (mut g, mut time) = (Glide::new(), 0.0);
        feel(&mut g, FINGERS, 0.0, &mut time);
        let pulled = g.at[1];
        assert!(pulled < -10.0, "{pulled}");
        // The fingers may have stopped only.
        rest(&mut g, &mut time, 0.09);
        assert_eq!(g.at[1], pulled);
        rest(&mut g, &mut time, 1.0);
        assert_eq!((g.at[1], g.is_active(), g.fingers), (0.0, false, false));
        // Let go of in full swing, it goes on smoothly before it does.
        time += 1.0;
        let mut places = feel(&mut g, FINGERS, 0.0, &mut time);
        places.extend(feel(&mut g, COASTING, 0.0, &mut time));
        places.extend(rest(&mut g, &mut time, 1.0));
        let steps: Vec<f64> = places.windows(2).map(|p| p[1] - p[0]).collect();
        let jolt = steps.windows(2).map(|s| (s[1] - s[0]).abs());
        assert!(jolt.fold(0.0, f64::max) < 3.0, "{places:.1?}");
        assert_eq!(g.at[1], 0.0);
    }

    #[test]
    fn answers_new_fingers_while_the_system_coasts() {
        for turn in [-1.0, 1.0] {
            let (mut g, mut time) = (Glide::new(), 0.0);
            feel(&mut g, FINGERS, 0.0, &mut time);
            feel(&mut g, &COASTING[..60], 0.0, &mut time);
            assert!(g.spent);
            let again: Vec<f32> = FINGERS.iter().map(|by| by * turn).collect();
            let places = feel(&mut g, &again, 0.0, &mut time);
            assert!(!g.spent, "{turn}");
            assert!(
                places.last().unwrap() * f64::from(turn) < -10.0,
                "{places:?}"
            );
        }
    }
}
