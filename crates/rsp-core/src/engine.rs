//! The playspace engine: one [`Engine::tick`] per SteamVR frame turns
//! controller input into an [`Offset`] and hands it to SteamVR.
//!
//! How the offset reaches SteamVR:
//! - It only ever goes into the chaperone *working copy*, shown with the
//!   working-set preview. Nothing is committed while you move, so if the
//!   app dies, the room setup is untouched; on start and exit the working
//!   copy is reverted.
//! - A zero offset hides the preview, so SteamVR owns the origin again.
//! - Only Fix floor commits (it's a correction to the room setup).
//!
//! Hand motion is read in *raw* tracking space, which the offset doesn't
//! move, so applying an offset can't feed back into the next frame.
//!
//! SteamVR is behind [`Runtime`], so the rules are tested against a fake.

use crate::autoturn::{walls_from_quads, AutoTurn, Twist, Wall};
use crate::fling::{Coast, Trail};
use crate::pause::Correction;
use crate::settings::{OnRecenter, Pivot, Room, Settings};
use crate::space::{self, valid_zero_pose, wrap, yaw_of, Grab, GrabAxes, Offset};
use glam::{Affine3A, Vec2, Vec3};

/// The chaperone calls the engine needs.
pub trait Runtime {
    /// Working zero poses (standing, seated): standing/seated → raw.
    fn working_zero(&self) -> (Option<Affine3A>, Option<Affine3A>);
    /// The live seated zero pose (seated → raw), read without touching
    /// the working copy (previews don't show in it). A recenter moves it.
    fn live_seated(&self) -> Option<Affine3A>;
    fn set_working_zero(&self, standing: &Affine3A, seated: &Affine3A);
    fn show_preview(&self, on: bool);
    /// Working copy back to live.
    fn revert(&self);
    fn commit_live(&self) -> bool;
    /// Live collision bounds: each quad's 4 corners, standing space.
    fn live_bounds(&self) -> Vec<[[f32; 3]; 4]>;
    fn force_bounds(&self, on: bool);
    /// Working-copy collision bounds (quads, standing space).
    fn working_bounds(&self) -> Vec<[[f32; 3]; 4]>;
    fn set_working_bounds(&self, quads: &[[[f32; 3]; 4]]);
    /// Working play area width × depth.
    fn working_play_area(&self) -> Option<(f32, f32)>;
    fn set_working_play_area(&self, x: f32, z: f32);
}

/// Fastest grab speed (× hand movement) the settings can ask for.
pub const MAX_GRAB_SPEED: f32 = 20.0;

/// Height of the custom play area's wall quads.
const CUSTOM_WALL_M: f32 = 2.4;
/// How often the custom area is checked for being reverted by someone else.
const CUSTOM_CHECK_S: f64 = 1.5;

/// Four wall quads around a `w` × `d` rectangle centred on the standing
/// origin (the play area centre).
fn custom_walls(w: f32, d: f32) -> Vec<[[f32; 3]; 4]> {
    let (hx, hz) = (w / 2.0, d / 2.0);
    let wall = |a: [f32; 2], b: [f32; 2]| {
        [
            [a[0], 0.0, a[1]],
            [b[0], 0.0, b[1]],
            [b[0], CUSTOM_WALL_M, b[1]],
            [a[0], CUSTOM_WALL_M, a[1]],
        ]
    };
    vec![
        wall([-hx, -hz], [hx, -hz]),
        wall([hx, -hz], [hx, hz]),
        wall([hx, hz], [-hx, hz]),
        wall([-hx, hz], [-hx, -hz]),
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub fn index(self) -> usize {
        self as usize
    }
    pub const BOTH: [Side; 2] = [Side::Left, Side::Right];
}

/// Controller families with known shapes (for Fix floor).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pad {
    /// HTC Vive wand.
    Wand,
    /// Valve Index.
    Knuckles,
    #[default]
    Other,
}

impl Pad {
    /// From `Prop_ControllerType_String`.
    pub fn from_type(t: &str) -> Pad {
        match t {
            "vive_controller" => Pad::Wand,
            "knuckles" => Pad::Knuckles,
            _ => Pad::Other,
        }
    }

    /// How high the tracking origin sits above the floor with the
    /// controller lying on it, face up or face down. Measured values.
    fn rest_height(self, face_up: bool) -> f32 {
        match (self, face_up) {
            (Pad::Wand, true) => 0.062,
            (Pad::Wand, false) => 0.006,
            (Pad::Knuckles, true) => 0.0285,
            (Pad::Knuckles, false) => 0.031,
            (Pad::Other, _) => 0.0,
        }
    }
}

/// One frame of input.
#[derive(Clone, Debug, Default)]
pub struct Frame {
    /// Seconds, monotonic.
    pub now: f64,
    /// Raw-space poses; `None` = not tracking right now.
    pub hmd: Option<Affine3A>,
    pub hands: [Option<Affine3A>; 2],
    pub pads: [Pad; 2],
    /// Grab button held, per hand.
    pub grab: [bool; 2],
    /// Snap turn presses: -1 right, +1 left.
    pub snap: i32,
    /// Smooth turn: -1..1 (positive = left).
    pub smooth: f32,
    pub reset_pressed: bool,
    pub autoturn_toggle: bool,
    pub height_toggle: bool,
    /// Lying down on / off.
    pub lie_toggle: bool,
    /// Move up (+) or down (-): -1..1.
    pub lift: f32,
    /// SteamVR events since the last frame.
    pub zero_pose_reset: bool,
    /// The headset was in Steam Link's fallback universe when the zero pose
    /// reset arrived ([`STEAM_LINK_FALLBACK_UNIVERSE`]).
    pub fallback_universe: bool,
    pub room_setup_started: bool,
    pub room_setup_committed: bool,
    /// This headset is streaming a PC's SteamVR (Steam Link on a Steam
    /// Frame). The headset's own SteamVR keeps running underneath, and
    /// with it this copy of RSPlayspace.
    pub streaming: bool,
    pub dashboard_open: bool,
    /// The headset recenters by itself (Steam Frame and friends).
    pub self_recentering: bool,
    /// No cable to twist (Steam Frame, streamed headsets): no untwisting.
    pub wireless: bool,
}

/// The universe a Steam Frame streamed through Steam Link reports while it
/// has no persistent room map (seen in SteamVR's logs; not documented by
/// Valve). Zero pose resets in it aren't user recenters.
pub const STEAM_LINK_FALLBACK_UNIVERSE: u64 = 424242;

/// What the UI shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// Room setup read; the playspace can move.
    pub ready: bool,
    /// SteamVR room setup is running; everything is paused.
    pub room_setup: bool,
    /// Streaming from a PC; everything is paused (the PC's RSPlayspace
    /// is in charge).
    pub streaming: bool,
    pub grabbing: Option<Side>,
    /// Still moving after a fling, or falling.
    pub coasting: bool,
    /// Physical turns since start (cable twist).
    pub turns: f32,
    /// Last thing worth telling the user.
    pub note: String,
    /// Boundary warning on: the nearest wall from your head or hands,
    /// metres, in 5 cm steps (`None`: not tracked or no walls).
    pub wall_distance: Option<f32>,
    /// The room setup has walls (boundary warning on).
    pub walls_found: bool,
    /// Buzz now (boundary warning): left, right.
    pub buzz: [bool; 2],
}

#[derive(Clone, Copy, Debug)]
struct Base {
    standing: Affine3A,
    seated: Affine3A,
}

#[derive(Clone, Debug)]
struct FloorFix {
    samples: u32,
    side: Side,
    y: f32,
    roll_sin: f32,
    roll_cos: f32,
}

const FLOOR_SAMPLES: u32 = 25;
/// Still this long after a move: save it into SteamVR's room setup.
/// The SteamVR dashboard places itself (and aims the laser) from the
/// saved room setup, not the preview, so with a move only previewed it
/// opened in the wrong place and couldn't be clicked (tester, Steam
/// Frame).
const SETTLE_S: f64 = 0.3;
/// How long a previewed offset still counts as ours when it turns up in
/// SteamVR's room setup.
const PREVIEW_MEMORY_S: f64 = 10.0;
/// How many rooms we rested on ([`Engine::known_rooms`]) to remember.
const KNOWN_ROOMS: usize = 64;
/// A frame where the hand "moved" further than this is a tracking glitch.
const GLITCH_M: f32 = 100.0;
/// A head leaning less than this isn't lying down: nothing to tilt.
const LYING_MIN_DEG: f32 = 10.0;
pub const NOTE_NOT_LYING: &str = "Lie down first, then tilt the world to your head";

/// Is `live` the room we previewed as `ours`? SteamVR keeps only a
/// position and a yaw, so a tilted preview it copied comes back level.
fn same_room(live: &Affine3A, ours: &Affine3A) -> bool {
    let tilted = ours.matrix3.y_axis.y < 0.9999;
    live.abs_diff_eq(*ours, 1e-3)
        || (tilted && live.translation.abs_diff_eq(ours.translation, 1e-3))
}

pub struct Engine {
    pub offset: Offset,
    /// How far the height toggle lifted you (`None` = off).
    raised: Option<f32>,
    /// The offset's height from before lying down (while tilted).
    level_y: f32,
    /// The head's last raw pose.
    head: Option<Affine3A>,
    base: Option<Base>,
    /// What the preview shows (`None` = preview hidden: SteamVR shows
    /// its saved room setup).
    applied: Option<Offset>,
    /// The offset saved into SteamVR's room setup (`None` = the room
    /// setup is the base, untouched).
    committed: Option<Offset>,
    /// When the offset last changed.
    moved_at: f64,
    /// SteamVR put its room setup straight back after a save (the Steam
    /// Frame owns its room): preview only from then on.
    save_refused: bool,
    /// Offsets previewed in the last [`PREVIEW_MEMORY_S`] (time, offset):
    /// the Frame sometimes copies an older preview into its room setup.
    previewed: std::collections::VecDeque<(f64, Offset)>,
    /// Every room setup this session that was ours for a while, as
    /// absolute standing zero poses: the bases we read and the previews
    /// that stayed up at least [`SETTLE_S`]. The Frame also brings back
    /// much older ones (the offset restored at start, 80 s and a drag
    /// later): taking that for a recenter moved the base by metres and
    /// the dashboard opened out of reach (tester). Absolute, so they
    /// still match after the base changes.
    known_rooms: Vec<Affine3A>,
    /// The live seated zero pose at the last check: unchanged means a
    /// zero-pose event wasn't a recenter, no revert needed to find out.
    live_seen: Option<Affine3A>,
    /// When `applied` last changed.
    applied_at: f64,
    /// The dashboard was open last tick (for the log).
    dash_was_open: bool,
    /// The offset is withheld right now (preview only, dashboard open):
    /// overlays of other apps need [`Engine::pause_correction`].
    withheld: bool,
    grab: Option<(Side, Affine3A)>,
    /// The grab's last steps, for a fling.
    trail: Trail,
    /// Moving on after letting go (fling, spin, gravity).
    coast: Coast,
    was_held: [bool; 2],
    walls: Vec<Wall>,
    pub twist: Twist,
    autoturn: AutoTurn,
    resync_at: Option<f64>,
    room_setup: bool,
    streaming: bool,
    floor: Option<FloorFix>,
    bounds_forced: bool,
    warning: crate::warning::Warning,
    /// The custom play area we want in the working copy (preview-only
    /// headsets with the option on), and what is in there now.
    custom_want: Option<(f32, f32)>,
    custom_put: Option<(f32, f32)>,
    custom_checked: f64,
    last_now: Option<f64>,
    pub status: Status,
}

impl Engine {
    /// Start from a clean working copy: whatever a crashed run left in
    /// the preview is thrown away first, and `left_over` (the room setup
    /// a crashed run had moved, [`Engine::room`]) is put back.
    pub fn new(rt: &dyn Runtime, offset: Offset, left_over: Option<Room>) -> Engine {
        rt.show_preview(false);
        rt.revert();
        if let Some(r) = left_over {
            let (st, se) = (space::from_m34(&r.standing), space::from_m34(&r.seated));
            if valid_zero_pose(&st) && valid_zero_pose(&se) {
                rt.set_working_zero(&st, &se);
                if rt.commit_live() {
                    tracing::info!("put back the room setup a crashed run had moved");
                }
                rt.revert();
            }
        }
        let mut e = Engine {
            offset,
            raised: None,
            level_y: 0.0,
            head: None,
            base: None,
            applied: None,
            committed: None,
            moved_at: 0.0,
            save_refused: false,
            previewed: Default::default(),
            known_rooms: Vec::new(),
            live_seen: None,
            applied_at: 0.0,
            dash_was_open: false,
            withheld: false,
            grab: None,
            trail: Trail::default(),
            coast: Coast::default(),
            was_held: [false; 2],
            walls: Vec::new(),
            twist: Twist::default(),
            autoturn: AutoTurn::default(),
            resync_at: None,
            room_setup: false,
            streaming: false,
            floor: None,
            bounds_forced: false,
            warning: Default::default(),
            custom_want: None,
            custom_put: None,
            custom_checked: 0.0,
            last_now: None,
            status: Status::default(),
        };
        e.read_base(rt);
        e
    }

    /// Re-read the room setup (live config) as the base.
    fn read_base(&mut self, rt: &dyn Runtime) -> bool {
        let (st, se) = rt.working_zero();
        match st.filter(valid_zero_pose) {
            Some(standing) => {
                let seated = se.filter(valid_zero_pose).unwrap_or(standing);
                if let Some(old) = self.base {
                    self.twist
                        .frame_turned(space::wrap(yaw_of(&standing) - yaw_of(&old.standing)));
                }
                self.preview_gone(); // against the old base
                self.base = Some(Base { standing, seated });
                self.live_seen = rt.live_seated();
                self.remember_room(standing);
                self.walls = walls_from_quads(&rt.live_bounds());
                self.committed = None;
                self.status.ready = true;
                true
            }
            None => {
                if st.is_some() {
                    tracing::warn!("ignoring an invalid zero pose from SteamVR: {st:?}");
                }
                false
            }
        }
    }

    /// The (base) room frame → standing frame with the current offset.
    fn standing_from_raw(&self, raw: &Affine3A) -> Option<Affine3A> {
        let b = self.base?;
        Some((b.standing * self.offset.affine()).inverse() * *raw)
    }

    /// Raw → room frame (room setup, no offset).
    fn room_from_raw(&self, raw: &Affine3A) -> Option<Affine3A> {
        Some(self.base?.standing.inverse() * *raw)
    }

