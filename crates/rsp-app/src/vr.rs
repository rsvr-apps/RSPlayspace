//! The VR loop: one engine tick per compositor frame, plus our tab in
//! the SteamVR dashboard (drawn only while it's open and changing).

use crate::control::Control;
use crate::gpu::{Gpu, Panel};
use crate::session::{common, Done, End, Session};
use crate::shared::{Shared, Snap};
use crate::ui::{Action, Page, View};
use crate::update;
use anyhow::{Context, Result};
use glam::Affine3A;
use rsp_core::boundary::{self, Key};
use rsp_core::engine::{Engine, Frame, Pad, Runtime};
use rsp_core::pause;
use rsp_core::settings::{Profile, Settings};
use rsp_core::space::{from_m34, to_m34};
use rsp_openvr::chaperone::Universe;
use rsp_openvr::{Chaperone, ChaperoneSetup, ConfigFile, Hand, HmdMatrix34_t, OpenVr};
use std::path::Path;
use std::time::{Duration, Instant};
use tracing::{info, warn};

pub const APP_KEY: &str = "rsplayspace.overlay";
pub const DASH_KEY: &str = "rsplayspace.dashboard";
/// OpenVR Advanced Settings' SteamVR app key (Steam and GitHub builds).
const OVRAS_KEY: &str = "steam.overlay.1009850";

/// Dashboard texture: 1600 × 900 px at 1.5 px/pt = 1067 × 600 pt (16:9,
/// so store shots at 1920 × 1080 show the same layout).
pub const DASH_PX: [u32; 2] = [1600, 900];
const DASH_PPP: f32 = 1.5;

const MANIFEST: &[(&str, &str)] = &[
    ("actions.json", include_str!("../steamvr/actions.json")),
    (
        "bindings_knuckles.json",
        include_str!("../steamvr/bindings_knuckles.json"),
    ),
    (
        "bindings_oculus_touch.json",
        include_str!("../steamvr/bindings_oculus_touch.json"),
    ),
    (
        "bindings_vive_controller.json",
        include_str!("../steamvr/bindings_vive_controller.json"),
    ),
    (
        "bindings_holographic_controller.json",
        include_str!("../steamvr/bindings_holographic_controller.json"),
    ),
    (
        "bindings_frame_controller.json",
        include_str!("../steamvr/bindings_frame_controller.json"),
    ),
];
/// The dashboard tab's icon. The copy running on the headset itself (ARM
/// Linux: the Steam Frame) gets a headset badge: while you stream from a
/// PC its tab sits next to the PC's, and the name alone wasn't enough to
/// tell them apart (tester). Made by tools/make-headset-icon.py.
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const ICON: &[u8] = include_bytes!("../assets/icon-headset.png");
#[cfg(not(all(target_os = "linux", target_arch = "aarch64")))]
const ICON: &[u8] = include_bytes!("../assets/icon.png");

/// SteamVR's chaperone, as the engine sees it.
struct Steam<'a> {
    setup: ChaperoneSetup<'a>,
    chaperone: Chaperone<'a>,
    system: rsp_openvr::System<'a>,
    /// Logged once: running on "no room" (see `working_zero`).
    no_room: std::cell::Cell<bool>,
}

/// Two poses are the same within a millimetre / a milliradian.
fn same_pose(a: &HmdMatrix34_t, b: &HmdMatrix34_t) -> bool {
    a.m.iter()
        .flatten()
        .zip(b.m.iter().flatten())
        .all(|(x, y)| (x - y).abs() < 1e-3)
}

fn m(a: &Affine3A) -> HmdMatrix34_t {
    HmdMatrix34_t { m: to_m34(a) }
}

