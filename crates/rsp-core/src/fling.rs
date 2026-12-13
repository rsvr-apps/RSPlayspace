//! Fling, spin and gravity: what the playspace does after you let go.
//!
//! While you grab, every frame's step is remembered (how far the world
//! moved and turned). Let go mid-swing and the last [`WINDOW_S`] of steps
//! become a velocity that carries on and slows down ([`Coast`]). Gravity
//! pulls you back down to the floor, so a throw upwards is a jump.
//!
//! Units follow [`crate::space::Offset`]: translations are in the current
//! standing frame (a constant one is a straight line in the game), and a
//! positive y moves the floor up, which is you going *down*.

use glam::Vec3;
use std::collections::VecDeque;

/// How much of the swing before letting go counts.
pub const WINDOW_S: f64 = 0.1;
/// Slower than this when you let go is "put down", not thrown: a careful
/// drag ends where you left it.
const MIN_SLIDE_MPS: f32 = 0.15;
const MIN_SPIN_RPS: f32 = 0.2;
/// The fastest throw (a 20× grab speed flick would otherwise send you
/// hundreds of metres a second).
pub const MAX_SLIDE_MPS: f32 = 15.0;
/// One turn a second at most.
pub const MAX_SPIN_RPS: f32 = std::f32::consts::TAU;
/// Below this it has stopped.
const STILL: f32 = 0.02;
/// Height above the floor that still counts as standing on it.
const ON_FLOOR_M: f32 = 1e-3;

/// The grab's recent steps.
#[derive(Clone, Debug, Default)]
pub struct Trail {
    /// (time, seconds the step took, translation, turn in radians).
    steps: VecDeque<(f64, f32, Vec3, f32)>,
}

impl Trail {
    pub fn clear(&mut self) {
        self.steps.clear();
    }

    pub fn push(&mut self, now: f64, dt: f32, t: Vec3, angle: f32) {
        self.steps.push_back((now, dt, t, angle));
        while self
            .steps
            .front()
            .is_some_and(|s| now - s.0 > WINDOW_S * 2.0)
        {
            self.steps.pop_front();
        }
    }

    /// The velocity of the last [`WINDOW_S`] before `now`: (m/s, rad/s),
    /// capped. `None`: held still, or not long enough to tell.
    pub fn throw(&self, now: f64) -> Option<(Vec3, f32)> {
        let (mut t, mut a, mut span) = (Vec3::ZERO, 0.0f32, 0.0f32);
        for s in self.steps.iter().filter(|s| now - s.0 <= WINDOW_S) {
            span += s.1;
            t += s.2;
            a += s.3;
        }
        if span < 0.02 {
            return None;
        }
        let mut slide = t / span;
        if slide.length() > MAX_SLIDE_MPS {
            slide = slide.normalize() * MAX_SLIDE_MPS;
        }
        if slide.length() < MIN_SLIDE_MPS {
            slide = Vec3::ZERO;
        }
        let mut spin = (a / span).clamp(-MAX_SPIN_RPS, MAX_SPIN_RPS);
        if spin.abs() < MIN_SPIN_RPS {
            spin = 0.0;
        }
        (slide != Vec3::ZERO || spin != 0.0).then_some((slide, spin))
    }
}

/// The motion left over after letting go.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Coast {
    /// m/s, standing frame (+y = falling).
    pub slide: Vec3,
    /// rad/s about the turn pivot (+ = the world turns left).
    pub spin: f32,
}

impl Coast {
    pub fn is_still(&self) -> bool {
        self.slide == Vec3::ZERO && self.spin == 0.0
    }