    fn pivot(&self, s: &Settings, f: &Frame) -> Vec3 {
        match s.turn.pivot {
            Pivot::Center => Vec3::ZERO,
            Pivot::Head => f
                .hmd
                .and_then(|h| self.standing_from_raw(&h))
                .map(|p| Vec3::from(p.translation))
                .unwrap_or(Vec3::ZERO),
        }
    }

    pub fn reset_offset(&mut self) {
        if !self.offset.is_zero() {
            tracing::info!("offset reset (was {:?})", self.offset);
        }
        self.offset = Offset::ZERO;
        self.raised = None;
        self.grab = None;
        self.coast = Coast::default();
    }

    /// Go to a saved offset.
    pub fn load_offset(&mut self, o: Offset) {
        self.offset = o;
        self.coast = Coast::default();
        self.raised = None;
    }

    /// Height toggle: up by `m`, and back down by the same amount even if
    /// the setting changed meanwhile.
    fn toggle_height(&mut self, m: f32) {
        // Moving the world down lifts you.
        match self.raised.take() {
            Some(was) => {
                self.lift(-was);
                self.level_y += was;
            }
            None => {
                self.lift(m);
                self.level_y -= m;
                self.raised = Some(m);
            }
        }
    }

    /// Move you up in the world. (Lying down: until you're level again.)
    fn lift(&mut self, m: f32) {
        if self.offset.is_tilted() {
            self.offset = self.offset.translated(Vec3::new(0.0, -m, 0.0));
        } else {
            self.offset.pos[1] -= m;
        }
    }

    /// Lying down: tilt the world until your head is upright, eyes at
    /// `eye_m`. Again while tilted: to how your head is now.
    pub fn lie_down(&mut self, eye_m: f32) {
        let Some(head) = self.head.and_then(|h| self.standing_from_raw(&h)) else {
            return;
        };
        let lean = self.head.and_then(|h| self.room_from_raw(&h));
        let lean = lean.map_or(0.0, |h| h.matrix3.y_axis.y.clamp(-1.0, 1.0).acos());
        if lean.to_degrees() < LYING_MIN_DEG {
            self.status.note = NOTE_NOT_LYING.into();
            return;
        }
        if self.raised.is_some() {
            self.toggle_height(0.0);
        }
        if !self.offset.is_tilted() {
            self.level_y = self.offset.pos[1];
        }
        let head = self
            .head
            .and_then(|h| self.standing_from_raw(&h))
            .unwrap_or(head);
        self.offset = self.offset.tilted_to(&head, eye_m);
        self.grab = None;
        self.coast = Coast::default();
        self.status.note = "The world is tilted to your head".into();
        tracing::info!("lying down: {:?}", self.offset);
    }

    /// The offset without the lying-down tilt.
    pub fn level_offset(&self) -> Offset {
        if !self.offset.is_tilted() {
            return self.offset;
        }
        let head = self.head.and_then(|h| self.standing_from_raw(&h));
        self.offset
            .levelled(&head.unwrap_or(Affine3A::IDENTITY), self.level_y)
    }

    /// Up again: the floor level and back at its height.
    pub fn sit_up(&mut self) {
        if self.offset.is_tilted() {
            self.offset = self.level_offset();
            self.grab = None;
            self.coast = Coast::default();
            self.status.note = "The world is level again".into();
            tracing::info!("level again: {:?}", self.offset);
        }
    }

    /// Start measuring the floor (both controllers, the lower one lying
    /// on the floor).
    pub fn fix_floor(&mut self) {
        if self.offset.is_tilted() {
            self.status.note = "Level the world first (Move › Lying down)".into();
            return;
        }
        self.floor = Some(FloorFix {
            samples: 0,
            side: Side::Left,
            y: 0.0,
            roll_sin: 0.0,
            roll_cos: 0.0,
        });
        self.status.note = "Measuring the floor: keep the controller still".into();
    }

    pub fn measuring_floor(&self) -> bool {
        self.floor.is_some()
    }

    /// Save `standing` as the room setup's zero pose in SteamVR.
    fn commit_base(&mut self, rt: &dyn Runtime, standing: Affine3A) -> bool {
        let Some(b) = self.base else { return false };
        rt.show_preview(false);
        rt.set_working_zero(&standing, &b.seated);
        let ok = rt.commit_live();
        rt.revert();
        self.read_base(rt);
        ok
    }

    /// Put the room setup back to how it was before the first floor fix.
    pub fn undo_floor(&mut self, rt: &dyn Runtime, s: &mut Settings) {
        self.sit_up();
        // A fix made in the offset (preview-only headsets): take it out.
        if s.floor.original.is_none() {
            if let Some(dy) = s.floor.last_fix.take() {
                self.offset.pos[1] -= dy;
                self.status.note = "Floor fix undone".into();
            }
            return;
        }
        let Some(orig) = s
            .floor
            .original
            .map(|m| space::from_m34(&m))
            .filter(valid_zero_pose)
        else {
            return;
        };
        if self.commit_base(rt, orig) {
            s.floor.original = None;
            s.floor.last_fix = None;
            self.status.note = "Floor fix undone".into();
        }
    }

    pub fn tick(&mut self, rt: &dyn Runtime, s: &mut Settings, f: &Frame) {
        let dt = self
            .last_now
            .map(|t| (f.now - t).clamp(0.0, 0.1) as f32)
            .unwrap_or(0.0);
        self.last_now = Some(f.now);
        self.withheld = false;
        self.status.buzz = [false; 2];
        if f.hmd.is_some() {
            self.head = f.hmd;
        }

        // ── Room setup: hands off until it's done.
        if f.room_setup_started && !self.room_setup {
            tracing::info!("room setup started: pausing");
            self.room_setup = true;
            self.save(rt, None);
            rt.show_preview(false);
            rt.revert();
            self.preview_gone();
            self.custom_put = None;
            self.grab = None;
            self.coast = Coast::default();
        }
        if f.room_setup_committed && self.room_setup {
            tracing::info!("room setup done: new room, offset cleared");
            self.room_setup = false;
            self.offset = Offset::ZERO;
            self.raised = None;
            self.read_base(rt);
        }
        self.status.room_setup = self.room_setup;
        if self.room_setup {
            return;
        }

        // ── Streaming from a PC: the PC's SteamVR, and the RSPlayspace
        // there, drive the room. Acting here as well moved the player
        // twice (clipping, jumpy drags) and shifted the PC's overlays
        // (tester, Steam Frame + Steam Link). Hands off until it ends;
        // the offset is kept and comes back afterwards.
        if f.streaming != self.streaming {
            self.streaming = f.streaming;
            if f.streaming {
                tracing::info!("streaming from a PC: pausing");
                self.sit_up();
                self.save(rt, None);
                rt.show_preview(false);
                rt.revert();
                self.preview_gone();
                self.custom_put = None;
                self.grab = None;
                self.coast = Coast::default();
                self.resync_at = None;
                if self.bounds_forced {
                    rt.force_bounds(false);
                    self.bounds_forced = false;
                }
            } else {
                tracing::info!("streaming ended: picking up again");
                self.base = None;
            }
        }
        self.status.streaming = self.streaming;
        if self.streaming {
            self.stream_custom_area(rt, s, f);
            return;
        }
        if self.base.is_none() && !self.read_base(rt) {
            return;
        }

        // ── Recenter.
        if f.zero_pose_reset && f.fallback_universe {
            // A Steam Frame streamed through Steam Link that has lost its
            // room map reports a fallback universe and resets the zero pose
            // there: not a recenter by the user. Keep the offset as it is.
            tracing::info!(
                "zero-pose reset in Steam Link's fallback universe (no room map): ignored"
            );
        } else if f.zero_pose_reset {
            tracing::debug!("zero-pose reset event (offset {:?})", self.offset);
            let keep = match s.recenter.offsets {
                OnRecenter::Keep => true,
                OnRecenter::Reset => false,
                OnRecenter::Auto => f.self_recentering,
            };
            if keep {
                // Bursts while a headset relocalises: wait for quiet.
                self.resync_at = Some(f.now);
            } else if self.live_moved(rt) {
                rt.show_preview(false);
                self.read_base(rt);
                self.reset_offset();
                self.status.note = "Recentred: offset cleared".into();
            }
        }

        if f.reset_pressed {
            self.reset_offset();
        }

        // ── Twist (physical turns), from the head in the room frame.
        let head_room = f.hmd.and_then(|h| self.room_from_raw(&h));
        self.twist.update(head_room.map(|h| yaw_of(&h)));
        self.status.turns = self.twist.turns();

        if f.autoturn_toggle {
            s.autoturn.enabled = !s.autoturn.enabled;
        }

        if f.dashboard_open != self.dash_was_open {
            self.dash_was_open = f.dashboard_open;
            tracing::debug!(
                "dashboard {}: offset {:?}, preview only {}",
                if f.dashboard_open { "opened" } else { "closed" },
                self.offset,
                self.save_refused
            );
        }
        let before = self.offset;
        if !f.dashboard_open {
            self.drag(s, f, dt);
            let pivot = self.pivot(s, f);
            if self.grab.is_none() {
                self.coast_on(s, f, dt, pivot);
            }
            if f.snap != 0 {
                self.offset = self
                    .offset
                    .turned(f.snap.signum() as f32 * s.turn.snap_deg.to_radians(), pivot);
            }
            if f.smooth != 0.0 {
                self.offset = self.offset.turned(
                    f.smooth.clamp(-1.0, 1.0) * s.turn.smooth_dps.to_radians() * dt,
                    pivot,
                );
            }
            if f.height_toggle {
                self.toggle_height(s.height.toggle_m);
            }
            if f.lift != 0.0 {
                self.lift(f.lift.clamp(-1.0, 1.0) * s.height.speed * dt);
            }
            if f.lie_toggle {
                if self.offset.is_tilted() {
                    self.sit_up();
                } else {
                    self.lie_down(s.lying.eye_m);
                }
            }
            // No walking into walls lying down.
            if let Some(h) = head_room.filter(|_| !self.offset.is_tilted()) {
                let p = Vec2::new(h.translation.x, h.translation.z);
                let mut cfg = s.autoturn.clone();
                if f.wireless {
                    cfg.untangle_turns = f32::INFINITY;
                }
                let a =
                    self.autoturn
                        .update(&cfg, &self.walls, p, yaw_of(&h), self.twist.total, dt);
                if a != 0.0 {
                    self.offset = self.offset.turned(a, pivot);
                }
            }
        }

        self.measure_floor(rt, s, f);

        // Keep mode: once the recenters have stopped (and you've let go),
        // re-read the new centre; `apply` puts the offset back on it.
        if let Some(t) = self.resync_at {
            if self.grab.is_none()
                && self.coast.is_still()
                && f.now - t >= s.recenter.quiet_ms as f64 / 1000.0
            {
                self.resync_at = None;
                if self.live_moved(rt) {
                    rt.show_preview(false);
                    if self.committed.is_some() {
                        // The headset nudged the whole room (our saved
                        // offset included): the base moved with it.
                        tracing::debug!("relocalised: room corrected, offset kept");
                        self.rebase_saved(rt);
                    } else {
                        tracing::info!("recentred: offset kept, re-applied on the new centre");
                        // The tilt was against the old room.
                        self.sit_up();
                        self.read_base(rt);
                    }
                } else {
                    tracing::debug!("zero-pose event, but the room setup is ours: ignored");
                }
            }
        }

        // ── Boundary warning, measured in the real room (no offset).
        let w = &s.warning;
        let step = if w.enabled {
            let d = |p: Option<Affine3A>| {
                let m = self.room_from_raw(&p?)?;
                crate::warning::wall_distance(&self.walls, Vec2::new(m.translation.x, m.translation.z))
            };
            let (head, hands) = (d(f.hmd), [d(f.hands[0]), d(f.hands[1])]);
            self.status.wall_distance = [head, hands[0], hands[1]]
                .into_iter()
                .flatten()
                .reduce(f32::min)
                .map(|m| (m * 20.0).round() / 20.0);
            self.warning.update(f.now, w.distance(), head, hands)
        } else {
            self.warning.reset();
            self.status.wall_distance = None;
            crate::warning::Step::default()
        };
        self.status.walls_found = w.enabled && !self.walls.is_empty();
        self.status.buzz = if w.buzz { step.buzz } else { [false; 2] };

        // ── Bounds while moving, near a wall, or always.
        let moving = self.grab.is_some() || !self.coast.is_still();
        self.status.coasting = !self.coast.is_still();
        let want = (s.grab.show_bounds && moving) || w.always_show || (step.near && w.show);
        if want != self.bounds_forced {
            rt.force_bounds(want);
            self.bounds_forced = want;
        }

        if self.offset != before || self.grab.is_some() {
            self.moved_at = f.now;
        }
        // Preview only (the Steam Frame): SteamVR places its dashboard,
        // and aims the laser at it, from the real room setup, not our
        // preview. With the offset showing, the dashboard opened out of
        // reach (tester). So while it's open, the offset is paused; it
        // comes back when the dashboard closes.
        // The custom play area (Steam Frame only: elsewhere a commit would
        // save it) stays up while the dashboard is open, or the boundary
        // lines and cameras would come back each time. The preview then
        // carries SteamVR's own zero pose, so the dashboard is in reach.
        if f.self_recentering && !s.debug.try_saves {
            self.save_refused = true;
        }
        self.custom_want = s.boundary.custom_size().filter(|_| self.save_refused);
        if let Some(put) = self.custom_put {
            if f.now - self.custom_checked >= CUSTOM_CHECK_S {
                self.custom_checked = f.now;
                if !self.custom_intact(rt, put) {
                    tracing::info!("custom play area was reverted by someone else: re-applying");
                    self.applied = None;
                    self.custom_put = None;
                }
            }
        }
        // A tilt is never saved, so the same goes for it everywhere.
        let tilted = self.offset.is_tilted();
        let hide = (self.save_refused || tilted) && f.dashboard_open;
        self.apply(rt, hide);
        self.withheld = hide && self.base.is_some() && !self.offset.is_zero();
        let target = (!self.offset.is_zero()).then_some(self.offset);
        // Not while a recenter is pending: SteamVR just wrote its new
        // centre, and saving now would overwrite it.
        // Headsets that manage their own room (the Steam Frame) undo a
        // save within milliseconds (seen in the log): don't even try
        // (`save_refused`, set above).
        let settled =
            !self.save_refused && self.resync_at.is_none() && f.now - self.moved_at >= SETTLE_S;
        if !tilted && target != self.committed && settled && !self.save(rt, target) {
            self.moved_at = f.now; // try again in a moment
        }
        // The height toggle and lying down aren't carried into the next
        // start, only your offset (from before lying down).
        if !tilted {
            s.offsets.last = self.offset;
            s.offsets.last.pos[1] += self.raised.unwrap_or(0.0);
        }
        s.offsets.room = self.room();
    }