impl Runtime for Steam<'_> {
    fn live_seated(&self) -> Option<Affine3A> {
        // No room setup: the room is raw space and never moves.
        if self.no_room.get() {
            return Some(Affine3A::IDENTITY);
        }
        self.setup.live_seated_zero_pose().map(|p| from_m34(&p.m))
    }
    fn working_zero(&self) -> (Option<Affine3A>, Option<Affine3A>) {
        let r = |u| self.setup.working_zero_pose(u).map(|p| from_m34(&p.m));
        let (st, se) = (r(Universe::Standing), r(Universe::Seated));
        if st.is_some() {
            self.no_room.set(false);
            return (st, se);
        }
        // No room setup (owner: a Steam Frame streamed from the PC with
        // Index controllers and trackers, SteamVR's chaperone in error
        // 201): SteamVR gives no zero pose, and grabbing did nothing.
        // Standing space is then raw space (measured), so the zero pose
        // is the identity; checked against the headset's two poses, and
        // previews on top of it work.
        let standing = self.system.tracking(0.0).0;
        let raw = self.system.raw_poses(0.0).hmd;
        match (standing, raw) {
            (Some(s), Some(r)) if same_pose(&s, &r) => {
                if !self.no_room.replace(true) {
                    info!("SteamVR has no room setup: standing space is raw space, moving from there");
                }
                (Some(Affine3A::IDENTITY), Some(Affine3A::IDENTITY))
            }
            _ => (None, None),
        }
    }
    fn set_working_zero(&self, standing: &Affine3A, seated: &Affine3A) {
        self.setup
            .set_working_zero_pose(Universe::Seated, &m(seated));
        self.setup
            .set_working_zero_pose(Universe::Standing, &m(standing));
    }
    fn show_preview(&self, on: bool) {
        self.setup.show_preview(on);
    }
    fn revert(&self) {
        self.setup.revert();
    }
    fn commit_live(&self) -> bool {
        self.setup.commit(ConfigFile::Live)
    }
    fn live_bounds(&self) -> Vec<[[f32; 3]; 4]> {
        self.setup
            .live_bounds()
            .iter()
            .map(|q| q.vCorners.map(|c| c.v))
            .collect()
    }
    fn force_bounds(&self, on: bool) {
        self.chaperone.force_bounds_visible(on);
    }
    fn working_bounds(&self) -> Vec<[[f32; 3]; 4]> {
        self.setup
            .working_bounds()
            .iter()
            .map(|q| q.vCorners.map(|c| c.v))
            .collect()
    }
    fn set_working_bounds(&self, quads: &[[[f32; 3]; 4]]) {
        let q: Vec<_> = quads
            .iter()
            .map(|q| rsp_openvr::sys::HmdQuad_t {
                vCorners: q.map(|v| rsp_openvr::sys::HmdVector3_t { v }),
            })
            .collect();
        self.setup.set_working_bounds(&q);
    }
    fn working_play_area(&self) -> Option<(f32, f32)> {
        self.setup.working_play_area_size()
    }
    fn set_working_play_area(&self, x: f32, z: f32) {
        self.setup.set_working_play_area_size(x, z);
    }
}

/// The manifest's key for the program path on this OS. SteamVR on ARM
/// Linux (the Steam Frame) reads `binary_path_linux_arm`, not
/// `binary_path_linux` (seen in its runtime.vrmanifest); without it
/// SetApplicationAutoLaunch failed with 104, unknown application.
const BINARY_KEY: &str = if cfg!(windows) {
    "binary_path_windows"
} else if cfg!(target_arch = "aarch64") {
    "binary_path_linux_arm"
} else {
    "binary_path_linux"
};

/// The .vrmanifest document: `exe` goes under this OS's binary key.
fn manifest(exe: &Path, dir: &Path, actions: &Path) -> serde_json::Value {
    let mut app = serde_json::json!({
        "app_key": APP_KEY,
        "launch_type": "binary",
        "arguments": "",
        "is_dashboard_overlay": true,
        "image_path": dir.join("icon.png").to_string_lossy(),
        "action_manifest_path": actions.to_string_lossy(),
        "strings": { "en_us": {
            "name": "RSPlayspace",
            "description": "Move, turn and level your playspace"
        } }
    });
    app[BINARY_KEY] = serde_json::Value::from(exe.to_string_lossy().into_owned());
    serde_json::json!({ "source": "builtin", "applications": [app] })
}

/// The .vrmanifest that makes this a SteamVR overlay app, started with
/// SteamVR (auto-launch is on the first time; the user decides after).
fn register(vr: &OpenVr, dir: &Path, actions: &Path) {
    let Ok(exe) = update::current_exe() else {
        return warn!("can't find our own exe; no auto-launch");
    };
    let doc = manifest(&exe, dir, actions);
    let path = dir.join("rsplayspace.vrmanifest");
    if let Err(e) = write_if_changed(
        &path,
        serde_json::to_string_pretty(&doc)
            .unwrap_or_default()
            .as_bytes(),
    ) {
        return warn!("writing {}: {e}", path.display());
    }
    match vr.register_app(&path, APP_KEY) {
        Ok(r) => info!(
            "registered with SteamVR (auto-launch {})",
            if r.auto_launch { "on" } else { "off" }
        ),
        Err(e) => warn!("SteamVR registration failed: {e}"),
    }
}

fn write_files(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for (name, body) in MANIFEST {
        write_if_changed(&dir.join(name), body.as_bytes())?;
    }
    write_if_changed(&dir.join("icon.png"), ICON)
}

/// Write `body` to `path` only if it differs, through a temporary file
/// renamed into place. SteamVR reads these files (bindings, manifest) as
/// the app starts: rewriting them every start raced that read, SteamVR got
/// a half-written binding file ("Failed to read action binding config"),
/// never retried, and the grab button did nothing all session (tester,
/// streamed Steam Frame).
fn write_if_changed(path: &Path, body: &[u8]) -> std::io::Result<()> {
    if std::fs::read(path).is_ok_and(|old| old == body) {
        return Ok(());
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, path)
}

