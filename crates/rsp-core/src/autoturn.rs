//! Auto-turn: walk up to a chaperone wall and the world turns, so that
//! carrying on "forward" in the game has you walking along the wall in
//! your room. Also counts how far you've turned, so it can turn you the
//! way that untwists a headset cable.
//!
//! Everything here is in the *room* frame: the base standing frame
//! (room setup), which doesn't move when the playspace does. Angles use
//! [`crate::space::yaw_of`]'s convention: 0 = facing -Z, positive = left.

use crate::settings::{AutoTurnCfg, TurnStyle};
use crate::space::wrap;
use glam::Vec2;
use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// A wall: its two floor corners (x, z), in the room frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wall {
    pub a: Vec2,
    pub b: Vec2,
}

impl Wall {
    pub fn nearest(&self, p: Vec2) -> Vec2 {
        let ab = self.b - self.a;
        let len2 = ab.length_squared();
        if len2 < 1e-9 {
            return self.a;
        }
        let t = ((p - self.a).dot(ab) / len2).clamp(0.0, 1.0);
        self.a + ab * t
    }

    pub fn distance(&self, p: Vec2) -> f32 {
        (p - self.nearest(p)).length()
    }

    /// Heading of the direction a → b.
    fn heading(&self) -> f32 {
        heading(self.b - self.a)
    }
}

/// Yaw of a floor direction (x, z).
pub fn heading(d: Vec2) -> f32 {
    (-d.x).atan2(-d.y)
}

fn direction(yaw: f32) -> Vec2 {
    Vec2::new(-yaw.sin(), -yaw.cos())
}

/// Walls from SteamVR's collision quads (each quad's corners as
/// [x, y, z]): the two lowest corners of each quad, in order.
pub fn walls_from_quads(quads: &[[[f32; 3]; 4]]) -> Vec<Wall> {
    quads
        .iter()
        .filter_map(|q| {
            let mut c: Vec<[f32; 3]> = q.to_vec();
            c.sort_by(|a, b| a[1].total_cmp(&b[1]));
            let (p, r) = (Vec2::new(c[0][0], c[0][2]), Vec2::new(c[1][0], c[1][2]));
            ((p - r).length() > 0.05).then_some(Wall { a: p, b: r })
        })
        .collect()
}

/// Running total of how far the user has physically turned (radians,
/// positive = left). One full turn = 2π.
#[derive(Clone, Copy, Debug, Default)]
pub struct Twist {
    last: Option<f32>,
    pub total: f32,
}

impl Twist {
    /// Feed this frame's room-frame head yaw, or `None` while the
    /// headset isn't tracking. A gap keeps the last heading, so turning
    /// while tracking is lost (under half a turn) still counts.
    pub fn update(&mut self, yaw: Option<f32>) {
        let Some(y) = yaw else { return };
        if let Some(l) = self.last {
            self.total += wrap(y - l);
        }
        self.last = Some(y);
    }

    /// The room frame itself turned by `d` (a recenter): the head's
    /// heading in it jumps by -d without the user turning.
    pub fn frame_turned(&mut self, d: f32) {
        if let Some(l) = self.last.as_mut() {
            *l = wrap(*l - d);
        }
    }

    pub fn turns(&self) -> f32 {
        self.total / TAU
    }

    pub fn reset(&mut self) {
        self.total = 0.0;
    }

    /// The total as text, to carry it to the next session (the cable is
    /// as twisted after a restart as before it).
    pub fn to_text(&self) -> String {
        format!("{}\n", self.total)
    }

    /// Carry over a total saved by [`Self::to_text`]. Only the turns
    /// come back, not the heading: the room may have been set up again
    /// in between. Unreadable or absurd text is ignored (false).
    pub fn resume(&mut self, text: &str) -> bool {
        match text.trim().parse::<f32>() {
            Ok(t) if t.is_finite() && t.abs() <= 100.0 * TAU => {
                self.total = t;
                true
            }
            _ => false,
        }
    }
}

/// Auto-turn state between frames.
#[derive(Clone, Debug, Default)]
pub struct AutoTurn {
    /// Per wall: already triggered, waiting until the user backs off.
    armed_off: Vec<bool>,
    /// Smooth style: turn still to do, radians.
    remaining: f32,
}