    /// Save `target` into SteamVR's room setup (`None` = the plain base)
    /// and hide the preview: from then on SteamVR, the dashboard
    /// included, sees the moved room.
    fn save(&mut self, rt: &dyn Runtime, target: Option<Offset>) -> bool {
        let Some(b) = self.base else { return false };
        if target == self.committed {
            return true;
        }
        let (st, se) = match target {
            Some(o) => space::zero_poses(&b.standing, &b.seated, &o),
            None => (b.standing, b.seated),
        };
        rt.set_working_zero(&st, &se);
        if !rt.commit_live() {
            tracing::warn!("SteamVR didn't take the offset");
            self.preview_gone(); // the preview gets put back
            return false;
        }
        rt.show_preview(false);
        rt.revert();
        tracing::info!("saved into the room setup: {target:?}");
        self.committed = target;
        self.preview_gone();
        true
    }

    /// Did SteamVR really move the room setup (a recenter), or is a
    /// zero-pose event just our own preview/save echoing back? (It
    /// echoed every 1.5 s on the Steam Frame.) Leaves the working copy
    /// = live; the next `apply` puts the preview back.
    fn live_moved(&mut self, rt: &dyn Runtime) -> bool {
        // First without touching anything: reverting the working copy to
        // read the live room drops the preview, which put the player back
        // in the unmoved room for a moment on every zero-pose event (tester
        // "teleported" every few seconds: SteamVR sends one each time a
        // base station drops in or out of view).
        // Only while nothing is saved: after a save the revert is what
        // shows whether SteamVR undid it (and with a working save, live
        // and the working copy are the same room anyway).
        let seated = rt.live_seated();
        if let (Some(now), Some(seen), None) = (seated, self.live_seen, self.committed) {
            if same_room(&now, &seen) {
                tracing::debug!("zero-pose check: live room unchanged, not a recenter");
                return false;
            }
        }
        self.live_seen = seated;
        rt.revert();
        self.preview_gone();
        let Some(b) = self.base else { return true };
        let expect = match self.committed {
            Some(o) => space::zero_poses(&b.standing, &b.seated, &o).0,
            None => b.standing,
        };
        let live = rt.working_zero().0;
        if let Some(z) = live {
            let d = Vec3::from(z.translation) - Vec3::from(expect.translation);
            tracing::debug!(
                "zero-pose check: live vs ours: move {d:.4?} m, turn {:.3} deg, committed {:?}",
                space::wrap(yaw_of(&z) - yaw_of(&expect)).to_degrees(),
                self.committed
            );
        }
        // Preview only (the Frame): SteamVR flips its room between the
        // plain base and our preview on its own (seen around the
        // dashboard opening). Both are ours, neither is a recenter.
        // It also copies *older* previews (from earlier in a drag) into
        // its room setup; reading those as recenters moved the base by
        // that offset each time, and you drifted metres away (tester).
        if self.save_refused {
            let ours = |o: &Offset| {
                live.is_some_and(|z| same_room(&z, &space::zero_poses(&b.standing, &b.seated, o).0))
            };
            if ours(&Offset::ZERO)
                || ours(&self.offset)
                || self.previewed.iter().any(|(_, o)| ours(o))
                || live.is_some_and(|z| self.known_rooms.iter().any(|k| same_room(&z, k)))
            {
                tracing::debug!("zero-pose check: SteamVR's room is one of our previews");
                return false;
            }
        }
        // Our save, undone: live is the plain base again.
        if self.committed.is_some() && live.is_some_and(|z| z.abs_diff_eq(b.standing, 1e-4)) {
            tracing::info!("SteamVR put its room setup back after our save: previewing moves only");
            self.save_refused = true;
            self.committed = None;
            return false;
        }
        !live.is_some_and(|z| z.abs_diff_eq(expect, 1e-4))
    }

    /// Live (= base · saved offset) was moved by SteamVR as a whole:
    /// take the base back out of it, keeping the saved offset. (Steam
    /// Frame relocalising every 1.5 s: reading live as the new base added
    /// the offset again each time.)
    fn rebase_saved(&mut self, rt: &dyn Runtime) {
        let Some(o) = self.committed else { return };
        let (Some(st), Some(se)) = rt.working_zero() else {
            return;
        };
        if !valid_zero_pose(&st) {
            return;
        }
        let oi = o.affine().inverse();
        let standing = st * oi;
        let seated = if valid_zero_pose(&se) {
            standing * oi * standing.inverse() * se
        } else {
            standing
        };
        self.preview_gone(); // against the old base
        self.base = Some(Base { standing, seated });
        self.remember_room(standing);
        self.walls = walls_from_quads(&rt.live_bounds());
    }

    /// The preview is gone (hidden, reverted or replaced): if it stayed
    /// up for a while, remember its room as ours.
    fn preview_gone(&mut self) {
        if let (Some(prev), Some(b)) = (self.applied.take(), self.base) {
            if self.last_now.unwrap_or(0.0) - self.applied_at >= SETTLE_S {
                self.remember_room(space::zero_poses(&b.standing, &b.seated, &prev).0);
            }
        }
    }

    /// Note a room setup (absolute standing zero pose) as ours.
    fn remember_room(&mut self, z: Affine3A) {
        if self.known_rooms.iter().any(|k| k.abs_diff_eq(z, 1e-4)) {
            return;
        }
        if self.known_rooms.len() >= KNOWN_ROOMS {
            // Keep the first (the room SteamVR had when we started).
            self.known_rooms.remove(1);
        }
        self.known_rooms.push(z);
    }

    /// Moves can only be previewed (the headset owns its room setup):
    /// the offset pauses while the SteamVR dashboard is open.
    pub fn preview_only(&self) -> bool {
        self.save_refused
    }

    /// While the offset is withheld for the SteamVR dashboard (preview
    /// only headsets), the transform from the standing frame with the
    /// offset to the live one: what other overlays need to stay put.
    /// Where saves work, only while lying down.
    pub fn pause_correction(&self) -> Option<Correction> {
        let live = self.committed.unwrap_or(Offset::ZERO);
        self.withheld.then(|| Correction::of(&live, &self.offset))
    }

    /// The room setup without our offset, while one is saved into it.
    pub fn room(&self) -> Option<Room> {
        let b = self.base?;
        self.committed.map(|_| Room {
            standing: space::to_m34(&b.standing),
            seated: space::to_m34(&b.seated),
        })
    }

    fn drag(&mut self, s: &Settings, f: &Frame, dt: f32) {
        let enabled = [s.grab.left, s.grab.right];
        // The hand that pressed last wins (hand over hand climbing).
        for side in Side::BOTH {
            let i = side.index();
            let held = f.grab[i] && enabled[i];
            if held && !self.was_held[i] {
                tracing::debug!(
                    "grab pressed: {side:?} (hand tracked {})",
                    f.hands[i].is_some()
                );
                if let Some(p) = f.hands[i] {
                    if self.grab.is_none() {
                        // Catch yourself mid-flight.
                        self.trail.clear();
                        self.coast = Coast::default();
                    }
                    self.grab = Some((side, p));
                }
            } else if !held && self.was_held[i] {
                tracing::debug!("grab released: {side:?}, offset {:?}", self.offset);
            }
            self.was_held[i] = held;
        }
        if let Some((side, _)) = self.grab {
            if !self.was_held[side.index()] {
                // Released: hand over to the other hand if it's still held.
                let other = if side == Side::Left {
                    Side::Right
                } else {
                    Side::Left
                };
                self.grab = match (self.was_held[other.index()], f.hands[other.index()]) {
                    (true, Some(p)) => Some((other, p)),
                    _ => None,
                };
                if self.grab.is_none() {
                    self.let_go(s, f.now);
                }
            }
        }
        self.status.grabbing = self.grab.map(|g| g.0);
        let Some((side, prev)) = self.grab else {
            return;
        };
        let Some(now) = f.hands[side.index()] else {
            return;
        }; // lost tracking: hold still
        let Some(b) = self.base else { return };
        let axes = GrabAxes {
            horizontal: true,
            vertical: !s.grab.lock_y,
            turn: s.grab.turn_with_hand,
            speed: s.grab.speed.clamp(0.1, MAX_GRAB_SPEED),
        };
        let pivot = self.pivot(s, f);
        let mut next = Grab::new(&b.standing, self.offset, prev).follow(&now, axes, pivot);
        if s.grab.lock_x {
            next.pos[0] = self.offset.pos[0];
        }
        if s.grab.lock_z {
            next.pos[2] = self.offset.pos[2];
        }
        let jump = Vec3::from(next.pos) - Vec3::from(self.offset.pos);
        if jump.abs().max_element() > GLITCH_M {
            tracing::warn!("dropped a tracking glitch frame ({jump} m)");
        } else {
            if jump.length() > 1.0 {
                tracing::info!("large drag step {jump} m");
            }
            // This step as a turn about the pivot, then a move: what a
            // fling carries on with.
            let angle = wrap(next.yaw - self.offset.yaw);
            let turned = self.offset.turned(angle, pivot);
            let t = (turned.affine().inverse() * next.affine()).translation;
            self.trail.push(f.now, dt, Vec3::from(t), angle);
            self.offset = next;
        }
        self.grab = Some((side, now));
    }

    /// Let go: a fast enough swing carries on (fling).
    fn let_go(&mut self, s: &Settings, now: f64) {
        if s.grab.fling {
            if let Some((slide, spin)) = self.trail.throw(now) {
                self.coast = Coast {
                    slide,
                    spin: if s.grab.spin { spin } else { 0.0 },
                };
                tracing::debug!("flung: {slide} m/s, {spin} rad/s");
            }
        }
        self.trail.clear();
    }

    /// Not holding on: glide, spin and fall.
    fn coast_on(&mut self, s: &Settings, f: &Frame, dt: f32, pivot: Vec3) {
        // Lying down there's no "down" to fall to.
        let gravity = (s.grab.gravity && !self.offset.is_tilted())
            .then_some(s.grab.gravity_g.clamp(0.5, 30.0));
        if gravity.is_some() && f.lift != 0.0 {
            // Move up / down hovers.
            self.coast.slide.y = 0.0;
        }
        // The floor is where the height toggle put it.
        let height = -self.raised.unwrap_or(0.0) - self.offset.pos[1];
        let (angle, t) = self.coast.step(dt, s.grab.glide_s, gravity, height);
        if angle != 0.0 {
            self.offset = self.offset.turned(angle, pivot);
        }
        if t != Vec3::ZERO {
            self.offset = self.offset.translated(t);
        }
    }

    fn measure_floor(&mut self, rt: &dyn Runtime, s: &mut Settings, f: &Frame) {
        let Some(mut m) = self.floor.take() else {
            return;
        };
        let room = |i: usize| f.hands[i].and_then(|p| self.room_from_raw(&p));
        let (Some(l), Some(r)) = (room(0), room(1)) else {
            self.status.note = "Fix floor needs both controllers tracking".into();
            return;
        };
        if m.samples == 0 {
            m.side = if l.translation.y <= r.translation.y {
                Side::Left
            } else {
                Side::Right
            };
            m.y = if m.side == Side::Left {
                l.translation.y
            } else {
                r.translation.y
            };
        }
        let p = if m.side == Side::Left { l } else { r };
        let roll = p.matrix3.x_axis.y.atan2(p.matrix3.y_axis.y);
        m.roll_sin += roll.sin();
        m.roll_cos += roll.cos();
        m.samples += 1;
        if m.samples < FLOOR_SAMPLES {
            self.floor = Some(m);
            return;
        }
        let roll = m.roll_sin.atan2(m.roll_cos);
        let face_up = roll.abs() <= std::f32::consts::FRAC_PI_2;
        let dy = space::floor_fix(m.y, f.pads[m.side.index()].rest_height(face_up));
        // The Steam Frame puts its room setup back after any write, so
        // there the fix goes into your offset's height instead (Undo
        // takes it back out).
        if self.save_refused {
            self.offset.pos[1] += dy;
            self.moved_at = f.now;
            s.floor.last_fix = Some(s.floor.last_fix.unwrap_or(0.0) + dy);
            self.status.note = format!("Floor moved {:+.1} cm", -dy * 100.0);
            tracing::info!(
                "floor fixed by {dy:+.4} m (in the offset: the headset owns its room setup)"
            );
            return;
        }
        let Some(b) = self.base else { return };
        // Keep the room setup from before the *first* fix, for Undo.
        s.floor.original.get_or_insert(space::to_m34(&b.standing));
        if self.commit_base(
            rt,
            b.standing * Affine3A::from_translation(Vec3::new(0.0, dy, 0.0)),
        ) {
            s.floor.last_fix = Some(s.floor.last_fix.unwrap_or(0.0) + dy);
            self.status.note = format!("Floor moved {:+.1} cm", -dy * 100.0);
            tracing::info!("floor fixed by {dy:+.4} m");
        } else {
            self.status.note = "SteamVR didn't accept the floor fix".into();
        }
    }

    /// Is our custom play area still the working copy's?
    /// Streaming from a PC: everything else is paused, but the Frame
    /// still draws its own boundary from its own room, so without the
    /// custom play area its lines came back close around you (owner, PC
    /// SteamVR set to 50 m). Keep just the area up, on SteamVR's own
    /// zero pose (a revert first), so nothing moves; again after a
    /// recenter, or if someone reverted it.
    fn stream_custom_area(&mut self, rt: &dyn Runtime, s: &Settings, f: &Frame) {
        let want = s
            .boundary
            .custom_size()
            .filter(|_| f.self_recentering && !s.debug.try_saves);
        let stale = match self.custom_put {
            Some(put) if f.now - self.custom_checked >= CUSTOM_CHECK_S => {
                self.custom_checked = f.now;
                !self.custom_intact(rt, put)
            }
            _ => false,
        };
        if want == self.custom_put && !stale && !f.zero_pose_reset {
            return;
        }
        rt.revert();
        match want {
            Some((w, d)) => {
                rt.set_working_bounds(&custom_walls(w, d));
                rt.set_working_play_area(w, d);
                rt.show_preview(true);
            }
            None => rt.show_preview(false),
        }
        self.custom_checked = f.now;
        self.custom_put = want;
    }