struct Actions {
    grab: rsp_openvr::Action,
    snap_l: rsp_openvr::Action,
    height: rsp_openvr::Action,
    lie: rsp_openvr::Action,
    up: rsp_openvr::Action,
    down: rsp_openvr::Action,
    snap_r: rsp_openvr::Action,
    smooth_l: rsp_openvr::Action,
    smooth_r: rsp_openvr::Action,
    reset: rsp_openvr::Action,
    autoturn: rsp_openvr::Action,
    /// Boundary warning buzz (vibration).
    haptic: rsp_openvr::Action,
}

/// Headsets that recenter on their own while you play (inside-out
/// tracking relocalising), so a recenter must not wipe the offset.
fn self_recentering(identity: &str) -> bool {
    identity.contains("frame")
}

/// SteamVR's settings, as the boundary options see them.
struct SteamSettings<'a>(rsp_openvr::VrSettings<'a>);

impl rsp_core::boundary::Store for SteamSettings<'_> {
    fn get(&self, k: &Key) -> Option<i32> {
        if k.is_bool {
            self.0.get_bool_or(k.section, k.name, k.default != 0).map(i32::from)
        } else {
            self.0.get_i32(k.section, k.name)
        }
    }
    fn set(&self, k: &Key, v: i32) -> bool {
        if k.is_bool {
            self.0.set_bool(k.section, k.name, v != 0)
        } else {
            self.0.set_i32(k.section, k.name, v)
        }
    }
    fn remove(&self, k: &Key) -> bool {
        self.0.remove_key(k.section, k.name)
    }
}

/// Is this headset streaming a PC's SteamVR? On a Steam Frame, Steam
/// Link runs as `vrlink` inside the headset's own SteamVR, which keeps
/// running (and so does this copy of RSPlayspace). Checked once a second.
struct StreamCheck {
    at: Option<Instant>,
    on: bool,
}

impl StreamCheck {
    fn new() -> Self {
        StreamCheck {
            at: None,
            on: false,
        }
    }

    fn check(&mut self) -> bool {
        if self
            .at
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            self.at = Some(Instant::now());
            let on = pc_stream_running();
            if on != self.on {
                tracing::info!("streaming from a PC: {on}");
            }
            self.on = on;
        }
        self.on
    }
}

#[cfg(target_os = "linux")]
fn pc_stream_running() -> bool {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return false;
    };
    dir.flatten().any(|p| {
        std::fs::read_to_string(p.path().join("comm")).is_ok_and(|c| is_stream_process(c.trim()))
    })
}

#[cfg(not(target_os = "linux"))]
fn pc_stream_running() -> bool {
    false
}

/// Steam Link's processes on a Steam Frame (`vrlink`, and its
/// `vrlinkrunthread` the kernel names after the thread).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn is_stream_process(comm: &str) -> bool {
    comm == "vrlink" || comm.starts_with("vrlinkrun")
}

/// The dashboard tab's name. The copy running on the headset itself
/// (ARM Linux: the Steam Frame) says so: while you stream from a PC, the
/// headset's own dashboard tabs show next to the PC's, and two plain
/// "RSPlayspace" tabs couldn't be told apart (tester).
const TAB_NAME: &str = if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    "RSPlayspace (headset)"
} else {
    "RSPlayspace"
};

/// A Steam Frame (its cameras option applies).
fn frame_hmd(identity: &str) -> bool {
    self_recentering(identity)
}

/// Headsets without a cable to twist: the Steam Frame, and PC VR
/// streamed to standalone headsets (Quest, Pico, Vive Focus).
fn wireless(identity: &str) -> bool {
    [
        "frame",
        "quest",
        "oculus",
        "meta",
        "pico",
        "focus",
        "vrlink",
        "virtual desktop",
        "alvr",
    ]
    .iter()
    .any(|w| identity.contains(w))
}

