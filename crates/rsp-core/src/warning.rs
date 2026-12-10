//! Boundary warning: when your head or a hand comes close to a wall of
//! the room setup, show SteamVR's boundary and buzz the controller.
//!
//! Read only: the walls come from SteamVR's live collision bounds, in the
//! real room (no playspace offset), and poses are compared in that same
//! room, so a moved playspace doesn't fool it.

use crate::autoturn::Wall;
use glam::Vec2;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WarningCfg {
    /// Warn when your head or a hand gets close to a wall.
    pub enabled: bool,
    /// How close counts, metres.
    pub distance: f32,
    /// Show SteamVR's boundary while you're close.
    pub show: bool,
    /// Buzz the controller(s) while you're close.
    pub buzz: bool,
    /// Keep SteamVR's boundary shown all the time.
    pub always_show: bool,
}

impl Default for WarningCfg {
    fn default() -> Self {
        WarningCfg { enabled: false, distance: 0.4, show: true, buzz: true, always_show: false }
    }
}

impl WarningCfg {
    pub const MIN_DISTANCE: f32 = 0.1;
    pub const MAX_DISTANCE: f32 = 1.5;

    /// Distance kept in range (a hand-edited file can't break it).
    pub fn distance(&self) -> f32 {
        if self.distance.is_finite() {
            self.distance.clamp(Self::MIN_DISTANCE, Self::MAX_DISTANCE)
        } else {
            0.4
        }
    }
}

/// Distance from `p` (room x, z) to the nearest wall; 0 outside the
/// boundary. `None` without walls.
pub fn wall_distance(walls: &[Wall], p: Vec2) -> Option<f32> {
    let nearest = walls.iter().map(|w| w.distance(p)).reduce(f32::min)?;
    // Even-odd test along +x for "inside the room"; needs a closed
    // outline (three walls or more). Outside counts as at the wall.
    let crossings = walls
        .iter()
        .filter(|w| {
            (w.a.y > p.y) != (w.b.y > p.y)
                && w.a.x + (p.y - w.a.y) / (w.b.y - w.a.y) * (w.b.x - w.a.x) > p.x
        })
        .count();
    Some(if walls.len() >= 3 && crossings % 2 == 0 { 0.0 } else { nearest })
}

/// Extra distance before a warning ends, so standing at the line doesn't
/// flicker it.
pub const HYSTERESIS: f32 = 0.1;
/// Seconds between buzzes while close.
pub const BUZZ_S: f64 = 0.5;

/// What the warning wants this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Step {
    pub near: bool,
    /// Buzz now: left, right.
    pub buzz: [bool; 2],
}

/// Near / far with hysteresis; buzzes paced.
#[derive(Clone, Debug, Default)]
pub struct Warning {
    near: bool,
    last_buzz: Option<f64>,
}

impl Warning {
    /// `head`, `hands`: each one's distance to the nearest wall (`None` =
    /// not tracked). A hand buzzes when it is close; both when the head is.
    pub fn update(&mut self, now: f64, warn_at: f32, head: Option<f32>, hands: [Option<f32>; 2]) -> Step {
        let close = |d: Option<f32>, at: f32| d.is_some_and(|d| d < at);
        let at = if self.near { warn_at + HYSTERESIS } else { warn_at };
        self.near = close(head, at) || hands.iter().any(|&h| close(h, at));
        let mut step = Step { near: self.near, buzz: [false; 2] };
        if !self.near {
            self.last_buzz = None;
            return step;
        }
        if self.last_buzz.is_none_or(|t| now - t >= BUZZ_S || t > now) {
            self.last_buzz = Some(now);
            let head_close = close(head, at);
            for (i, &h) in hands.iter().enumerate() {
                step.buzz[i] = h.is_some() && (head_close || close(h, at));
            }
        }
        step
    }

    pub fn reset(&mut self) {
        *self = Warning::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autoturn::walls_from_quads;

    /// A 4 x 3 m room around the origin, walls 2.5 m high.
    fn room() -> Vec<Wall> {
        let c = [[-2.0, -1.5], [2.0, -1.5], [2.0, 1.5], [-2.0, 1.5]];
        let quads: Vec<[[f32; 3]; 4]> = (0..4)
            .map(|i| {
                let (a, b) = (c[i], c[(i + 1) % 4]);
                [[a[0], 0.0, a[1]], [b[0], 0.0, b[1]], [b[0], 2.5, b[1]], [a[0], 2.5, a[1]]]
            })
            .collect();
        walls_from_quads(&quads)
    }

    #[test]
    fn distance_inside_outside_and_without_walls() {
        let w = room();
        let d = |x, z| wall_distance(&w, Vec2::new(x, z)).unwrap();
        assert!((d(0.0, 0.0) - 1.5).abs() < 1e-5);
        assert!((d(1.7, 0.0) - 0.3).abs() < 1e-5);
        assert!((d(-1.9, 1.4) - 0.1).abs() < 1e-5);
        assert_eq!(d(3.0, 0.0), 0.0);
        assert_eq!(wall_distance(&[], Vec2::ZERO), None);
    }

    #[test]
    fn hysteresis_and_paced_buzzes() {
        let mut w = Warning::default();
        assert!(!w.update(0.0, 0.4, Some(1.0), [Some(1.0), None]).near);
        let s = w.update(1.0, 0.4, Some(1.0), [None, Some(0.3)]);
        assert!(s.near);
        assert_eq!(s.buzz, [false, true]);
        assert_eq!(w.update(1.2, 0.4, Some(1.0), [None, Some(0.3)]).buzz, [false, false]);
        assert_eq!(w.update(1.6, 0.4, Some(1.0), [None, Some(0.3)]).buzz, [false, true]);
        assert!(w.update(2.0, 0.4, Some(1.0), [None, Some(0.45)]).near);
        assert!(!w.update(2.1, 0.4, Some(1.0), [None, Some(0.55)]).near);
        // Head close: both tracked hands buzz.
        assert_eq!(w.update(3.0, 0.4, Some(0.2), [Some(0.9), Some(0.9)]).buzz, [true, true]);
    }

    #[test]
    fn distance_is_clamped() {
        let mut c = WarningCfg { distance: 9.0, ..Default::default() };
        assert_eq!(c.distance(), WarningCfg::MAX_DISTANCE);
        c.distance = f32::NAN;
        assert_eq!(c.distance(), 0.4);
    }
}