    fn custom_intact(&self, rt: &dyn Runtime, (w, d): (f32, f32)) -> bool {
        let close = |a: f32, b: f32| (a - b).abs() < 0.01;
        let quads = rt.working_bounds();
        let area = rt.working_play_area();
        // Without a room setup SteamVR reads nothing back from the working
        // copy (no bounds, no size): nothing to compare, so trust what we
        // put. Calling that "reverted" re-applied every 1.5 s, and each
        // re-apply blinked the room (tester: "unusable" after coming back
        // from AFK, PC streaming to the Frame without a room).
        if quads.is_empty() && area.is_none() {
            return true;
        }
        quads.len() == 4 && area.is_some_and(|(x, z)| close(x, w) && close(z, d))
    }

    /// Push the offset (and the custom play area) to SteamVR if either
    /// changed.
    fn apply(&mut self, rt: &dyn Runtime, hide: bool) {
        let Some(b) = self.base else { return };
        // Preview only: keep the preview up whatever SteamVR's room is
        // doing, so it can't drop you back for a moment.
        let live = if self.save_refused {
            Offset::ZERO
        } else {
            self.committed.unwrap_or(Offset::ZERO)
        };
        let want = (!hide && (self.offset != live || self.grab.is_some())).then_some(self.offset);
        let custom = self.custom_want;
        if want == self.applied && custom == self.custom_put {
            return;
        }
        let now = self.last_now.unwrap_or(0.0);
        self.preview_gone();
        self.applied_at = now;
        if self.custom_put.is_some() && custom.is_none() {
            rt.revert(); // takes the custom bounds back out
        }
        match want {
            Some(o) => {
                let (st, se) = space::zero_poses(&b.standing, &b.seated, &o);
                rt.set_working_zero(&st, &se);
                rt.show_preview(true);
                self.previewed.push_back((now, o));
                while self
                    .previewed
                    .front()
                    .is_some_and(|(t, _)| now - t > PREVIEW_MEMORY_S || self.previewed.len() > 4096)
                {
                    self.previewed.pop_front();
                }
            }
            None => {
                rt.show_preview(false);
                rt.revert();
            }
        }
        if let Some((w, d)) = custom {
            rt.set_working_bounds(&custom_walls(w, d));
            rt.set_working_play_area(w, d);
            rt.show_preview(true);
            self.custom_checked = now;
        }
        self.custom_put = custom;
        self.applied = want;
    }

    /// Clean exit: SteamVR gets its room setup back.
    pub fn shutdown(&mut self, rt: &dyn Runtime) {
        if self.bounds_forced {
            rt.force_bounds(false);
        }
        self.save(rt, None);
        rt.show_preview(false);
        rt.revert();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        live: RefCell<(Affine3A, Affine3A)>,
        working: RefCell<(Affine3A, Affine3A)>,
        preview: RefCell<bool>,
        commits: RefCell<u32>,
        garbage: RefCell<bool>,
        undo_saves: RefCell<bool>,
        bounds: RefCell<Vec<[[f32; 3]; 4]>>,
        area: RefCell<Option<(f32, f32)>>,
        /// No room setup: the working copy's bounds and size read back
        /// as nothing (what SteamVR does at calibration state 201).
        no_room: RefCell<bool>,
        /// Times the working bounds were written.
        bound_sets: RefCell<u32>,
        live_reads: RefCell<u32>,
        reverts: RefCell<u32>,
        /// The room setup's walls (live collision bounds).
        live_walls: RefCell<Vec<[[f32; 3]; 4]>>,
        /// SteamVR's boundary forced visible.
        forced: RefCell<bool>,
    }

    impl Fake {
        fn new(base: Affine3A) -> Fake {
            let f = Fake::default();
            *f.live.borrow_mut() = (base, base);
            *f.working.borrow_mut() = (base, base);
            f
        }
        /// What a device at `raw` looks like to a game right now.
        fn standing(&self, raw: Affine3A) -> Affine3A {
            let z = if *self.preview.borrow() {
                self.working.borrow().0
            } else {
                self.live.borrow().0
            };
            z.inverse() * raw
        }
    }

    impl Runtime for Fake {
        fn live_seated(&self) -> Option<Affine3A> {
            *self.live_reads.borrow_mut() += 1;
            Some(self.live.borrow().1)
        }
        fn working_zero(&self) -> (Option<Affine3A>, Option<Affine3A>) {
            if *self.garbage.borrow() {
                let g = space::from_m34(&[
                    [1.0, 0.0, 0.0, 1e5],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                ]);
                return (Some(g), Some(g));
            }
            let w = *self.working.borrow();
            (Some(w.0), Some(w.1))
        }
        fn set_working_zero(&self, st: &Affine3A, se: &Affine3A) {
            *self.working.borrow_mut() = (*st, *se);
        }
        fn show_preview(&self, on: bool) {
            *self.preview.borrow_mut() = on;
        }
        fn revert(&self) {
            *self.reverts.borrow_mut() += 1;
            *self.working.borrow_mut() = *self.live.borrow();
            self.bounds.borrow_mut().clear();
            *self.area.borrow_mut() = Some((3.0, 3.0));
        }
        fn commit_live(&self) -> bool {
            if *self.undo_saves.borrow() {
                *self.commits.borrow_mut() += 1;
                return true; // accepted, then put straight back
            }
            *self.live.borrow_mut() = *self.working.borrow();
            *self.commits.borrow_mut() += 1;
            true
        }
        fn live_bounds(&self) -> Vec<[[f32; 3]; 4]> {
            self.live_walls.borrow().clone()
        }
        fn force_bounds(&self, on: bool) {
            *self.forced.borrow_mut() = on;
        }
        fn working_bounds(&self) -> Vec<[[f32; 3]; 4]> {
            if *self.no_room.borrow() {
                return Vec::new();
            }
            self.bounds.borrow().clone()
        }
        fn set_working_bounds(&self, q: &[[[f32; 3]; 4]]) {
            *self.bound_sets.borrow_mut() += 1;
            *self.bounds.borrow_mut() = q.to_vec();
        }
        fn working_play_area(&self) -> Option<(f32, f32)> {
            if *self.no_room.borrow() {
                return None;
            }
            Some(self.area.borrow().unwrap_or((3.0, 3.0)))
        }
        fn set_working_play_area(&self, x: f32, z: f32) {
            *self.area.borrow_mut() = Some((x, z));
        }
    }

    fn base() -> Affine3A {
        Affine3A::from_rotation_translation(Quat::from_rotation_y(0.4), Vec3::new(0.5, 0.0, -1.0))
    }

    fn at(x: f32, y: f32, z: f32) -> Affine3A {
        base() * Affine3A::from_translation(Vec3::new(x, y, z))
    }

    fn frame(now: f64) -> Frame {
        Frame {
            now,
            hmd: Some(at(0.0, 1.7, 0.0)),
            ..Default::default()
        }
    }

    fn grab_frame(now: f64, hand: Affine3A, held: bool) -> Frame {
        let mut f = frame(now);
        f.hands[1] = Some(hand);
        f.grab[1] = held;
        f
    }

    fn settings() -> Settings {
        let mut s = Settings::default();
        s.grab.turn_with_hand = false;
        s
    }

    /// A 4 x 3 m room setup around its centre, as collision quads.
    fn room_walls() -> Vec<[[f32; 3]; 4]> {
        let c = [[-2.0, -1.5], [2.0, -1.5], [2.0, 1.5], [-2.0, 1.5]];
        (0..4)
            .map(|i| {
                let (a, b): ([f32; 2], [f32; 2]) = (c[i], c[(i + 1) % 4]);
                [[a[0], 0.0, a[1]], [b[0], 0.0, b[1]], [b[0], 2.5, b[1]], [a[0], 2.5, a[1]]]
            })
            .collect()
    }

    #[test]
    fn boundary_warning_measures_the_real_room_even_with_an_offset() {
        let rt = Fake::new(base());
        *rt.live_walls.borrow_mut() = room_walls();
        let mut s = settings();
        s.warning.enabled = true;
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        // A big offset: in the game the room has moved 3 m.
        e.load_offset(Offset { pos: [3.0, 0.0, 0.0], yaw: 1.0, tilt: [0.0; 2] });
        // Standing in the middle: far from every wall.
        e.tick(&rt, &mut s, &frame(0.0));
        assert_eq!(e.status.wall_distance, Some(1.5));
        assert!(!*rt.forced.borrow());
        // Right hand reaches 0.2 m from the real +x wall: boundary shown,
        // that hand buzzes.
        let mut f = frame(1.0);
        f.hands[1] = Some(at(1.8, 1.0, 0.0));
        e.tick(&rt, &mut s, &f);
        assert_eq!(e.status.wall_distance, Some(0.2));
        assert!(*rt.forced.borrow());
        assert_eq!(e.status.buzz, [false, true]);
        // Paced: no buzz the next frame.
        let mut f = frame(1.1);
        f.hands[1] = Some(at(1.8, 1.0, 0.0));
        e.tick(&rt, &mut s, &f);
        assert_eq!(e.status.buzz, [false, false]);
        // Back to the middle: hidden again.
        e.tick(&rt, &mut s, &frame(2.0));
        assert!(!*rt.forced.borrow());
        // Off: nothing measured.
        s.warning.enabled = false;
        e.tick(&rt, &mut s, &frame(3.0));
        assert_eq!(e.status.wall_distance, None);
        // Always show.
        s.warning.always_show = true;
        e.tick(&rt, &mut s, &frame(4.0));
        assert!(*rt.forced.borrow());
    }

    #[test]
    fn a_fresh_start_reverts_what_a_crash_left_behind() {
        let rt = Fake::new(base());
        *rt.working.borrow_mut() = (
            Affine3A::from_translation(Vec3::X * 5.0),
            Affine3A::IDENTITY,
        );
        *rt.preview.borrow_mut() = true;
        let e = Engine::new(&rt, Offset::ZERO, None);
        assert!(!*rt.preview.borrow());
        assert!(rt.working.borrow().0.abs_diff_eq(base(), 1e-6));
        assert!(e.status.ready);
    }

    #[test]
    fn grabbing_drags_the_world_without_saving_mid_move() {
        let rt = Fake::new(base());
        let mut s = settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        let h0 = at(0.2, 1.0, -0.4);
        e.tick(&rt, &mut s, &grab_frame(0.0, h0, true));
        let seen0 = rt.standing(h0).translation;
        // Pull the hand 50 cm back toward you.
        let h1 = at(0.2, 1.0, 0.1);
        for k in 1..=5 {
            e.tick(
                &rt,
                &mut s,
                &grab_frame(k as f64 * 0.011, at(0.2, 1.0, -0.4 + 0.1 * k as f32), true),
            );
        }
        // The grabbed point stays put in the game while the hand moved.
        assert!((rt.standing(h1).translation - seen0).length() < 1e-4);
        assert!(*rt.preview.borrow());
        assert_eq!(*rt.commits.borrow(), 0);
        // Let go: the offset stays.
        e.tick(&rt, &mut s, &grab_frame(0.1, h1, false));
        assert!(!e.offset.is_zero());
        assert!((e.offset.pos[2] - 0.5).abs() < 1e-3, "{:?}", e.offset);
    }

    /// Grab, move the hand by `step` per frame for `frames` frames at
    /// 90 Hz, let go. Returns the time of letting go.
    fn swing_and_let_go(e: &mut Engine, rt: &Fake, s: &mut Settings, from: Vec3, step: Vec3, frames: usize) -> f64 {
        let dt = 1.0 / 90.0;
        let mut p = from;
        for k in 0..=frames {
            e.tick(rt, s, &grab_frame(k as f64 * dt, at(p.x, p.y, p.z), true));
            p += step;
        }
        let t = (frames + 1) as f64 * dt;
        e.tick(rt, s, &grab_frame(t, at(p.x - step.x, p.y - step.y, p.z - step.z), false));
        t
    }

    fn coast_for(e: &mut Engine, rt: &Fake, s: &mut Settings, from: f64, secs: f64) -> f64 {
        let dt = 1.0 / 90.0;
        let mut t = from;
        while t < from + secs {
            t += dt;
            e.tick(rt, s, &frame(t));
        }
        t
    }

    #[test]
    fn a_fling_glides_on_and_stops() {
        let rt = Fake::new(base());
        let mut s = settings();
        s.grab.fling = true;
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        // 4 m/s towards you.
        let t = swing_and_let_go(&mut e, &rt, &mut s, Vec3::new(0.2, 1.0, -0.4), Vec3::new(0.0, 0.0, 4.0 / 90.0), 20);
        let let_go = e.offset.pos[2];
        assert!(e.status.coasting);
        coast_for(&mut e, &rt, &mut s, t, 10.0);
        let glided = e.offset.pos[2] - let_go;
        // About speed × glide time, straight on.
        assert!((5.0..6.5).contains(&glided), "glided {glided} m");
        assert!(e.offset.pos[0].abs() < 1e-3 && e.offset.pos[1].abs() < 1e-3, "{:?}", e.offset);
        assert!(!e.status.coasting);
    }

    #[test]
    fn without_fling_letting_go_stops_dead() {
        let rt = Fake::new(base());
        let mut s = settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        let t = swing_and_let_go(&mut e, &rt, &mut s, Vec3::new(0.2, 1.0, -0.4), Vec3::new(0.0, 0.0, 4.0 / 90.0), 20);
        let at_release = e.offset;
        coast_for(&mut e, &rt, &mut s, t, 1.0);
        assert_eq!(e.offset, at_release);
    }

    #[test]
    fn grabbing_again_catches_a_fling() {
        let rt = Fake::new(base());
        let mut s = settings();
        s.grab.fling = true;
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        let t = swing_and_let_go(&mut e, &rt, &mut s, Vec3::new(0.2, 1.0, -0.4), Vec3::new(0.0, 0.0, 4.0 / 90.0), 20);
        let t = coast_for(&mut e, &rt, &mut s, t, 0.2);
        let hand = at(0.0, 1.0, 0.0);
        e.tick(&rt, &mut s, &grab_frame(t, hand, true));
        let caught = e.offset;
        for k in 1..30 {
            e.tick(&rt, &mut s, &grab_frame(t + k as f64 / 90.0, hand, true));
        }
        assert!((Vec3::from(e.offset.pos) - Vec3::from(caught.pos)).length() < 1e-4);
        assert!(!e.status.coasting);
    }