/// Serve SteamVR until it quits, or the process leaves.
pub fn run(ses: &mut Session, shared: &Shared, ctl: &Control) -> Result<End> {
    // Update checks run on their own thread; the loop only looks at what
    // they found, a few times a second. A newer version is installed in
    // the background (unless turned off) but never restarts us: that
    // would drop the offset for a moment. It starts next time, or on
    // Restart now.
    let Session {
        path: settings_path,
        s,
        note,
        updater,
    } = ses;
    let vr = OpenVr::init().context("starting OpenVR")?;
    let system = vr.system().context("IVRSystem")?;
    let overlay = vr.overlay().context("IVROverlay")?;
    let steam = Steam {
        setup: vr.chaperone_setup().context("IVRChaperoneSetup")?,
        chaperone: vr.chaperone().context("IVRChaperone")?,
        system: vr.system().context("IVRSystem")?,
        no_room: std::cell::Cell::new(false),
    };

    // Optional: without it the boundary options just do nothing.
    let vr_settings = vr.settings().map(SteamSettings).map_err(|e| {
        warn!("SteamVR settings unavailable, the boundary options won't work: {e}");
    });
    let mut boundary_seen = None;
    // Other overlays of ours learn here when the offset is paused for the
    // dashboard (see rsp_core::pause). A stale section from a crashed run
    // goes first.
    let mut pause_feed = pause::Feed::default();
    if let Ok(store) = &vr_settings {
        store.0.remove_section(pause::SECTION);
    }

    let dir = Settings::dir().join("steamvr");
    write_files(&dir).context("writing the SteamVR files")?;
    let actions_path = dir.join("actions.json");
    register(&vr, &dir, &actions_path);
    let input = vr
        .input(&actions_path, "/actions/main")
        .context("SteamVR Input")?;
    let a = |n: &str| input.action(&format!("/actions/main/in/{n}"));
    let act = Actions {
        grab: a("Grab")?,
        snap_l: a("SnapTurnLeft")?,
        height: a("HeightToggle")?,
        lie: a("LyingDown")?,
        up: a("MoveUp")?,
        down: a("MoveDown")?,
        snap_r: a("SnapTurnRight")?,
        smooth_l: a("SmoothTurnLeft")?,
        smooth_r: a("SmoothTurnRight")?,
        reset: a("ResetOffset")?,
        autoturn: a("AutoTurnToggle")?,
        haptic: input.action("/actions/main/out/Haptic")?,
    };

    let gpu = Gpu::for_steamvr(&vr)?;
    let mut panel = Panel::new(&gpu, DASH_PX, DASH_PPP, true)?;
    let (dash, thumb) = overlay
        .create_dashboard(DASH_KEY, TAB_NAME)
        .context("creating the dashboard tab")?;
    let pts = panel.points();
    overlay.set_width(dash, 2.4)?;
    overlay.set_mouse_input(dash, pts.x, pts.y)?;
    // SteamVR sometimes refuses the icon right after registering
    // (RequestFailed): a "?" in the dashboard. Retry for a while.
    let icon_path = dir.join("icon.png");
    let mut icon_tries = 0u32;
    let mut icon_ok = false;
    let mut icon_at = Instant::now();

    // Each headset has its own last offset (its own room).
    let was = s.offsets.headset.clone();
    let start_offset = s.offsets.start_for(&system.hmd_identity());
    if !was.is_empty() && was != s.offsets.headset {
        info!("headset changed ({was} -> {}): its own last offset {:?}", s.offsets.headset, start_offset.pos);
    }
    let mut engine = Engine::new(&steam, start_offset, s.offsets.room.take());
    // The cable is as twisted as when SteamVR last closed. This PC's own
    // file, not settings.toml (that one syncs with the Steam Frame).
    let twist_path = settings_path.with_file_name("cable-twist.txt");
    if let Ok(text) = std::fs::read_to_string(&twist_path) {
        if engine.twist.resume(&text) {
            info!("cable twist carried over: {:.1} turns", engine.twist.turns());
        }
    }
    let mut twist_saved = (engine.twist.total, Instant::now());
    let mut stream = StreamCheck::new();
    // Preferences shared with the other copy (Steam Frame <-> PC) while
    // the Frame streams this PC.
    let sync_role = rsp_core::sync::Role::this_build();
    let sync = rsp_core::sync::net::Service::start(
        std::sync::Arc::new(rsp_core::sync_schema::SettingsHub::new(
            &rsp_core::sync_schema::SCHEMA,
            &Settings::dir(),
        )),
        sync_role,
        is_stream_process,
    );
    let mut sync_at = Instant::now();
    let mut sync_line = String::new();
    if let Some(n) = note.take() {
        engine.status.note = n;
    }
    let ovras_settings = rsp_core::migrate::ovras_ini().is_some();
    let mut ovras_autolaunch = vr.app_autolaunch(OVRAS_KEY);
    if ovras_autolaunch == Some(true) {
        warn!("OpenVR Advanced Settings also starts with SteamVR; its playspace moves will fight ours");
    }
    let mut page = Page::default();
    let mut identity = system.hmd_identity();
    let mut pads = [Pad::Other; 2];
    let mut last_props = Instant::now() - Duration::from_secs(10);
    info!("headset: {identity}");

    let t0 = Instant::now();
    let mut last_frame = 0u64;
    let mut last_activity = i32::MIN;
    let mut dirty_ui = true;
    let mut next_ui: Option<Instant> = Some(Instant::now());
    let mut saved = s.clone();
    let mut save_at: Option<Instant> = None;
    let mut dashboard_open = overlay.is_dashboard_visible();
    let mut pending_ui: Vec<egui::Event> = Vec::new();
    let mut grab_diag = (0, false, false, false, false, false);
    // Laser wobble must not turn clicks into drags.
    let mut steady = crate::steady::Steady::default();
    let mut updater_at = Instant::now();
    let mut restart = false;
    let mut publish_at = Instant::now();

    // From here on it ends with SteamVR, whoever started it (owner: it
    // was still running after SteamVR had closed).
    shared.set_with_steamvr(true);
    let end = loop {
        if ctl.should_quit() {
            break End::Leave;
        }
        if !icon_ok && icon_tries < 30 && icon_at <= Instant::now() {
            icon_tries += 1;
            match overlay.set_from_file(thumb, &icon_path) {
                Ok(()) => icon_ok = true,
                Err(e) if icon_tries == 1 || icon_tries == 30 => warn!("dashboard icon: {e}"),
                Err(_) => {}
            }
            icon_at = Instant::now() + Duration::from_secs(2);
        }
        // ── Pace to the compositor: one tick per frame, or a few ticks a
        // second while nobody wears the headset (battery on a Steam Frame:
        // the full rate kept a core waking 90 times a second for nothing).
        let level = system.hmd_activity();
        if level != last_activity {
            info!(
                "headset activity level {level} ({})",
                if is_standby(level) {
                    "slowing down"
                } else {
                    "full rate"
                }
            );
            last_activity = level;
        }
        // Streaming from a PC: paused anyway (the PC's copy is in charge),
        // so the same slow tick: the Frame's battery runs the stream.
        // With the desktop window open, quick enough to follow it.
        let slow = is_standby(level) || stream.on;
        if slow && shared.window_open() {
            std::thread::sleep(WINDOW_TICK);
        } else if slow {
            std::thread::sleep(STANDBY_TICK);
        } else {
            wait_for_frame(&system, &mut last_frame);
        }

        let ev = system.poll_events();
        if ev.quit {
            info!("SteamVR is closing");
            break End::SteamVrQuit;
        }
        if let Some(open) = ev.dashboard {
            dashboard_open = open;
            dirty_ui = true;
        }
        if last_props.elapsed() > Duration::from_secs(2) {
            last_props = Instant::now();
            let id = system.hmd_identity();
            if id != identity {
                info!("headset: {id}");
                identity = id;
            }
            for (i, h) in [Hand::Left, Hand::Right].into_iter().enumerate() {
                pads[i] = system
                    .hand_index(h)
                    .and_then(|d| system.controller_type(d))
                    .map(|t| Pad::from_type(&t))
                    .unwrap_or_default();
            }
        }

        // Boundary options: at start, when changed, when the headset is
        // recognised (SteamVR may also have reset a value meanwhile).
        if let Ok(store) = &vr_settings {
            // Every option the user can change belongs in here: the "turn
            // off" switch was missing, so ticking it did nothing until a
            // restart (owner, Steam Frame).
            let b = &s.boundary;
            let want = (b.show, b.no_cameras, b.turned_off, frame_hmd(&identity));
            if boundary_seen != Some(want) {
                boundary_seen = Some(want);
                boundary::apply(store, &mut s.boundary, want.3);
                use rsp_core::boundary::{Store, ALPHA, DISABLE};
                info!(
                    "boundary: turned off {}, show {:?} -> SteamVR disableChaperone {:?}, opacity {:?}",
                    s.boundary.turned_off,
                    s.boundary.show,
                    store.get(&DISABLE),
                    store.get(&ALPHA)
                );
            }
        }

        let upd = input.update();
        // Diagnostics (tester: grab did nothing with Index controllers on
        // a Steam Frame): what SteamVR says about the grab action.
        {
            let d = |h| input.digital(act.grab, Some(h));
            let (l, r) = (d(Hand::Left), d(Hand::Right));
            let st = (upd, l.active, l.down, r.active, r.down, dashboard_open);
            if st != grab_diag {
                tracing::debug!(
                    "grab input: update {upd}, left active {} down {}, right active {} down {}, dashboard open {dashboard_open}",
                    l.active, l.down, r.active, r.down
                );
                grab_diag = st;
            }
        }
        let held = |h| input.digital(act.grab, Some(h)).held();
        let pressed = |x| input.digital(x, None).pressed();
        let poses = system.raw_poses(system.seconds_to_photons());
        let raw = |p: Option<HmdMatrix34_t>| p.map(|p| from_m34(&p.m));
        let smooth = input.digital(act.smooth_l, None).held() as i32 as f32
            - input.digital(act.smooth_r, None).held() as i32 as f32;
        let frame = Frame {
            now: t0.elapsed().as_secs_f64(),
            hmd: raw(poses.hmd),
            hands: poses.hands.map(raw),
            pads,
            grab: [held(Hand::Left), held(Hand::Right)],
            snap: pressed(act.snap_l) as i32 - pressed(act.snap_r) as i32,
            smooth,
            reset_pressed: pressed(act.reset),
            autoturn_toggle: pressed(act.autoturn),
            height_toggle: pressed(act.height),
            lie_toggle: pressed(act.lie),
            lift: input.digital(act.up, None).held() as i32 as f32
                - input.digital(act.down, None).held() as i32 as f32,
            zero_pose_reset: ev.zero_pose_reset,
            // Asked only when a reset arrives (an IPC call, not every frame).
            fallback_universe: ev.zero_pose_reset
                && system.hmd_universe() == Some(rsp_core::engine::STEAM_LINK_FALLBACK_UNIVERSE),
            room_setup_started: ev.room_setup_started,
            room_setup_committed: ev.room_setup_committed,
            streaming: stream.check(),
            dashboard_open,
            self_recentering: self_recentering(&identity),
            wireless: wireless(&identity),
        };
        let before = (engine.offset, engine.status.clone());
        engine.tick(&steam, s, &frame);
        for (i, h) in [Hand::Left, Hand::Right].into_iter().enumerate() {
            if engine.status.buzz[i] {
                input.haptic(act.haptic, h, 0.05, 0.7);
            }
        }
        if (engine.offset, engine.status.clone()) != before {
            dirty_ui = true;
        }
        if let Ok(store) = &vr_settings {
            for w in pause_feed.step(engine.pause_correction(), frame.now) {
                publish_pause(&store.0, w);
            }
        }
        if sync_at.elapsed() >= Duration::from_millis(250) {
            sync_at = Instant::now();
            sync.set_context(rsp_core::sync::net::Wants {
                enabled: s.sync.enabled,
                streaming: stream.on,
                frame_headset: frame_hmd(&identity),
            });
            // Takes the peer's changes into `s` (the engine reads it live)
            // and notices ours.
            if sync.hub().exchange(s) {
                dirty_ui = true;
            }
            let line = sync.status_line();
            if line != sync_line {
                sync_line = line;
                dirty_ui = true;
            }
        }
        if updater_at.elapsed() >= Duration::from_millis(250) {
            updater_at = Instant::now();
            dirty_ui |= updater.tick(&s.updates);
        }

        // ── Changes and buttons from the desktop window.
        let (edited, from_window) = shared.take(s);
        dirty_ui |= edited;
        let mut acts: Vec<(Action, bool)> = from_window.into_iter().map(|a| (a, true)).collect();

        // ── Dashboard tab: input, then draw if anything changed.
        for e in overlay.mouse_events(dash, pts.y) {
            use rsp_openvr::MouseKind as K;
            let pos = egui::pos2(e.x, e.y);
            match e.kind {
                K::Move => pending_ui.extend(steady.on_move(pos)),
                K::Down | K::Up => pending_ui.extend(steady.on_button(pos, e.kind == K::Down)),
                K::Leave => pending_ui.push(steady.on_leave()),
                K::Scroll(dx, dy) => {
                    pending_ui.push(egui::Event::Scroll(egui::vec2(dx, dy) * 40.0))
                }
                K::Enter => {}
            }
        }
        let shown = dashboard_open && overlay.is_active_dashboard(dash);
        let due = next_ui.is_some_and(|t| Instant::now() >= t);
        if shown && (dirty_ui || due || !pending_ui.is_empty()) {
            let raw_in = egui::RawInput {
                time: Some(frame.now),
                events: std::mem::take(&mut pending_ui),
                ..Default::default()
            };
            let view = View {
                status: &engine.status,
                offset: engine.offset,
                measuring_floor: engine.measuring_floor(),
                preview_only: engine.preview_only(),
                headset: &identity,
                self_recentering: frame.self_recentering,
                wireless: frame.wireless,
                steam_frame: frame.self_recentering,
                update: &updater.state,
                sync: &sync_line,
                ovras_settings,
                ovras_autolaunch,
                steamvr: true,
                dashboard_open,
            };
            let mut pressed = Vec::new();
            let repaint = panel.render(&gpu, raw_in, |ctx| pressed = page.show(ctx, s, &view));
            acts.extend(pressed.into_iter().map(|a| (a, false)));
            // SAFETY: the resource and queue belong to `panel`, alive here.
            #[cfg(windows)]
            unsafe {
                if let Err(e) = overlay.set_texture_d3d12(dash, panel.raw.0, panel.raw.1) {
                    warn!("dashboard texture: {e}");
                }
            }
            // SAFETY: the image and device handles belong to `panel` and
            // `gpu`, alive here; render() finished the drawing and left the
            // image in TRANSFER_SRC_OPTIMAL.
            #[cfg(not(windows))]
            if let Some(img) = &panel.vk {
                unsafe {
                    if let Err(e) = overlay.set_texture_vulkan(dash, img) {
                        warn!("dashboard texture: {e}");
                    }
                }
            }
            next_ui = repaint.map(|d| Instant::now() + d.max(Duration::from_millis(16)));
            dirty_ui = false;
        } else if !shown {
            pending_ui.clear();
            dirty_ui = true;
        }

        // ── Buttons, from either.
        let acted = !acts.is_empty();
        dirty_ui |= acted;
        for (act, on_desktop) in acts {
            match common(act, s, updater, shared) {
                Done::Yes => {}
                Done::Note(n) => engine.status.note = n,
                Done::Restart => restart = true,
                Done::NotMine(Action::StopOvrasAutolaunch) => {
                    match vr.set_app_autolaunch(OVRAS_KEY, false) {
                        Ok(()) => {
                            info!("OpenVR Advanced Settings no longer starts with SteamVR");
                            ovras_autolaunch = vr.app_autolaunch(OVRAS_KEY);
                        }
                        Err(e) => warn!("turning off OpenVR Advanced Settings' auto-launch: {e}"),
                    }
                }
                // Where you pressed it: on the desktop, or in the headset.
                Done::NotMine(Action::OpenBindings) => {
                    if !input.open_binding_ui(APP_KEY, on_desktop) {
                        warn!("SteamVR didn't open the bindings screen");
                    }
                }
                Done::NotMine(act) => handle(act, &mut engine, &steam, s),
            }
        }

        // ── What the desktop window shows.
        if shared.window_open() && (acted || Instant::now() >= publish_at) {
            publish_at = Instant::now() + Duration::from_millis(50);
            shared.publish(Snap {
                settings: s.clone(),
                status: engine.status.clone(),
                offset: engine.offset,
                measuring_floor: engine.measuring_floor(),
                headset: identity.clone(),
                self_recentering: frame.self_recentering,
                wireless: frame.wireless,
                preview_only: engine.preview_only(),
                update: updater.state.clone(),
                sync: sync_line.clone(),
                ovras_settings,
                ovras_autolaunch,
                steamvr: true,
                dashboard_open,
            });
        }

        // ── The cable twist, every few seconds while it changes.
        if twist_saved.1.elapsed() >= Duration::from_secs(5) && (engine.twist.total - twist_saved.0).abs() > 0.05 {
            if let Err(e) = std::fs::write(&twist_path, engine.twist.to_text()) {
                warn!("saving cable twist: {e}");
            }
            twist_saved = (engine.twist.total, Instant::now());
        }

        // ── Save settings a second after the last change.
        if *s != saved {
            save_at.get_or_insert(Instant::now() + Duration::from_secs(1));
            if save_at.is_some_and(|t| Instant::now() >= t) && engine.status.grabbing.is_none() {
                if let Err(e) = s.save(settings_path) {
                    warn!("saving settings: {e:#}");
                }
                saved = s.clone();
                save_at = None;
            }
        }
        if restart {
            info!("restarting on the new version");
            break End::Leave;
        }
    };

    engine.shutdown(&steam);
    if engine.twist.total != twist_saved.0 {
        let _ = std::fs::write(&twist_path, engine.twist.to_text());
    }
    sync.hub().flush();
    if let Ok(store) = &vr_settings {
        store.0.remove_section(pause::SECTION);
    }
    s.offsets.room = engine.room();
    if *s != saved {
        let _ = s.save(settings_path);
    }
    let _ = overlay.destroy(dash);
    info!("SteamVR session over");
    Ok(end)
}