impl AutoTurn {
    /// Turn to apply to the playspace this frame (radians, about the
    /// head; see [`crate::space::Offset::turned`]). `twist`: total
    /// physical turn so far ([`Twist::total`]).
    pub fn update(
        &mut self,
        cfg: &AutoTurnCfg,
        walls: &[Wall],
        head: Vec2,
        head_yaw: f32,
        twist: f32,
        dt: f32,
    ) -> f32 {
        if walls.len() != self.armed_off.len() {
            // New bounds: count every wall as already triggered, so
            // starting outside (or on) the play area doesn't spin you.
            self.armed_off = vec![true; walls.len()];
            self.remaining = 0.0;
        }
        if !cfg.enabled {
            self.remaining = 0.0;
            return 0.0;
        }
        let n = walls.len();
        for i in 0..n {
            let d = walls[i].distance(head);
            if d > cfg.distance + cfg.rearm {
                self.armed_off[i] = false;
            }
            if d > cfg.distance || self.armed_off[i] {
                continue;
            }
            self.armed_off[i] = true;
            if let Some(a) = self.turn_for(cfg, walls, i, head, head_yaw, twist) {
                match cfg.style {
                    TurnStyle::Snap => return wrap(a),
                    TurnStyle::Smooth => self.remaining += a,
                }
            }
        }
        if self.remaining == 0.0 {
            return 0.0;
        }
        let step = (cfg.speed_dps.to_radians() * dt.max(0.0)).min(self.remaining.abs());
        let s = step.copysign(self.remaining);
        self.remaining -= s;
        if self.remaining.abs() < 1e-4 {
            self.remaining = 0.0;
        }
        s
    }