    #[test]
    fn a_spin_keeps_turning_and_slows_down() {
        let rt = Fake::new(base());
        let mut s = settings();
        s.grab.fling = true;
        s.grab.turn_with_hand = true;
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        // Twist the wrist at 90°/s for a third of a second, then let go.
        let dt = 1.0 / 90.0;
        let w = std::f32::consts::FRAC_PI_2;
        for k in 0..=30 {
            let hand = Affine3A::from_rotation_translation(glam::Quat::from_rotation_y(w * k as f32 * dt), Vec3::new(0.0, 1.0, -0.3));
            e.tick(&rt, &mut s, &grab_frame(k as f64 * dt as f64, hand, true));
        }
        let hand = Affine3A::from_rotation_translation(glam::Quat::from_rotation_y(w * 30.0 * dt), Vec3::new(0.0, 1.0, -0.3));
        e.tick(&rt, &mut s, &grab_frame(31.0 * dt as f64, hand, false));
        let yaw0 = e.offset.yaw;
        coast_for(&mut e, &rt, &mut s, 31.0 * dt as f64, 10.0);
        // About ω × glide time more.
        let more = wrap(e.offset.yaw - yaw0).abs();
        assert!((1.8..2.6).contains(&more), "turned on {more} rad");
        // About your head: it hasn't moved in the room.
        assert!(e.offset.pos[1].abs() < 1e-3);
        // Spin off: the glide stops at once.
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        s.grab.spin = false;
        for k in 0..=30 {
            let hand = Affine3A::from_rotation_translation(glam::Quat::from_rotation_y(w * k as f32 * dt), Vec3::new(0.0, 1.0, -0.3));
            e.tick(&rt, &mut s, &grab_frame(k as f64 * dt as f64, hand, true));
        }
        e.tick(&rt, &mut s, &grab_frame(31.0 * dt as f64, hand, false));
        let yaw0 = e.offset.yaw;
        coast_for(&mut e, &rt, &mut s, 31.0 * dt as f64, 1.0);
        assert!(wrap(e.offset.yaw - yaw0).abs() < 1e-4);
    }

    #[test]
    fn gravity_drops_you_back_onto_the_floor() {
        let rt = Fake::new(base());
        let mut s = settings();
        s.grab.gravity = true;
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        // Climb a metre up (pull the hand down), then hold still and let go.
        let t = swing_and_let_go(&mut e, &rt, &mut s, Vec3::new(0.0, 1.5, -0.3), Vec3::new(0.0, -0.01, 0.0), 100);
        let t = coast_for(&mut e, &rt, &mut s, t, 0.0);
        assert!((e.offset.pos[1] + 1.0).abs() < 0.02, "{:?}", e.offset);
        coast_for(&mut e, &rt, &mut s, t, 2.0);
        assert!(e.offset.pos[1].abs() < 1e-4, "{:?}", e.offset);
        assert!(!e.status.coasting);
    }

    #[test]
    fn a_jump_goes_up_and_lands_on_the_floor() {
        let rt = Fake::new(base());
        let mut s = settings();
        s.grab.fling = true;
        s.grab.gravity = true;
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        // Pull down at 4 m/s: thrown upwards.
        let mut t = swing_and_let_go(&mut e, &rt, &mut s, Vec3::new(0.0, 1.5, -0.3), Vec3::new(0.0, -4.0 / 90.0, 0.0), 10);
        let let_go = -e.offset.pos[1];
        let mut top = let_go;
        for _ in 0..90 * 4 {
            t = coast_for(&mut e, &rt, &mut s, t, 1.0 / 90.0);
            top = top.max(-e.offset.pos[1]);
            assert!(e.offset.pos[1] <= 1e-4, "through the floor: {:?}", e.offset);
        }
        // v²/2g ≈ 0.8 m above where you let go.
        assert!((0.6..1.0).contains(&(top - let_go)), "rose {} m", top - let_go);
        assert!(e.offset.pos[1].abs() < 1e-4);
    }

    #[test]
    fn gravity_lands_on_the_raised_floor() {
        let rt = Fake::new(base());
        let mut s = settings();
        s.grab.gravity = true;
        s.height.toggle_m = 0.3;
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        let mut f = frame(0.0);
        f.height_toggle = true;
        e.tick(&rt, &mut s, &f);
        let t = coast_for(&mut e, &rt, &mut s, 0.0, 2.0);
        // The toggle's lift is where you stand now, not something to fall from.
        assert!((e.offset.pos[1] + 0.3).abs() < 1e-4, "{:?}", e.offset);
        let _ = t;
    }

    #[test]
    fn the_fastest_preset_is_not_clamped() {
        let rt = Fake::new(base());
        let mut s = settings();
        s.grab.speed = MAX_GRAB_SPEED;
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        e.tick(&rt, &mut s, &grab_frame(0.0, at(0.2, 1.0, -0.4), true));
        // 5 cm of hand, 1 cm a frame: 20× = 1 m of world.
        for k in 1..=5 {
            e.tick(
                &rt,
                &mut s,
                &grab_frame(k as f64 * 0.011, at(0.2, 1.0, -0.4 + 0.01 * k as f32), true),
            );
        }
        e.tick(&rt, &mut s, &grab_frame(0.1, at(0.2, 1.0, -0.35), false));
        assert!((e.offset.pos[2] - 1.0).abs() < 1e-3, "{:?}", e.offset);
    }

    #[test]
    fn a_disabled_hand_does_nothing() {
        let rt = Fake::new(base());
        let mut s = settings();
        s.grab.right = false;
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        e.tick(&rt, &mut s, &grab_frame(0.0, at(0.0, 1.0, 0.0), true));
        e.tick(&rt, &mut s, &grab_frame(0.1, at(0.0, 1.0, 1.0), true));
        assert!(e.offset.is_zero());
    }

    #[test]
    fn a_glitch_frame_is_dropped() {
        let rt = Fake::new(base());
        let mut s = settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        e.tick(&rt, &mut s, &grab_frame(0.0, at(0.0, 1.0, 0.0), true));
        e.tick(&rt, &mut s, &grab_frame(0.01, at(0.0, 1.0, 500.0), true));
        assert!(e.offset.is_zero());
        // The next frame carries on from the glitched spot, no jump back.
        e.tick(&rt, &mut s, &grab_frame(0.02, at(0.0, 1.0, 500.1), true));
        assert!((e.offset.pos[2] - 0.1).abs() < 1e-3, "{:?}", e.offset);
    }

    #[test]
    fn zero_offset_hands_the_origin_back_to_steamvr() {
        let rt = Fake::new(base());
        let mut s = settings();
        let mut e = Engine::new(
            &rt,
            Offset {
                pos: [0.3, 0.0, 0.0],
                yaw: 0.0,
                ..Offset::ZERO
            },
            None,
        );
        e.tick(&rt, &mut s, &frame(0.0));
        assert!(*rt.preview.borrow());
        e.tick(
            &rt,
            &mut s,
            &Frame {
                reset_pressed: true,
                ..frame(0.1)
            },
        );
        assert!(!*rt.preview.borrow());
        assert!(rt.working.borrow().0.abs_diff_eq(base(), 1e-6));
    }

    #[test]
    fn recenter_clears_the_offset_on_ordinary_headsets() {
        let rt = Fake::new(base());
        let mut s = settings();
        let mut e = Engine::new(
            &rt,
            Offset {
                pos: [1.0, 0.0, 0.0],
                yaw: 0.5,
                ..Offset::ZERO
            },
            None,
        );
        e.tick(&rt, &mut s, &frame(0.0));
        // SteamVR recentres: live moves.
        let recentred = Affine3A::from_translation(Vec3::new(2.0, 0.0, 2.0));
        *rt.live.borrow_mut() = (recentred, recentred);
        e.tick(
            &rt,
            &mut s,
            &Frame {
                zero_pose_reset: true,
                ..frame(0.1)
            },
        );
        assert!(e.offset.is_zero());
        assert!(!*rt.preview.borrow());
    }

    #[test]
    fn self_recentering_headsets_keep_the_offset_after_a_quiet_spell() {
        let rt = Fake::new(base());
        let mut s = settings();
        let off = Offset {
            pos: [1.0, 0.0, 0.0],
            yaw: 0.5,
            ..Offset::ZERO
        };
        let mut e = Engine::new(&rt, off, None);
        e.tick(&rt, &mut s, &frame(0.0));
        let recentred = Affine3A::from_translation(Vec3::new(2.0, 0.0, 2.0));
        *rt.live.borrow_mut() = (recentred, recentred);
        // A burst of resets while relocalising.
        for k in 0..10 {
            e.tick(
                &rt,
                &mut s,
                &Frame {
                    zero_pose_reset: true,
                    self_recentering: true,
                    ..frame(0.1 + k as f64 * 0.1)
                },
            );
        }
        assert_eq!(e.offset, off);
        // 1.4 s after the last one: still waiting.
        e.tick(
            &rt,
            &mut s,
            &Frame {
                self_recentering: true,
                ..frame(2.4)
            },
        );
        let (z_wait, _) = rt.working_zero();
        assert!(!z_wait
            .unwrap()
            .abs_diff_eq(space::zero_poses(&recentred, &recentred, &off).0, 1e-4));
        // After 1.5 s of quiet: re-applied on the new centre.
        e.tick(
            &rt,
            &mut s,
            &Frame {
                self_recentering: true,
                ..frame(2.6)
            },
        );
        assert_eq!(e.offset, off);
        let (z, _) = rt.working_zero();
        assert!(z
            .unwrap()
            .abs_diff_eq(space::zero_poses(&recentred, &recentred, &off).0, 1e-4));
    }

    #[test]
    fn zero_pose_events_that_move_nothing_never_drop_the_preview() {
        // Tester, PC streaming to a Steam Frame with Lighthouse trackers:
        // SteamVR sends a zero-pose event each time a base station drops
        // in or out of view. Checking each one by reverting the working
        // copy teleported the player back to the unmoved room every time.
        let rt = Fake::new(base());
        let mut s = settings();
        let off = Offset {
            pos: [0.4, 0.3, -2.5],
            yaw: 0.0,
            ..Offset::ZERO
        };
        let fr = |now: f64, reset: bool| Frame {
            zero_pose_reset: reset,
            self_recentering: true,
            ..frame(now)
        };
        let mut e = Engine::new(&rt, off, None);
        for k in 0..10 {
            e.tick(&rt, &mut s, &fr(k as f64 * 0.1, false));
        }
        let reverts = *rt.reverts.borrow();
        let moved = *rt.working.borrow();
        for k in 0..60 {
            let t = 1.0 + k as f64 * 0.5;
            e.tick(&rt, &mut s, &fr(t, k % 10 == 0));
            assert!(*rt.preview.borrow(), "preview dropped at {t}");
            assert!(rt.working.borrow().0.abs_diff_eq(moved.0, 1e-5), "moved back at {t}");
        }
        assert_eq!(*rt.reverts.borrow(), reverts, "the working copy was reverted");
        assert!(*rt.live_reads.borrow() > 0);
        assert_eq!(e.offset, off);
        // A real recenter still counts.
        let recentred = Affine3A::from_translation(Vec3::new(2.0, 0.0, 2.0));
        *rt.live.borrow_mut() = (recentred, recentred);
        e.tick(&rt, &mut s, &fr(40.0, true));
        e.tick(&rt, &mut s, &fr(42.0, false));
        assert!(e.base.unwrap().standing.abs_diff_eq(recentred, 1e-5));
    }

    #[test]
    fn the_frame_bringing_back_an_old_preview_is_no_recenter() {
        // Tester log, Steam Frame: the offset restored at start was
        // previewed, then a grab moved it; 80 s later the Frame put the
        // start preview into its room setup, then went back to the base.
        // Both were read as recenters, the base moved ~3 m and the
        // dashboard opened out of reach.
        let rt = Fake::new(base());
        let mut s = settings();
        let start = Offset {
            pos: [0.96, -0.32, -2.91],
            yaw: 0.0,
            ..Offset::ZERO
        };
        let moved = Offset {
            pos: [1.10, -0.10, -2.42],
            yaw: 0.0,
            ..Offset::ZERO
        };
        let frame_hmd = |now: f64, reset: bool| Frame {
            zero_pose_reset: reset,
            self_recentering: true,
            ..frame(now)
        };
        let mut e = Engine::new(&rt, start, None);
        for k in 0..10 {
            e.tick(&rt, &mut s, &frame_hmd(k as f64 * 0.1, false));
        }
        e.offset = moved;
        e.tick(&rt, &mut s, &frame_hmd(1.0, false));
        // Opening and closing the dashboard re-shows the preview (as in
        // the log), which also ages the start one out of the 10 s memory.
        e.tick(
            &rt,
            &mut s,
            &Frame {
                dashboard_open: true,
                ..frame_hmd(30.0, false)
            },
        );
        e.tick(&rt, &mut s, &frame_hmd(31.0, false));
        e.tick(&rt, &mut s, &frame_hmd(80.0, false));
        let old = space::zero_poses(&base(), &base(), &start).0;
        for (t, live) in [(80.0, old), (90.0, base())] {
            *rt.live.borrow_mut() = (live, live);
            e.tick(&rt, &mut s, &frame_hmd(t, true));
            e.tick(&rt, &mut s, &frame_hmd(t + 2.0, false));
            assert!(
                e.base.unwrap().standing.abs_diff_eq(base(), 1e-5),
                "base moved at {t}"
            );
            assert_eq!(e.offset, moved);
        }
        // A real recenter (somewhere we never were) still counts.
        let recentred = Affine3A::from_translation(Vec3::new(2.0, 0.0, 2.0));
        *rt.live.borrow_mut() = (recentred, recentred);
        e.tick(&rt, &mut s, &frame_hmd(100.0, true));
        e.tick(&rt, &mut s, &frame_hmd(102.0, false));
        assert!(e.base.unwrap().standing.abs_diff_eq(recentred, 1e-5));
    }

    #[test]
    fn keep_mode_waits_for_the_grab_to_end() {
        let rt = Fake::new(base());
        let mut s = settings();
        s.recenter.offsets = OnRecenter::Keep;
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        let h = at(0.0, 1.0, 0.0);
        e.tick(
            &rt,
            &mut s,
            &Frame {
                zero_pose_reset: true,
                ..grab_frame(0.0, h, true)
            },
        );
        e.tick(&rt, &mut s, &grab_frame(3.0, h, true));
        assert!(e.resync_at.is_some());
        e.tick(&rt, &mut s, &grab_frame(3.1, h, false));
        assert!(e.resync_at.is_none());
    }