    /// One frame: the turn (radians) and the move (metres) to apply.
    /// `glide_s`: how long it takes to slow to about a third.
    /// `gravity`: m/s², or `None`. `height`: how far you are above the
    /// floor now (negative: below it, where gravity leaves you alone).
    pub fn step(
        &mut self,
        dt: f32,
        glide_s: f32,
        gravity: Option<f32>,
        height: f32,
    ) -> (f32, Vec3) {
        if dt <= 0.0 {
            return (0.0, Vec3::ZERO);
        }
        if let Some(g) = gravity {
            let airborne = height > ON_FLOOR_M || self.slide.y < 0.0;
            if airborne {
                self.slide.y += g * dt;
            } else {
                self.slide.y = 0.0;
            }
        }
        if self.is_still() {
            return (0.0, Vec3::ZERO);
        }
        let mut t = self.slide * dt;
        // Land: stop on the floor rather than sinking through it.
        if gravity.is_some() && height >= -ON_FLOOR_M && t.y > height {
            t.y = height.max(0.0);
            self.slide.y = 0.0;
        }
        let angle = self.spin * dt;
        // Friction; in the air only sideways (gravity owns up and down).
        let k = (-dt / glide_s.max(0.05)).exp();
        self.slide.x *= k;
        self.slide.z *= k;
        self.spin *= k;
        if gravity.is_none() {
            self.slide.y *= k;
            if self.slide.y.abs() < STILL {
                self.slide.y = 0.0;
            }
        }
        if self.slide.x.hypot(self.slide.z) < STILL {
            self.slide.x = 0.0;
            self.slide.z = 0.0;
        }
        if self.spin.abs() < STILL {
            self.spin = 0.0;
        }
        (angle, t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 90.0;

    fn swing(t: Vec3, angle: f32, frames: usize) -> (Trail, f64) {
        let mut tr = Trail::default();
        let mut now = 0.0;
        for _ in 0..frames {
            now += DT as f64;
            tr.push(now, DT, t * DT, angle * DT);
        }
        (tr, now)
    }

    #[test]
    fn a_throw_keeps_the_swing_speed() {
        let (tr, now) = swing(Vec3::new(2.0, 0.0, -1.0), 1.0, 30);
        let (v, w) = tr.throw(now + DT as f64).unwrap();
        assert!((v - Vec3::new(2.0, 0.0, -1.0)).length() < 1e-3, "{v}");
        assert!((w - 1.0).abs() < 1e-3);
    }

    #[test]
    fn letting_go_of_a_still_hand_throws_nothing() {
        let (tr, now) = swing(Vec3::new(0.05, 0.0, 0.0), 0.05, 30);
        assert_eq!(tr.throw(now), None);
        // Held still for a while after a fast swing: still nothing.
        let (mut tr, mut now) = swing(Vec3::new(3.0, 0.0, 0.0), 0.0, 30);
        for _ in 0..20 {
            now += DT as f64;
            tr.push(now, DT, Vec3::ZERO, 0.0);
        }
        assert_eq!(tr.throw(now), None);
    }

    #[test]
    fn throws_are_capped() {
        let (tr, now) = swing(Vec3::new(500.0, 0.0, 0.0), 100.0, 30);
        let (v, w) = tr.throw(now).unwrap();
        assert!((v.length() - MAX_SLIDE_MPS).abs() < 1e-3);
        assert_eq!(w, MAX_SPIN_RPS);
    }

    #[test]
    fn gliding_slows_down_and_stops() {
        let mut c = Coast {
            slide: Vec3::new(4.0, 0.0, 0.0),
            spin: 2.0,
        };
        let mut went = 0.0;
        for k in 0..90 * 20 {
            let (a, t) = c.step(DT, 1.0, None, 0.0);
            went += t.x;
            assert!(a >= 0.0);
            if c.is_still() {
                // About speed × glide time.
                assert!((3.5..4.1).contains(&went), "went {went} m in {k} frames");
                return;
            }
        }
        panic!("never stopped: {c:?}");
    }

    #[test]
    fn a_jump_comes_back_down_onto_the_floor() {
        // Thrown up at 4 m/s: up about v²/2g = 0.82 m, then down, landing
        // exactly on the floor.
        let mut c = Coast {
            slide: Vec3::new(0.0, -4.0, 0.0),
            spin: 0.0,
        };
        let mut height = 0.0f32;
        let mut top = 0.0f32;
        for _ in 0..90 * 5 {
            let (_, t) = c.step(DT, 1.0, Some(9.8), height);
            height -= t.y;
            top = top.max(height);
            assert!(height >= -1e-5, "fell through the floor: {height}");
        }
        assert!((0.75..0.9).contains(&top), "top {top}");
        assert!(height.abs() < 1e-5 && c.is_still(), "{height} {c:?}");
    }

    #[test]
    fn gravity_drops_you_from_where_you_let_go() {
        let mut c = Coast::default();
        let mut height = 1.5f32;
        let mut frames = 0;
        while height > 0.0 && frames < 900 {
            let (_, t) = c.step(DT, 1.0, Some(9.8), height);
            height -= t.y;
            frames += 1;
        }
        // √(2h/g) = 0.55 s.
        assert!((45..55).contains(&frames), "{frames}");
        assert_eq!(height, 0.0);
    }

    #[test]
    fn gravity_leaves_you_alone_below_the_floor() {
        let mut c = Coast::default();
        assert_eq!(c.step(DT, 1.0, Some(9.8), -0.5), (0.0, Vec3::ZERO));
        assert!(c.is_still());
    }
}