/// One write of the paused-offset feed. The floats go before the flag,
/// so a reader never sees "active" with last time's numbers.
fn publish_pause(vs: &rsp_openvr::VrSettings, w: pause::Write) {
    use pause::*;
    match w {
        Write::Correction(d) => {
            vs.set_f32(SECTION, KEY_X, d.x);
            vs.set_f32(SECTION, KEY_Y, d.y);
            vs.set_f32(SECTION, KEY_Z, d.z);
            vs.set_f32(SECTION, KEY_YAW, d.yaw);
            vs.set_f32(SECTION, KEY_TILT_X, d.tilt[0]);
            vs.set_f32(SECTION, KEY_TILT_Z, d.tilt[1]);
            vs.set_bool(SECTION, KEY_ACTIVE, true);
        }
        Write::Inactive => {
            vs.set_bool(SECTION, KEY_ACTIVE, false);
        }
        Write::Beat(t) => {
            vs.set_f32(SECTION, KEY_BEAT, t);
        }
    }
}

fn handle(act: Action, engine: &mut Engine, steam: &Steam, s: &mut Settings) {
    match act {
        Action::ResetOffset => engine.reset_offset(),
        Action::SetOffset(o) => engine.offset = o,
        Action::LieDown => engine.lie_down(s.lying.eye_m),
        Action::SitUp => engine.sit_up(),
        Action::FixFloor => engine.fix_floor(),
        Action::UndoFloor => engine.undo_floor(steam, s),
        Action::Recenter => {
            steam.chaperone.recenter(Universe::Seated);
            steam.chaperone.recenter(Universe::Standing);
        }
        Action::ResetTurns => engine.twist.reset(),
        Action::SaveProfile(name) => {
            s.offsets.profiles.retain(|p| p.name != name);
            s.offsets.profiles.push(Profile {
                name,
                offset: engine.level_offset(),
            });
        }
        Action::LoadProfile(i) => {
            if let Some(p) = s.offsets.profiles.get(i) {
                engine.load_offset(p.offset);
            }
        }
        // Handled before this (they need OpenVR, or no SteamVR at all).
        Action::DeleteProfile(_)
        | Action::ImportOvras
        | Action::StopOvrasAutolaunch
        | Action::OpenBindings
        | Action::CheckUpdates
        | Action::InstallUpdate
        | Action::RestartForUpdate
        | Action::OpenReleasePage(_)
        | Action::ReportProblem
        | Action::OpenLogs => {}
    }
}