    #[test]
    fn invalid_zero_poses_never_become_the_base() {
        let rt = Fake::new(base());
        let mut s = settings();
        let off = Offset {
            pos: [0.5, 0.0, 0.0],
            yaw: 0.0,
            ..Offset::ZERO
        };
        let mut e = Engine::new(&rt, off, None);
        e.tick(&rt, &mut s, &frame(0.0));
        *rt.garbage.borrow_mut() = true;
        e.tick(
            &rt,
            &mut s,
            &Frame {
                zero_pose_reset: true,
                self_recentering: true,
                ..frame(0.1)
            },
        );
        e.tick(
            &rt,
            &mut s,
            &Frame {
                self_recentering: true,
                ..frame(2.0)
            },
        );
        assert!(e.base.unwrap().standing.abs_diff_eq(base(), 1e-6));
    }

    #[test]
    fn recenters_dont_count_as_turns() {
        let rt = Fake::new(base());
        let mut s = settings();
        s.recenter.offsets = OnRecenter::Keep;
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        let head = at(0.0, 1.7, 0.0);
        e.tick(
            &rt,
            &mut s,
            &Frame {
                hmd: Some(head),
                ..frame(0.0)
            },
        );
        // SteamVR recentres with a new heading; the head didn't move.
        let turned = base() * Affine3A::from_rotation_y(1.0);
        *rt.live.borrow_mut() = (turned, turned);
        e.tick(
            &rt,
            &mut s,
            &Frame {
                zero_pose_reset: true,
                hmd: Some(head),
                ..frame(0.1)
            },
        );
        e.tick(
            &rt,
            &mut s,
            &Frame {
                hmd: Some(head),
                ..frame(2.0)
            },
        );
        e.tick(
            &rt,
            &mut s,
            &Frame {
                hmd: Some(head),
                ..frame(2.1)
            },
        );
        assert!(e.twist.total.abs() < 1e-4, "{}", e.twist.total);
    }

    #[test]
    fn room_setup_pauses_and_starts_over() {
        let rt = Fake::new(base());
        let mut s = settings();
        let mut e = Engine::new(
            &rt,
            Offset {
                pos: [0.5, 0.0, 0.0],
                yaw: 0.0,
                ..Offset::ZERO
            },
            None,
        );
        e.tick(&rt, &mut s, &frame(0.0));
        e.tick(
            &rt,
            &mut s,
            &Frame {
                room_setup_started: true,
                ..frame(0.1)
            },
        );
        assert!(!*rt.preview.borrow() && e.status.room_setup);
        // Grabs do nothing meanwhile.
        e.tick(&rt, &mut s, &grab_frame(0.2, at(0.0, 1.0, 0.0), true));
        e.tick(&rt, &mut s, &grab_frame(0.3, at(0.0, 1.0, 1.0), true));
        let new_room = Affine3A::from_translation(Vec3::new(-1.0, 0.0, 0.0));
        *rt.live.borrow_mut() = (new_room, new_room);
        rt.revert();
        e.tick(
            &rt,
            &mut s,
            &Frame {
                room_setup_committed: true,
                ..frame(0.4)
            },
        );
        assert!(e.offset.is_zero());
        assert!(e.base.unwrap().standing.abs_diff_eq(new_room, 1e-6));
    }

    #[test]
    fn streaming_from_a_pc_pauses_and_keeps_the_offset() {
        let rt = Fake::new(base());
        let mut s = settings();
        let off = Offset {
            pos: [0.5, 0.0, 0.0],
            yaw: 0.0,
            ..Offset::ZERO
        };
        let mut e = Engine::new(&rt, off, None);
        e.tick(&rt, &mut s, &frame(0.0));
        assert!(*rt.preview.borrow());
        let streaming = |t: f64| Frame {
            streaming: true,
            ..frame(t)
        };
        e.tick(&rt, &mut s, &streaming(0.1));
        assert!(!*rt.preview.borrow() && e.status.streaming);
        // Grabs do nothing meanwhile (the PC's copy handles them).
        let g = |t: f64, z: f32, held: bool| Frame {
            streaming: true,
            ..grab_frame(t, at(0.0, 1.0, z), held)
        };
        e.tick(&rt, &mut s, &g(0.2, 0.0, true));
        e.tick(&rt, &mut s, &g(0.3, 1.0, true));
        e.tick(&rt, &mut s, &g(0.4, 1.0, false));
        assert!(!*rt.preview.borrow());
        assert_eq!(e.offset, off);
        // Back on the headset: the offset comes back.
        e.tick(&rt, &mut s, &frame(0.5));
        assert!(!e.status.streaming);
        assert_eq!(e.offset, off);
        // Shown again: previewed, or (headsets that keep saves) saved.
        assert!(*rt.preview.borrow() || e.committed == Some(off));
    }

    #[test]
    fn streaming_keeps_the_custom_area_but_not_the_offset() {
        let rt = Fake::new(base());
        let mut s = custom_settings();
        let off = Offset {
            pos: [0.5, 0.0, 0.0],
            ..Offset::ZERO
        };
        let mut e = Engine::new(&rt, off, None);
        e.tick(&rt, &mut s, &on_frame(0.0));
        assert!(has_custom(&rt));
        let streaming = |t: f64| Frame {
            streaming: true,
            ..on_frame(t)
        };
        e.tick(&rt, &mut s, &streaming(0.1));
        assert!(has_custom(&rt), "the Frame's own lines came back");
        assert!(*rt.preview.borrow());
        // SteamVR's own centre, not the offset.
        let (st, _) = rt.working_zero();
        assert!(st.unwrap().abs_diff_eq(base(), 1e-5), "offset shown while streaming");
        // Someone reverts it: put back.
        rt.revert();
        e.tick(&rt, &mut s, &streaming(0.1 + CUSTOM_CHECK_S + 0.1));
        assert!(has_custom(&rt));
        // Turned off meanwhile: taken down.
        s.boundary.custom_area = false;
        e.tick(&rt, &mut s, &streaming(5.0));
        assert!(!has_custom(&rt) && !*rt.preview.borrow());
        // Back on the headset: offset and area return.
        s.boundary.custom_area = true;
        e.tick(&rt, &mut s, &on_frame(6.0));
        e.tick(&rt, &mut s, &on_frame(6.1));
        assert!(has_custom(&rt) && *rt.preview.borrow());
        assert_eq!(e.offset, off);
    }

    #[test]
    fn snap_turn_pivots_about_the_head() {
        let rt = Fake::new(base());
        let mut s = settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        let head = at(0.6, 1.7, 0.3);
        let before = rt.standing(head).translation;
        e.tick(
            &rt,
            &mut s,
            &Frame {
                snap: 1,
                hmd: Some(head),
                ..frame(0.0)
            },
        );
        let after = rt.standing(head);
        assert!(
            (after.translation.x - before.x).abs() < 1e-4
                && (after.translation.z - before.z).abs() < 1e-4
        );
        assert!((e.offset.yaw - 45f32.to_radians()).abs() < 1e-5);
    }

    #[test]
    fn height_toggle_lifts_you_and_puts_you_back() {
        let rt = Fake::new(base());
        let mut s = settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        let press = |now| Frame {
            height_toggle: true,
            ..frame(now)
        };
        let head = at(0.0, 1.7, 0.0);
        let before = rt.standing(head).translation.y;
        e.tick(&rt, &mut s, &press(0.0));
        let up = rt.standing(head).translation.y - before;
        assert!((up - 0.4).abs() < 1e-4, "lifted {up}");
        assert!(s.offsets.last.is_zero(), "not carried into the next start");
        // The setting changes meanwhile: still back to where you were.
        s.height.toggle_m = 1.0;
        e.tick(&rt, &mut s, &press(0.1));
        assert!(e.offset.is_zero());
        // A reset while up: the next press lifts again.
        e.tick(&rt, &mut s, &press(0.2));
        e.reset_offset();
        e.tick(&rt, &mut s, &press(0.3));
        assert!((e.offset.pos[1] + 1.0).abs() < 1e-5);
    }

    /// Flat on your back at `x`, head 0.5 m up, feet toward -Z.
    fn lying(now: f64, x: f32) -> Frame {
        Frame {
            hmd: Some(Affine3A::from_rotation_translation(
                Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
                Vec3::new(x, 0.5, 0.0),
            )),
            ..frame(now)
        }
    }

    fn lie_toggle(f: Frame) -> Frame {
        Frame {
            lie_toggle: true,
            ..f
        }
    }

    #[test]
    fn lying_down_puts_you_upright_and_back() {
        let rt = Fake::new(Affine3A::IDENTITY);
        let mut s = settings();
        let start = Offset {
            pos: [0.3, 0.1, -0.2],
            yaw: 0.8,
            ..Offset::ZERO
        };
        let mut e = Engine::new(&rt, start, None);
        e.tick(&rt, &mut s, &lying(0.0, 0.0));
        e.tick(&rt, &mut s, &lying(1.0, 0.0));
        let (saves, was) = (
            *rt.commits.borrow(),
            rt.standing(lying(0.0, 0.0).hmd.unwrap()),
        );
        e.tick(&rt, &mut s, &lie_toggle(lying(2.0, 0.0)));
        let h = rt.standing(lying(0.0, 0.0).hmd.unwrap());
        assert!((h.matrix3.y_axis - glam::Vec3A::Y).length() < 1e-3, "{h:?}");
        assert!((h.translation.y - 1.6).abs() < 1e-3);
        assert!((h.translation.x - was.translation.x).abs() < 1e-3);
        // The horizon is where the feet pointed.
        let feet = -was.matrix3.y_axis;
        assert!((-h.matrix3.z_axis - feet).length() < 1e-3);
        // Never saved (SteamVR would drop the tilt), nor kept for next time.
        e.tick(&rt, &mut s, &lying(5.0, 0.0));
        assert!(*rt.preview.borrow());
        assert_eq!(*rt.commits.borrow(), saves);
        assert_eq!(s.offsets.last, start);
        // The dashboard needs a level world.
        let dash = Frame {
            dashboard_open: true,
            ..lying(6.0, 0.0)
        };
        e.tick(&rt, &mut s, &dash);
        assert!(!*rt.preview.borrow());
        // Other overlays hear how to stay where they were.
        let d = e.pause_correction().unwrap().affine();
        let head = lying(0.0, 0.0).hmd.unwrap();
        assert!((d * h).abs_diff_eq(rt.standing(head), 1e-3));
        e.tick(&rt, &mut s, &lying(7.0, 0.0));
        assert!(e.pause_correction().is_none());
        assert!(*rt.preview.borrow());
        e.tick(&rt, &mut s, &lie_toggle(lying(8.0, 0.0)));
        let (a, b) = (e.offset.affine(), start.affine());
        assert!(
            !e.offset.is_tilted() && a.abs_diff_eq(b, 1e-3),
            "{:?}",
            e.offset
        );
    }

    #[test]
    fn sitting_up_after_moving_about_puts_the_floor_back() {
        let rt = Fake::new(Affine3A::IDENTITY);
        let mut s = settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        e.tick(&rt, &mut s, &lie_toggle(lying(0.0, 0.0)));
        // Turn, drag, raise while lying; then sit up and level.
        let hand = |y: f32, held| {
            let mut f = lying(0.1, 0.0);
            f.hands[1] = Some(at(0.2, y, 0.1));
            f.grab[1] = held;
            f
        };
        let turn = Frame {
            snap: 1,
            ..lying(0.1, 0.0)
        };
        e.tick(&rt, &mut s, &turn);
        let h = rt.standing(turn.hmd.unwrap());
        assert!(
            (h.matrix3.y_axis - glam::Vec3A::Y).length() < 1e-3,
            "upright"
        );
        e.tick(&rt, &mut s, &hand(0.5, true));
        let held = rt.standing(at(0.2, 0.5, 0.1)).translation;
        e.tick(&rt, &mut s, &hand(0.9, true));
        let now = rt.standing(at(0.2, 0.9, 0.1)).translation;
        assert!((held - now).length() < 1e-3, "the drag follows the hand");
        let climb = Frame {
            lift: 1.0,
            ..lying(0.25, 0.0)
        };
        e.tick(&rt, &mut s, &climb);
        // The height toggle (also one from before) leaves nothing behind.
        for now in [0.26, 0.27] {
            let f = Frame {
                height_toggle: true,
                ..lying(now, 0.0)
            };
            e.tick(&rt, &mut s, &f);
        }
        let up = frame(0.3); // head at 1.7 m
        let there = rt.standing(up.hmd.unwrap()).translation;
        e.tick(&rt, &mut s, &lie_toggle(up.clone()));
        let h = rt.standing(up.hmd.unwrap()).translation;
        assert!((h.y - 1.7).abs() < 1e-3, "floor back: {h}");
        assert!((h.x - there.x).abs() < 1e-3 && (h.z - there.z).abs() < 1e-3);
        assert!((e.offset.yaw - 45f32.to_radians()).abs() < 1e-3);
    }

    #[test]
    fn standing_up_there_is_nothing_to_tilt() {
        let rt = Fake::new(base());
        let mut s = settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        let f = Frame {
            hmd: Some(base() * at(0.0, 1.7, 0.0)),
            ..frame(0.0)
        };
        e.tick(&rt, &mut s, &lie_toggle(f));
        assert!(e.offset.is_zero());
    }

    #[test]
    fn a_frame_copying_a_tilted_preview_is_not_a_recenter() {
        let rt = Fake::new(Affine3A::IDENTITY);
        let mut s = settings();
        s.recenter.offsets = OnRecenter::Keep;
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        let fr = |f: Frame| Frame {
            self_recentering: true,
            ..f
        };
        e.tick(&rt, &mut s, &fr(lie_toggle(lying(0.0, 0.0))));
        let tilted = e.offset;
        // SteamVR keeps the position and some yaw, no tilt.
        let z = rt.working.borrow().0;
        let flat = Affine3A::from_rotation_translation(Quat::IDENTITY, z.translation.into());
        *rt.live.borrow_mut() = (flat, flat);
        let reset = Frame {
            zero_pose_reset: true,
            ..lying(0.1, 0.0)
        };
        e.tick(&rt, &mut s, &fr(reset));
        e.tick(&rt, &mut s, &fr(lying(9.0, 0.0)));
        e.tick(&rt, &mut s, &fr(lying(9.1, 0.0)));
        assert_eq!(e.offset, tilted);
        assert!(rt.standing(lying(0.0, 0.0).hmd.unwrap()).translation.y > 1.59);
    }