    /// The turn that leaves the user heading along wall `i`.
    fn turn_for(
        &self,
        cfg: &AutoTurnCfg,
        walls: &[Wall],
        i: usize,
        head: Vec2,
        head_yaw: f32,
        twist: f32,
    ) -> Option<f32> {
        let w = walls[i];
        let to_wall = w.nearest(head) - head;
        if to_wall.length() < 1e-4 {
            return None;
        }
        let facing = wrap(heading(to_wall) - head_yaw);
        if facing.abs() >= FRAC_PI_2 {
            // Backing into it: nothing to redirect.
            return None;
        }
        // The two ways along the wall, as turns from the current heading.
        let along = [w.heading(), w.heading() + PI].map(|t| wrap(t - head_yaw));
        let n = walls.len();
        let neighbours = [(i + n - 1) % n, (i + 1) % n];
        // In a corner: head away from the other wall that's close too.
        let corner = neighbours
            .iter()
            .filter(|&&j| j != i)
            .map(|&j| walls[j])
            .find(|nw| nw.distance(head) <= cfg.distance + cfg.rearm);
        if let Some(nw) = corner {
            let away = head - nw.nearest(head);
            along.into_iter().max_by(|a, b| {
                let da = direction(head_yaw + a).dot(away);
                let db = direction(head_yaw + b).dot(away);
                da.total_cmp(&db)
            })
        } else if facing.abs() <= cfg.untangle_deg.to_radians()
            && twist.abs() > cfg.untangle_turns * TAU
        {
            // Turn against the twist.
            along.into_iter().find(|a| a.signum() != twist.signum())
        } else {
            along.into_iter().min_by(|a, b| a.abs().total_cmp(&b.abs()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 3 × 3 m room centred on the origin, walls in order around it.
    fn room() -> Vec<Wall> {
        let c = [
            Vec2::new(-1.5, -1.5),
            Vec2::new(1.5, -1.5),
            Vec2::new(1.5, 1.5),
            Vec2::new(-1.5, 1.5),
        ];
        (0..4)
            .map(|i| Wall {
                a: c[i],
                b: c[(i + 1) % 4],
            })
            .collect()
    }

    fn cfg(style: TurnStyle) -> AutoTurnCfg {
        AutoTurnCfg {
            enabled: true,
            style,
            ..Default::default()
        }
    }

    fn approach(t: &mut AutoTurn, c: &AutoTurnCfg, head: Vec2, yaw: f32, twist: f32) -> f32 {
        // Arm from the middle of the room first.
        t.update(c, &room(), Vec2::ZERO, yaw, twist, 0.0);
        t.update(c, &room(), head, yaw, twist, 1.0)
    }

    #[test]
    fn walls_come_from_the_bottom_corners() {
        let q = [[
            [0.0, 0.0, 0.0],
            [0.0, 2.4, 0.0],
            [2.0, 2.4, 0.0],
            [2.0, 0.0, 0.0],
        ]];
        let w = walls_from_quads(&q);
        assert_eq!(w.len(), 1);
        assert!((w[0].a - w[0].b).length() > 1.9);
        assert!((w[0].distance(Vec2::new(1.0, 0.5)) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn the_twist_carries_over_to_the_next_session() {
        let mut t = Twist::default();
        t.update(Some(0.0));
        for i in 1..=30 {
            t.update(Some(wrap(i as f32 * 0.5)));
        }
        let text = t.to_text();
        let mut next = Twist::default();
        assert!(next.resume(&text));
        assert!((next.turns() - t.turns()).abs() < 1e-4, "{} vs {}", next.turns(), t.turns());
        // A fresh heading: the first one adds nothing, later turns add on.
        next.update(Some(2.0));
        next.update(Some(2.5));
        assert!((next.total - (t.total + 0.5)).abs() < 1e-4);
    }

    #[test]
    fn a_damaged_twist_file_starts_from_zero() {
        for bad in ["", "abc", "NaN", "inf", "1e9"] {
            let mut t = Twist::default();
            assert!(!t.resume(bad), "{bad:?}");
            assert_eq!(t.total, 0.0);
        }
    }

    #[test]
    fn twist_unwraps_across_the_seam() {
        let mut t = Twist::default();
        for k in 0..=40 {
            t.update(Some(wrap(k as f32 * 0.2)));
        }
        assert!((t.total - 8.0).abs() < 1e-4, "{}", t.total);
        // Turning 1 rad while tracking is lost still counts.
        let last = wrap(8.0);
        t.update(None);
        t.update(Some(wrap(last + 1.0)));
        assert!((t.total - 9.0).abs() < 1e-4, "{}", t.total);
        // A recenter turns the room frame, not the user.
        t.frame_turned(0.7);
        t.update(Some(wrap(last + 1.0 - 0.7)));
        assert!((t.total - 9.0).abs() < 1e-4, "{}", t.total);
    }

    #[test]
    fn walking_straight_at_a_wall_turns_ninety_degrees() {
        let mut t = AutoTurn::default();
        // Facing -Z (yaw 0) at the -Z wall, 0.3 m away.
        let a = approach(
            &mut t,
            &cfg(TurnStyle::Snap),
            Vec2::new(0.2, -1.2),
            0.0,
            0.0,
        );
        assert!((a.abs() - FRAC_PI_2).abs() < 1e-4, "{a}");
    }

    #[test]
    fn slanted_approach_takes_the_shorter_way() {
        let mut t = AutoTurn::default();
        // Heading 30° left of the wall's normal: parallel is 60° further left.
        let a = approach(
            &mut t,
            &cfg(TurnStyle::Snap),
            Vec2::new(0.0, -1.2),
            30f32.to_radians(),
            0.0,
        );
        assert!((a - 60f32.to_radians()).abs() < 1e-4, "{}", a.to_degrees());
    }

    #[test]
    fn a_wall_behind_you_is_ignored() {
        let mut t = AutoTurn::default();
        let a = approach(&mut t, &cfg(TurnStyle::Snap), Vec2::new(0.0, -1.2), PI, 0.0);
        assert_eq!(a, 0.0);
    }

    #[test]
    fn it_fires_once_until_you_back_off() {
        let c = cfg(TurnStyle::Snap);
        let mut t = AutoTurn::default();
        assert!(approach(&mut t, &c, Vec2::new(0.0, -1.2), 0.0, 0.0) != 0.0);
        assert_eq!(
            t.update(&c, &room(), Vec2::new(0.0, -1.15), 0.0, 0.0, 0.1),
            0.0
        );
        // 0.5 m: inside the re-arm margin, still quiet.
        assert_eq!(
            t.update(&c, &room(), Vec2::new(0.0, -1.0), 0.0, 0.0, 0.1),
            0.0
        );
        t.update(&c, &room(), Vec2::new(0.0, -0.8), 0.0, 0.0, 0.1);
        assert!(t.update(&c, &room(), Vec2::new(0.0, -1.2), 0.0, 0.0, 0.1) != 0.0);
    }

    #[test]
    fn a_twisted_cable_decides_the_direction() {
        let mut c = cfg(TurnStyle::Snap);
        c.untangle_turns = 1.0;
        let mut left = AutoTurn::default();
        // Twisted 2 turns left: the turn goes right (negative).
        assert!(approach(&mut left, &c, Vec2::new(0.0, -1.2), 0.05, 2.0 * TAU) < 0.0);
        let mut right = AutoTurn::default();
        assert!(approach(&mut right, &c, Vec2::new(0.0, -1.2), -0.05, -2.0 * TAU) > 0.0);
    }

    #[test]
    fn in_a_corner_it_turns_away_from_the_other_wall() {
        let c = cfg(TurnStyle::Snap);
        let mut t = AutoTurn::default();
        // Near the -Z wall, close to the +X corner, facing straight at -Z.
        let a = approach(&mut t, &c, Vec2::new(1.2, -1.2), 0.0, 0.0);
        // Turning left (+) heads toward -X, away from the +X wall.
        assert!(a > 0.0, "{}", a.to_degrees());
        let after = direction(a);
        assert!(after.x < -0.9, "{after}");
    }

    #[test]
    fn smooth_turns_spread_over_frames() {
        let c = cfg(TurnStyle::Smooth);
        let mut t = AutoTurn::default();
        t.update(&c, &room(), Vec2::ZERO, 0.0, 0.0, 0.0);
        let mut total = t.update(&c, &room(), Vec2::new(0.2, -1.2), 0.0, 0.0, 0.05);
        let first = total;
        for _ in 0..40 {
            total += t.update(&c, &room(), Vec2::new(0.2, -1.2), 0.0, 0.0, 0.05);
        }
        assert!((first.abs() - 450f32.to_radians() * 0.05).abs() < 1e-4);
        assert!(
            (total.abs() - FRAC_PI_2).abs() < 1e-3,
            "{}",
            total.to_degrees()
        );
    }

    #[test]
    fn disabled_does_nothing() {
        let mut t = AutoTurn::default();
        let c = AutoTurnCfg::default();
        assert_eq!(approach(&mut t, &c, Vec2::new(0.0, -1.2), 0.0, 0.0), 0.0);
    }
}