/// Tick interval while the headset is in standby.
const STANDBY_TICK: Duration = Duration::from_millis(250);
/// The same with the desktop window open.
const WINDOW_TICK: Duration = Duration::from_millis(33);

/// Nobody is using the headset: standby (3) or idle timed out (4).
fn is_standby(level: i32) -> bool {
    matches!(level, 3 | 4)
}

/// Sleep until the compositor starts a new frame (about one display
/// refresh); 20 ms at most, so a stalled compositor doesn't stall us.
fn wait_for_frame(system: &rsp_openvr::System, last: &mut u64) {
    let started = Instant::now();
    loop {
        match system.vsync() {
            Some((_, frame)) if frame != *last => {
                *last = frame;
                return;
            }
            Some((since, _)) => {
                let hz = system.display_hz().unwrap_or(90.0);
                let left = (1.0 / hz - since).clamp(0.0005, 0.011);
                std::thread::sleep(Duration::from_secs_f32(left));
            }
            None => std::thread::sleep(Duration::from_millis(5)),
        }
        if started.elapsed() > Duration::from_millis(20) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn steamvr_files_are_left_alone_when_unchanged() {
        let dir = std::env::temp_dir().join(format!("rsp-wic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("bindings_test.json");
        super::write_if_changed(&p, b"one").unwrap();
        let t0 = std::fs::metadata(&p).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        super::write_if_changed(&p, b"one").unwrap();
        assert_eq!(
            std::fs::metadata(&p).unwrap().modified().unwrap(),
            t0,
            "rewritten"
        );
        super::write_if_changed(&p, b"two").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        assert!(!p.with_extension("tmp").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn standby_is_only_when_nobody_wears_it() {
        assert!(super::is_standby(3) && super::is_standby(4));
        for l in [-1, 0, 1, 2] {
            assert!(!super::is_standby(l), "{l}");
        }
    }

    #[test]
    fn steam_links_processes_are_recognised() {
        assert!(super::is_stream_process("vrlink"));
        assert!(super::is_stream_process("vrlinkrunthread"));
        assert!(!super::is_stream_process("vrserver"));
        assert!(!super::is_stream_process("rsplayspace"));
    }

    #[test]
    fn spots_self_recentering_headsets() {
        assert!(super::self_recentering("steam frame valve"));
        assert!(!super::self_recentering("index valve knuckles"));
        assert!(super::wireless("deckard mp valve frame_hmd"));
        assert!(super::wireless("quest 3 oculus"));
        assert!(!super::wireless("index valve knuckles"));
        assert!(!super::wireless("vive htc"));
    }

    #[test]
    fn the_manifest_names_the_program_for_this_os_only() {
        use std::path::Path;
        let exe = Path::new(if cfg!(windows) {
            r"C:\Apps\rsplayspace.exe"
        } else {
            "/opt/rsplayspace/rsplayspace"
        });
        let m = super::manifest(exe, Path::new("cfg"), Path::new("cfg/actions.json"));
        let app = &m["applications"][0];
        assert_eq!(app["app_key"], super::APP_KEY);
        assert_eq!(app["launch_type"], "binary");
        assert_eq!(app["is_dashboard_overlay"], true);
        assert_eq!(app[super::BINARY_KEY], exe.to_string_lossy().as_ref());
        let (here, other) = if cfg!(windows) {
            ("binary_path_windows", "binary_path_linux")
        } else if cfg!(target_arch = "aarch64") {
            ("binary_path_linux_arm", "binary_path_windows")
        } else {
            ("binary_path_linux", "binary_path_windows")
        };
        assert_eq!(super::BINARY_KEY, here);
        assert!(app.get(other).is_none());
    }

    #[test]
    fn bindings_parse_and_cover_every_action() {
        let m: serde_json::Value = serde_json::from_str(super::MANIFEST[0].1).unwrap();
        let n = m["actions"].as_array().unwrap().len();
        assert_eq!(n, 12);
        for (name, body) in &super::MANIFEST[1..] {
            let b: serde_json::Value = serde_json::from_str(body).unwrap();
            let src = b["bindings"]["/actions/main"]["sources"]
                .as_array()
                .unwrap();
            assert_eq!(src.len(), 2, "{name}");
            // Never "double" for a held action: SteamVR only pulses it.
            assert!(src.iter().all(|s| s["mode"] == "button"), "{name}");
        }
    }
}