    #[test]
    fn lift_buttons_move_you_at_the_set_speed() {
        let rt = Fake::new(base());
        let mut s = settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        for k in 0..=20 {
            let lift = 1.0;
            let f = Frame {
                lift,
                ..frame(k as f64 * 0.05)
            };
            e.tick(&rt, &mut s, &f);
        }
        assert!((e.offset.pos[1] + 0.5).abs() < 1e-3, "{:?}", e.offset);
    }

    #[test]
    fn the_dashboard_freezes_movement() {
        let rt = Fake::new(base());
        let mut s = settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        e.tick(
            &rt,
            &mut s,
            &Frame {
                dashboard_open: true,
                ..grab_frame(0.0, at(0.0, 1.0, 0.0), true)
            },
        );
        e.tick(
            &rt,
            &mut s,
            &Frame {
                dashboard_open: true,
                ..grab_frame(0.1, at(0.0, 1.0, 1.0), true)
            },
        );
        assert!(e.offset.is_zero());
    }

    #[test]
    fn the_paused_offset_is_published_on_preview_only_headsets() {
        let rt = Fake::new(base());
        let mut s = settings();
        let off = Offset {
            pos: [-1.0, -0.3, -0.6],
            yaw: 0.5,
            ..Offset::ZERO
        };
        let mut e = Engine::new(&rt, off, None);
        let open = |now| Frame {
            dashboard_open: true,
            self_recentering: true,
            ..frame(now)
        };
        let closed = |now| Frame {
            self_recentering: true,
            ..frame(now)
        };
        e.tick(&rt, &mut s, &closed(0.0));
        assert_eq!(e.pause_correction(), None);
        e.tick(&rt, &mut s, &open(1.0));
        let d = e
            .pause_correction()
            .expect("withheld while the dashboard is open");
        assert!(!*rt.preview.borrow());
        assert!(d.affine().abs_diff_eq(off.affine(), 1e-5));
        e.tick(&rt, &mut s, &closed(2.0));
        assert_eq!(e.pause_correction(), None);
        assert!(*rt.preview.borrow());
        // No offset: nothing to correct.
        e.offset = Offset::ZERO;
        e.tick(&rt, &mut s, &open(3.0));
        assert_eq!(e.pause_correction(), None);
    }

    #[test]
    fn nothing_is_published_where_saves_work() {
        let rt = Fake::new(base());
        let mut s = settings();
        let off = Offset {
            pos: [1.0, 0.0, 0.0],
            yaw: 0.0,
            ..Offset::ZERO
        };
        let mut e = Engine::new(&rt, off, None);
        for k in 0..20 {
            e.tick(
                &rt,
                &mut s,
                &Frame {
                    dashboard_open: k % 2 == 1,
                    ..frame(k as f64)
                },
            );
            assert_eq!(e.pause_correction(), None);
        }
    }

    #[test]
    fn fix_floor_moves_the_room_floor_to_the_controller() {
        let rt = Fake::new(base());
        let mut s = settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        e.fix_floor();
        // Index controller lying face up, its origin 8 cm up: the floor is
        // 8 - 2.85 = 5.15 cm higher than SteamVR thinks.
        let mut f = frame(0.0);
        f.hands = [Some(at(0.0, 0.08, 0.0)), Some(at(0.3, 1.0, 0.0))];
        f.pads = [Pad::Knuckles, Pad::Knuckles];
        for k in 0..FLOOR_SAMPLES {
            f.now = k as f64 * 0.011;
            e.tick(&rt, &mut s, &f);
        }
        assert!(!e.measuring_floor());
        assert_eq!(*rt.commits.borrow(), 1);
        let dy = s.floor.last_fix.unwrap();
        assert!((dy - 0.0515).abs() < 1e-4, "{dy}");
        // A controller lying there now reads 2.85 cm (its rest height).
        assert!((rt.standing(at(0.0, 0.08, 0.0)).translation.y - 0.0285).abs() < 1e-4);
        // A second fix, then Undo: back to the room setup from before both.
        e.fix_floor();
        for k in 0..FLOOR_SAMPLES {
            f.now = 1.0 + k as f64 * 0.011;
            e.tick(&rt, &mut s, &f);
        }
        e.undo_floor(&rt, &mut s);
        assert!(rt.live.borrow().0.abs_diff_eq(base(), 1e-6));
        assert!(s.floor.original.is_none() && s.floor.last_fix.is_none());
    }

    #[test]
    fn shutdown_gives_steamvr_its_room_back() {
        let rt = Fake::new(base());
        let mut s = settings();
        let mut e = Engine::new(
            &rt,
            Offset {
                pos: [2.0, 0.0, 0.0],
                yaw: 0.0,
                ..Offset::ZERO
            },
            None,
        );
        e.tick(&rt, &mut s, &frame(0.0));
        e.shutdown(&rt);
        assert!(!*rt.preview.borrow());
        assert!(rt.working.borrow().0.abs_diff_eq(base(), 1e-6));
        assert_eq!(*rt.commits.borrow(), 0);
    }
    /// Tester (Steam Frame): after a move, the dashboard opened in the
    /// wrong place and couldn't be clicked: SteamVR places it from the
    /// saved room setup, not the preview. Once still, the move is saved.
    #[test]
    fn a_settled_move_is_saved_without_a_jump() {
        let rt = Fake::new(base());
        let mut s = settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        e.tick(&rt, &mut s, &grab_frame(0.0, at(0.0, 1.0, -0.4), true));
        e.tick(&rt, &mut s, &grab_frame(0.05, at(0.0, 1.0, 0.1), true));
        e.tick(&rt, &mut s, &grab_frame(0.1, at(0.0, 1.0, 0.1), false));
        assert_eq!(*rt.commits.borrow(), 0, "not saved the moment you let go");
        let probe = at(0.3, 1.2, 0.7);
        let seen = rt.standing(probe);
        e.tick(&rt, &mut s, &frame(0.5));
        assert_eq!(*rt.commits.borrow(), 1);
        assert!(
            !*rt.preview.borrow(),
            "the saved room is what SteamVR shows"
        );
        let want = space::zero_poses(&base(), &base(), &e.offset).0;
        assert!(rt.live.borrow().0.abs_diff_eq(want, 1e-5));
        assert!(rt.standing(probe).abs_diff_eq(seen, 1e-5), "no jump");
        assert!(s.offsets.room.is_some(), "remembered in case of a crash");
        // Staying still doesn't write again.
        e.tick(&rt, &mut s, &frame(1.0));
        assert_eq!(*rt.commits.borrow(), 1);
        // A new grab carries on from the saved room, no jump.
        let h = at(0.0, 1.0, 0.0);
        e.tick(&rt, &mut s, &grab_frame(1.1, h, true));
        assert!(rt.standing(probe).abs_diff_eq(seen, 1e-5));
    }

    #[test]
    fn shutdown_puts_the_room_back_after_a_save() {
        let rt = Fake::new(base());
        let mut s = settings();
        let off = Offset {
            pos: [1.5, 0.0, 0.0],
            yaw: 0.3,
            ..Offset::ZERO
        };
        let mut e = Engine::new(&rt, off, None);
        e.tick(&rt, &mut s, &frame(0.0));
        e.tick(&rt, &mut s, &frame(0.5));
        assert_eq!(*rt.commits.borrow(), 1);
        e.shutdown(&rt);
        assert!(rt.live.borrow().0.abs_diff_eq(base(), 1e-6));
        assert!(!*rt.preview.borrow());
        assert!(e.room().is_none());
    }

    #[test]
    fn a_crashed_runs_moved_room_is_put_back() {
        let moved = base() * Affine3A::from_translation(Vec3::new(3.0, 0.0, 0.0));
        let rt = Fake::new(moved);
        let left_over = Room {
            standing: space::to_m34(&base()),
            seated: space::to_m34(&base()),
        };
        let e = Engine::new(&rt, Offset::ZERO, Some(left_over));
        assert!(rt.live.borrow().0.abs_diff_eq(base(), 1e-5));
        assert!(rt.working.borrow().0.abs_diff_eq(base(), 1e-5));
        assert!(e.status.ready);
    }

    #[test]
    fn resetting_a_saved_offset_goes_straight_back() {
        let rt = Fake::new(base());
        let mut s = settings();
        let off = Offset {
            pos: [0.0, 0.0, 2.0],
            yaw: 0.0,
            ..Offset::ZERO
        };
        let mut e = Engine::new(&rt, off, None);
        e.tick(&rt, &mut s, &frame(0.0));
        e.tick(&rt, &mut s, &frame(0.5));
        let probe = at(0.0, 1.0, 0.0);
        e.tick(
            &rt,
            &mut s,
            &Frame {
                reset_pressed: true,
                ..frame(0.6)
            },
        );
        // At once (preview of the plain room), saved shortly after.
        assert!(rt
            .standing(probe)
            .abs_diff_eq(base().inverse() * probe, 1e-5));
        e.tick(&rt, &mut s, &frame(1.0));
        assert!(rt.live.borrow().0.abs_diff_eq(base(), 1e-6));
        assert!(!*rt.preview.borrow());
        assert!(s.offsets.room.is_none());
    }
    /// Steam Frame: zero-pose events kept arriving every 1.5 s from our
    /// own preview/save. They must not move the base (or the saved
    /// offset would be applied twice) nor clear the offset.
    #[test]
    fn our_own_zero_pose_echo_changes_nothing() {
        for mode in [OnRecenter::Keep, OnRecenter::Reset] {
            let rt = Fake::new(base());
            let mut s = settings();
            s.recenter.offsets = mode;
            let off = Offset {
                pos: [0.0, -0.2, 0.5],
                yaw: 0.0,
                ..Offset::ZERO
            };
            let mut e = Engine::new(&rt, off, None);
            e.tick(&rt, &mut s, &frame(0.0));
            e.tick(&rt, &mut s, &frame(0.5));
            let saved = rt.live.borrow().0;
            let echo = |now| Frame {
                zero_pose_reset: true,
                ..frame(now)
            };
            e.tick(&rt, &mut s, &echo(0.6));
            for k in 0..30 {
                e.tick(&rt, &mut s, &frame(0.7 + k as f64 * 0.1));
            }
            assert_eq!(e.offset, off, "{mode:?}");
            assert!(rt.live.borrow().0.abs_diff_eq(saved, 1e-5), "{mode:?}");
            assert!(!*rt.preview.borrow(), "{mode:?}");
        }
    }

    /// A Steam Frame streamed through Steam Link resets the zero pose in its
    /// fallback universe when it loses its room map. With "reset offset on
    /// recenter" chosen, a real recenter clears the offset, but that one
    /// must not.
    #[test]
    fn a_reset_in_steam_links_fallback_universe_keeps_the_offset() {
        for fallback in [true, false] {
            let rt = Fake::new(base());
            let mut s = settings();
            s.recenter.offsets = OnRecenter::Reset;
            let off = Offset {
                pos: [0.4, 0.0, -0.3],
                yaw: 0.2,
                ..Offset::ZERO
            };
            let mut e = Engine::new(&rt, off, None);
            e.tick(&rt, &mut s, &frame(0.0));
            e.tick(&rt, &mut s, &frame(0.5));
            // SteamVR moves its room (what a recenter does).
            let moved = Affine3A::from_translation(Vec3::new(-1.0, 0.0, 0.0));
            *rt.live.borrow_mut() = (moved, moved);
            e.tick(
                &rt,
                &mut s,
                &Frame {
                    zero_pose_reset: true,
                    fallback_universe: fallback,
                    ..frame(0.6)
                },
            );
            if fallback {
                assert_eq!(e.offset, off, "fallback-universe reset cleared the offset");
            } else {
                assert!(e.offset.is_zero(), "a real recenter keeps clearing it");
            }
        }
    }

    /// A headset that nudges the saved room (offset and all) while it
    /// relocalises. The offset must stay the same size, not pile up.
    #[test]
    fn relocalising_keeps_a_saved_offset_the_same() {
        let rt = Fake::new(base());
        let mut s = settings();
        s.recenter.offsets = OnRecenter::Keep;
        let off = Offset {
            pos: [0.5, -0.2, -0.7],
            yaw: 0.3,
            ..Offset::ZERO
        };
        let mut e = Engine::new(&rt, off, None);
        let f = frame;
        e.tick(&rt, &mut s, &f(0.0));
        e.tick(&rt, &mut s, &f(0.5));
        assert_eq!(*rt.commits.borrow(), 1);
        let probe = at(0.2, 1.0, 0.3);
        let nudge = Affine3A::from_rotation_translation(
            Quat::from_rotation_y(0.01),
            Vec3::new(0.003, 0.0, -0.002),
        );
        let mut t = 1.0;
        for _ in 0..5 {
            {
                let mut l = rt.live.borrow_mut();
                *l = (nudge * l.0, nudge * l.1);
            }
            let want = rt.live.borrow().0;
            e.tick(
                &rt,
                &mut s,
                &Frame {
                    zero_pose_reset: true,
                    ..f(t)
                },
            );
            for k in 1..20 {
                e.tick(&rt, &mut s, &f(t + k as f64 * 0.1));
            }
            t += 2.0;
            assert_eq!(e.offset, off);
            assert!(
                rt.live.borrow().0.abs_diff_eq(want, 1e-4),
                "the nudged room stays as SteamVR set it"
            );
            assert!(!*rt.preview.borrow());
        }
        assert_eq!(*rt.commits.borrow(), 1, "no re-saving");
        let _ = probe;
        assert!(e.twist.turns().abs() < 0.05, "nudges aren't turns");
    }

    /// Steam Frame: a save is put straight back by the headset. Then
    /// moves stay a preview, and the dashboard sees the plain room.
    #[test]
    fn a_headset_that_undoes_saves_gets_previews() {
        let rt = Fake::new(base());
        *rt.undo_saves.borrow_mut() = true;
        let mut s = settings();
        s.recenter.offsets = OnRecenter::Keep;
        let off = Offset {
            pos: [0.4, -0.8, -1.0],
            yaw: 0.0,
            ..Offset::ZERO
        };
        let mut e = Engine::new(&rt, off, None);
        e.tick(&rt, &mut s, &frame(0.0));
        e.tick(&rt, &mut s, &frame(0.5));
        // The save "worked", the headset put its room back and said so.
        e.tick(
            &rt,
            &mut s,
            &Frame {
                zero_pose_reset: true,
                ..frame(0.51)
            },
        );
        for k in 0..30 {
            e.tick(&rt, &mut s, &frame(0.6 + k as f64 * 0.1));
        }
        let probe = at(0.0, 1.0, 0.0);
        let want = space::zero_poses(&base(), &base(), &off).0.inverse() * probe;
        assert_eq!(e.offset, off, "never back to the floor");
        assert!(*rt.preview.borrow());
        assert!(rt.standing(probe).abs_diff_eq(want, 1e-4));
        let saves = *rt.commits.borrow();
        for k in 0..30 {
            e.tick(&rt, &mut s, &frame(4.0 + k as f64 * 0.1));
        }
        assert_eq!(*rt.commits.borrow(), saves, "stops trying");
        // The dashboard opens: the plain room, so it lands in reach.
        assert!(e.preview_only());
        e.tick(
            &rt,
            &mut s,
            &Frame {
                dashboard_open: true,
                ..frame(8.0)
            },
        );
        assert!(!*rt.preview.borrow());
        e.tick(&rt, &mut s, &frame(9.0));
        assert!(*rt.preview.borrow(), "back when it closes");
        assert!(rt.standing(probe).abs_diff_eq(want, 1e-4));
    }

    #[test]
    fn the_steam_frame_never_saves() {
        let rt = Fake::new(base());
        let mut s = settings();
        let off = Offset {
            pos: [0.0, -0.5, 0.0],
            yaw: 0.0,
            ..Offset::ZERO
        };
        let mut e = Engine::new(&rt, off, None);
        for k in 0..20 {
            e.tick(
                &rt,
                &mut s,
                &Frame {
                    self_recentering: true,
                    ..frame(k as f64 * 0.1)
                },
            );
        }
        assert_eq!(*rt.commits.borrow(), 0);
        assert!(*rt.preview.borrow());
        assert!(s.offsets.room.is_none());
    }

    /// Steam Frame, seen in the log: with the dashboard about, SteamVR's
    /// room flips between the base and base + our offset by itself. Not
    /// a recenter: the offset must not double.
    #[test]
    fn steamvr_adopting_our_preview_is_not_a_recenter() {
        let rt = Fake::new(base());
        let mut s = settings();
        let off = Offset {
            pos: [0.2, -0.3, -1.0],
            yaw: 0.0,
            ..Offset::ZERO
        };
        let mut e = Engine::new(&rt, off, None);
        let f = |now| Frame {
            self_recentering: true,
            ..frame(now)
        };
        e.tick(&rt, &mut s, &f(0.0));
        let probe = at(0.0, 1.0, 0.0);
        let want = space::zero_poses(&base(), &base(), &off).0.inverse() * probe;
        let adopted = space::zero_poses(&base(), &base(), &off);
        let mut t = 0.1;
        for live in [adopted, (base(), base()), adopted, (base(), base())] {
            *rt.live.borrow_mut() = live;
            e.tick(
                &rt,
                &mut s,
                &Frame {
                    zero_pose_reset: true,
                    ..f(t)
                },
            );
            for k in 1..20 {
                e.tick(&rt, &mut s, &f(t + k as f64 * 0.1));
                assert!(*rt.preview.borrow(), "never dropped");
                assert!(rt.standing(probe).abs_diff_eq(want, 1e-4), "never doubled");
            }
            t += 2.0;
        }
        assert_eq!(e.offset, off);
    }

    /// Steam Frame (tester, drifted 2.4 m): it copied a preview from
    /// earlier in a drag into its room setup. Still ours: the base stays.
    #[test]
    fn an_older_preview_turning_up_in_steamvr_is_ours() {
        let rt = Fake::new(base());
        let mut s = settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        let f = |now| Frame {
            self_recentering: true,
            ..frame(now)
        };
        e.tick(&rt, &mut s, &f(0.0));
        // Drag 1 m back over half a second.
        for k in 0..=50 {
            let mut fr = grab_frame(
                0.01 + k as f64 * 0.01,
                at(0.0, 1.0, -0.5 + 0.02 * k as f32),
                true,
            );
            fr.self_recentering = true;
            e.tick(&rt, &mut s, &fr);
        }
        let mut fr = grab_frame(0.6, at(0.0, 1.0, 0.5), false);
        fr.self_recentering = true;
        e.tick(&rt, &mut s, &fr);
        let off = e.offset;
        // The Frame copies the preview from halfway through the drag.
        let halfway = Offset {
            pos: [off.pos[0], off.pos[1], off.pos[2] / 2.0],
            yaw: 0.0,
            ..Offset::ZERO
        };
        let probe = at(0.0, 1.0, 0.0);
        let want = space::zero_poses(&base(), &base(), &off).0.inverse() * probe;
        // Halfway through the drag the offset was 25 steps of 2 cm.
        let mid = space::zero_poses(&base(), &base(), &halfway);
        *rt.live.borrow_mut() = mid;
        e.tick(
            &rt,
            &mut s,
            &Frame {
                zero_pose_reset: true,
                ..f(0.7)
            },
        );
        for k in 1..30 {
            e.tick(&rt, &mut s, &f(0.7 + k as f64 * 0.1));
        }
        assert_eq!(e.offset, off);
        assert!(rt.standing(probe).abs_diff_eq(want, 1e-3), "no drift");
    }

    /// The Frame undoes room-setup writes: Fix floor goes into the offset
    /// there, and Undo takes it back out.
    #[test]
    fn fix_floor_on_the_steam_frame_goes_into_the_offset() {
        let rt = Fake::new(base());
        *rt.undo_saves.borrow_mut() = true;
        let mut s = settings();
        let start = Offset {
            pos: [0.4, -0.3, 0.0],
            yaw: 0.5,
            ..Offset::ZERO
        };
        let mut e = Engine::new(&rt, start, None);
        let mut f = frame(0.0);
        f.self_recentering = true;
        e.tick(&rt, &mut s, &f);
        // An Index controller lying face up, its origin 8 cm up in the
        // room: the floor is 5.15 cm off (as in the test above).
        let probe = at(0.0, 0.08, 0.0);
        let before = rt.standing(probe).translation.y;
        e.fix_floor();
        f.hands = [Some(probe), Some(at(0.3, 1.0, 0.0))];
        f.pads = [Pad::Knuckles, Pad::Knuckles];
        for k in 0..FLOOR_SAMPLES {
            f.now = 0.1 + k as f64 * 0.011;
            e.tick(&rt, &mut s, &f);
        }
        assert!(!e.measuring_floor());
        assert_eq!(*rt.commits.borrow(), 0, "nothing written to the room setup");
        let moved = before - rt.standing(probe).translation.y;
        assert!(
            (moved - 0.0515).abs() < 1e-3,
            "the floor came up 5.15 cm: {moved}"
        );
        e.undo_floor(&rt, &mut s);
        assert!((e.offset.pos[1] - start.pos[1]).abs() < 1e-5);
        assert!(s.floor.last_fix.is_none());
    }

    fn on_frame(now: f64) -> Frame {
        Frame {
            self_recentering: true,
            ..frame(now)
        }
    }

    fn custom_settings() -> Settings {
        let mut s = settings();
        s.boundary.custom_area = true;
        s.boundary.size_x_m = 12.0;
        s.boundary.size_z_m = 8.0;
        s
    }

    fn has_custom(rt: &Fake) -> bool {
        let b = rt.bounds.borrow();
        b.len() == 4
            && *rt.area.borrow() == Some((12.0, 8.0))
            && b.iter().all(|q| {
                q.iter()
                    .all(|c| c[0].abs() <= 6.0 + 1e-4 && c[2].abs() <= 4.0 + 1e-4)
            })
            && b.iter().flatten().any(|c| (c[1] - 2.4).abs() < 1e-4)
    }

    #[test]
    fn a_custom_area_shows_even_with_a_zero_offset() {
        let rt = Fake::new(base());
        let mut s = custom_settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        for k in 0..3 {
            e.tick(&rt, &mut s, &on_frame(k as f64 * 0.1));
        }
        assert!(e.preview_only());
        assert!(*rt.preview.borrow() && has_custom(&rt));
        assert!(rt.working.borrow().0.abs_diff_eq(base(), 1e-5));
        assert_eq!(*rt.commits.borrow(), 0, "never saved");
    }

    #[test]
    fn dragging_and_turning_keep_the_custom_area() {
        let rt = Fake::new(base());
        let mut s = custom_settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        e.tick(&rt, &mut s, &on_frame(0.0));
        let hand = |x: f32, held: bool, now: f64| Frame {
            self_recentering: true,
            ..grab_frame(now, at(x, 1.0, 0.0), held)
        };
        e.tick(&rt, &mut s, &hand(0.0, true, 0.1));
        e.tick(&rt, &mut s, &hand(0.5, true, 0.2));
        assert!(!e.offset.is_zero());
        assert!(has_custom(&rt));
        assert!(!rt.working.borrow().0.abs_diff_eq(base(), 1e-3), "moved");
        e.tick(
            &rt,
            &mut s,
            &Frame {
                snap: 1,
                ..on_frame(0.3)
            },
        );
        for k in 0..20 {
            e.tick(&rt, &mut s, &on_frame(0.4 + k as f64 * 0.1));
        }
        assert!(has_custom(&rt) && *rt.preview.borrow());
        // Back to zero: the area stays, the plain room is shown.
        e.reset_offset();
        e.tick(&rt, &mut s, &on_frame(3.0));
        assert!(e.offset.is_zero() && has_custom(&rt) && *rt.preview.borrow());
        assert!(rt.working.borrow().0.abs_diff_eq(base(), 1e-5));
    }

    #[test]
    fn the_custom_area_stays_up_with_the_dashboard_open() {
        let rt = Fake::new(base());
        let mut s = custom_settings();
        let off = Offset {
            pos: [0.4, 0.0, -1.0],
            yaw: 0.0,
            ..Offset::ZERO
        };
        let mut e = Engine::new(&rt, off, None);
        for k in 0..3 {
            e.tick(&rt, &mut s, &on_frame(k as f64 * 0.1));
        }
        e.tick(
            &rt,
            &mut s,
            &Frame {
                dashboard_open: true,
                ..on_frame(0.5)
            },
        );
        // The offset pauses (dashboard in reach), the big area stays.
        assert!(*rt.preview.borrow() && has_custom(&rt));
        assert!(rt.working.borrow().0.abs_diff_eq(base(), 1e-5));
        e.tick(&rt, &mut s, &on_frame(0.6));
        assert!(has_custom(&rt));
        assert!(!rt.working.borrow().0.abs_diff_eq(base(), 1e-3));
    }

    #[test]
    fn turning_the_custom_area_off_restores_the_room() {
        let rt = Fake::new(base());
        let mut s = custom_settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        e.tick(&rt, &mut s, &on_frame(0.0));
        assert!(has_custom(&rt));
        s.boundary.custom_area = false;
        e.tick(&rt, &mut s, &on_frame(0.1));
        assert!(!*rt.preview.borrow());
        assert!(rt.bounds.borrow().is_empty());
        // With an offset showing, the bounds go but the move stays.
        let off = Offset {
            pos: [0.4, 0.0, -1.0],
            yaw: 0.0,
            ..Offset::ZERO
        };
        let rt = Fake::new(base());
        s.boundary.custom_area = true;
        let mut e = Engine::new(&rt, off, None);
        e.tick(&rt, &mut s, &on_frame(0.0));
        assert!(has_custom(&rt));
        s.boundary.custom_area = false;
        e.tick(&rt, &mut s, &on_frame(0.1));
        assert!(*rt.preview.borrow() && rt.bounds.borrow().is_empty());
        assert!(!rt.working.borrow().0.abs_diff_eq(base(), 1e-3));
    }

    #[test]
    fn a_reverted_custom_area_comes_back_within_two_seconds() {
        let rt = Fake::new(base());
        let mut s = custom_settings();
        let off = Offset {
            pos: [0.4, 0.0, -1.0],
            yaw: 0.0,
            ..Offset::ZERO
        };
        let mut e = Engine::new(&rt, off, None);
        e.tick(&rt, &mut s, &on_frame(0.0));
        let moved = *rt.working.borrow();
        // Another app (SpaceSync) reverts the working copy.
        rt.revert();
        let mut back = None;
        for k in 1..=25 {
            e.tick(&rt, &mut s, &on_frame(k as f64 * 0.1));
            if has_custom(&rt) {
                back = Some(k as f64 * 0.1);
                break;
            }
        }
        assert!(back.is_some_and(|t| t <= 2.0), "{back:?}");
        assert!(rt.working.borrow().0.abs_diff_eq(moved.0, 1e-5));
        assert!(*rt.preview.borrow());
        assert_eq!(*rt.commits.borrow(), 0);
    }

    #[test]
    fn without_a_room_the_custom_area_is_put_once_not_every_check() {
        let rt = Fake::new(base());
        *rt.no_room.borrow_mut() = true;
        let mut s = custom_settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        for k in 0..100 {
            e.tick(&rt, &mut s, &on_frame(k as f64 * 0.1));
        }
        // Ten seconds: put once, never "reverted" (it can't be read back).
        assert_eq!(*rt.bound_sets.borrow(), 1);
        assert!(*rt.preview.borrow());
    }

    #[test]
    fn the_custom_area_is_never_applied_where_saves_work() {
        let rt = Fake::new(base());
        let mut s = custom_settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        for k in 0..40 {
            e.tick(&rt, &mut s, &frame(k as f64 * 0.1));
        }
        assert!(!e.preview_only());
        assert!(rt.bounds.borrow().is_empty() && !*rt.preview.borrow());
    }

    #[test]
    fn a_room_setup_in_progress_is_left_alone() {
        let rt = Fake::new(base());
        let mut s = custom_settings();
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        e.tick(&rt, &mut s, &on_frame(0.0));
        e.tick(
            &rt,
            &mut s,
            &Frame {
                room_setup_started: true,
                ..on_frame(0.1)
            },
        );
        for k in 0..40 {
            e.tick(&rt, &mut s, &on_frame(0.2 + k as f64 * 0.1));
        }
        assert!(rt.bounds.borrow().is_empty() && !*rt.preview.borrow());
    }

    #[test]
    fn smooth_turn_turns_at_the_set_speed() {
        let rt = Fake::new(base());
        let mut s = settings();
        s.turn.smooth_dps = 90.0;
        let mut e = Engine::new(&rt, Offset::ZERO, None);
        e.tick(&rt, &mut s, &frame(0.0));
        for k in 1..=100 {
            e.tick(
                &rt,
                &mut s,
                &Frame {
                    smooth: 1.0,
                    ..frame(k as f64 * 0.01)
                },
            );
        }
        // One second at 90°/s.
        let deg = e.offset.yaw.to_degrees();
        assert!((deg - 90.0).abs() < 1.0, "{deg}");
    }
}
