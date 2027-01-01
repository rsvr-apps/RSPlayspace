//! settings.toml: everything the user can change, with defaults.

use crate::space::Offset;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub grab: GrabCfg,
    pub turn: TurnCfg,
    pub height: HeightCfg,
    pub lying: LyingCfg,
    pub recenter: RecenterCfg,
    pub autoturn: AutoTurnCfg,
    pub floor: FloorCfg,
    pub boundary: crate::boundary::BoundaryCfg,
    /// Boundary warning near the walls (read only).
    pub warning: crate::warning::WarningCfg,
    pub updates: UpdatesCfg,
    pub debug: DebugCfg,
    pub sync: SyncCfg,
    pub window: WindowCfg,
    /// Last: its profiles are an array of tables.
    pub offsets: OffsetsCfg,
}

/// Settings sync between a Steam Frame and a PC (see [`crate::sync`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncCfg {
    /// Keep your preferences the same on the Steam Frame and the PC while
    /// the Frame streams the PC's SteamVR. Per device.
    pub enabled: bool,
}

impl Default for SyncCfg {
    fn default() -> Self {
        SyncCfg { enabled: true }
    }
}

/// The desktop window. Per device.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowCfg {
    /// Open it when SteamVR starts RSPlayspace.
    pub with_steamvr: bool,
}

impl Default for WindowCfg {
    fn default() -> Self {
        WindowCfg { with_steamvr: true }
    }
}

/// Hidden test switches (not in the UI; edit settings.toml).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DebugCfg {
    /// Try saving moves into SteamVR's room setup even on headsets that
    /// recenter by themselves (the Steam Frame), instead of assuming they
    /// undo it. For re-checking that assumption: SpaceSync re-applying a
    /// stale room snapshot looked exactly like the Frame undoing our
    /// saves. The log shows whether SteamVR puts the room back.
    pub try_saves: bool,
}

/// Grab the world with a controller and pull it (space drag).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GrabCfg {
    pub left: bool,
    pub right: bool,
    /// Turn the world with the hand's heading while grabbing. Off by
    /// default since 2026-12-01: on, a drag also turned the world with
    /// every wrist movement, which felt buggy (owner).
    pub turn_with_hand: bool,
    /// Movement multiplier (1 = the world follows the hand exactly).
    pub speed: f32,
    pub lock_x: bool,
    pub lock_y: bool,
    pub lock_z: bool,
    /// Show the chaperone bounds while the playspace is moving.
    pub show_bounds: bool,
    /// Let go mid-swing and keep gliding.
    pub fling: bool,
    /// A fling keeps turning too (with "Turn with your wrist").
    pub spin: bool,
    /// Seconds a fling takes to slow to about a third.
    pub glide_s: f32,
    /// Fall back to the floor when you let go above it.
    pub gravity: bool,
    /// m/s².
    pub gravity_g: f32,
    /// Which grab-defaults revision these settings have had (see
    /// [`GrabCfg::upgrade`]); missing in older files, so 0 (not the
    /// struct default, which is the current revision for fresh settings).
    #[serde(default)]
    pub defaults_rev: u32,
}

/// Current [`GrabCfg::defaults_rev`].
pub const GRAB_DEFAULTS_REV: u32 = 1;

impl GrabCfg {
    /// Once: settings from before revision 1 had "Turn with your wrist" on
    /// by default; switch it off (almost nobody chose it). True when
    /// anything changed. Runs before an OVRAS import, which may turn it
    /// back on as the user had it there.
    pub fn upgrade(&mut self) -> bool {
        if self.defaults_rev >= GRAB_DEFAULTS_REV {
            return false;
        }
        self.turn_with_hand = false;
        self.defaults_rev = GRAB_DEFAULTS_REV;
        true
    }
}

impl Default for GrabCfg {
    fn default() -> Self {
        Self {
            left: true,
            right: true,
            turn_with_hand: false,
            speed: 1.0,
            lock_x: false,
            lock_y: false,
            lock_z: false,
            show_bounds: false,
            fling: false,
            spin: true,
            glide_s: 1.5,
            gravity: false,
            gravity_g: 9.8,
            defaults_rev: GRAB_DEFAULTS_REV,
        }
    }
}

/// Where turns pivot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Pivot {
    /// About you: your head stays put while the world turns.
    #[default]
    Head,
    /// About the playspace centre.
    Center,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TurnCfg {
    /// Snap turn step, degrees.
    pub snap_deg: f32,
    /// Smooth turn speed, degrees per second.
    pub smooth_dps: f32,
    pub pivot: Pivot,
}

impl Default for TurnCfg {
    fn default() -> Self {
        Self {
            snap_deg: 45.0,
            smooth_dps: 90.0,
            pivot: Pivot::Head,
        }
    }
}

/// Height buttons (no default bindings).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HeightCfg {
    /// The height toggle lifts you by this much, metres (negative lowers).
    pub toggle_m: f32,
    /// Move up / down buttons, metres per second.
    pub speed: f32,
}

impl Default for HeightCfg {
    fn default() -> Self {
        Self {
            toggle_m: 0.4,
            speed: 0.5,
        }
    }
}

/// Lying down: the world tilted to your head.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LyingCfg {
    /// Your eyes' height above the floor while it's on, metres.
    pub eye_m: f32,
}

impl Default for LyingCfg {
    fn default() -> Self {
        Self { eye_m: 1.6 }
    }
}

/// What a SteamVR recenter (zero-pose reset) does to your offset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnRecenter {
    /// Keep it on headsets that recenter by themselves (Steam Frame and
    /// other inside-out headsets that relocalise); reset it elsewhere.
    #[default]
    Auto,
    /// A recenter puts you back at the room setup's centre.
    Reset,
    /// The offset survives recenters.
    Keep,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecenterCfg {
    pub offsets: OnRecenter,
    /// Keep mode: re-apply the offset once recenters have stopped for
    /// this long (a relocalising headset sends them in bursts).
    pub quiet_ms: u32,
}

impl Default for RecenterCfg {
    fn default() -> Self {
        Self {
            offsets: OnRecenter::Auto,
            quiet_ms: 1500,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnStyle {
    Snap,
    #[default]
    Smooth,
}

/// Turn the world when you walk up to a wall (and untwist the cable).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoTurnCfg {
    pub enabled: bool,
    /// Turn when a wall is this close, metres.
    pub distance: f32,
    /// Re-arm once you're this much further away again, metres.
    pub rearm: f32,
    pub style: TurnStyle,
    /// Smooth style: degrees per second.
    pub speed_dps: f32,
    /// In a corner, turn by the corner's angle instead of 90°.
    pub corner_angle: bool,
    /// Untwist the cable: when facing a wall within this many degrees
    /// and twisted more than `untangle_turns`, turn the unwinding way.
    pub untangle_deg: f32,
    pub untangle_turns: f32,
}

impl Default for AutoTurnCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            distance: 0.4,
            rearm: 0.15,
            style: TurnStyle::Smooth,
            speed_dps: 450.0,
            corner_angle: true,
            untangle_deg: 15.0,
            // One turn came up all the time, even wired (tester).
            untangle_turns: 2.0,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FloorCfg {
    /// The last floor fix, metres (shown on the Undo button).
    pub last_fix: Option<f32>,
    /// The room setup's standing zero pose before the first fix (row-
    /// major 3x4). Undo puts exactly this back.
    pub original: Option<crate::space::M34>,
}

/// Where [`UpdatesCfg::migrate`] brings older settings. Bump it (and add
/// a step there) when update defaults must reach existing users.
pub const UPDATES_REVISION: u32 = 1;

/// Updates (GitHub builds; Steam updates its own builds). Plug & play by
/// default: a newer version is downloaded, checked and installed in the
/// background and starts the next time SteamVR starts RSPlayspace.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdatesCfg {
    /// Ask GitHub for a newer version at start and every 6 hours.
    pub check: bool,
    /// Install a newer version found by the check without a click (it
    /// takes effect at the next start; RSPlayspace never restarts itself).
    pub auto_install: bool,
    /// Also offer test (pre-release) builds. Defaults to the running
    /// build's channel (see [`UpdatesCfg::migrate`]).
    pub prereleases: bool,
    /// A version the user chose to skip (its tag).
    pub skipped: String,
    /// The version that ran last; a different one now means "just
    /// updated" (said once).
    pub last_version: String,
    /// Which update-defaults revision these settings have had; below
    /// [`UPDATES_REVISION`] they get the current defaults once.
    pub revision: u32,
}

impl Default for UpdatesCfg {
    fn default() -> Self {
        Self {
            check: true,
            auto_install: true,
            // The stable channel until `migrate` knows the build's.
            prereleases: false,
            skipped: String::new(),
            last_version: String::new(),
            // 0: a fresh file is migrated like an old one.
            revision: 0,
        }
    }
}

impl UpdatesCfg {
    /// Once per revision: settings from before [`UPDATES_REVISION`] (or
    /// fresh ones) get the plug & play defaults, with test builds
    /// following the running build's channel (`prerelease_build`: its
    /// version has a `-beta.N` style suffix). Afterwards the user's own
    /// choices stick. True when anything changed (save it).
    pub fn migrate(&mut self, prerelease_build: bool) -> bool {
        if self.revision >= UPDATES_REVISION {
            return false;
        }
        // Revision 1: automatic installs, checks on, the build's channel.
        self.check = true;
        self.auto_install = true;
        self.prereleases = prerelease_build;
        self.revision = UPDATES_REVISION;
        true
    }

    /// Note that `current` is running. Returns it when a different
    /// version ran last time (once: it's remembered here). A first run
    /// (no previous version) says nothing.
    pub fn note_version(&mut self, current: &str) -> Option<String> {
        let last = std::mem::replace(&mut self.last_version, current.to_string());
        (!last.is_empty() && last != current).then(|| current.to_string())
    }
}

/// SteamVR's zero poses (row-major 3x4), standing and seated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Room {
    pub standing: crate::space::M34,
    pub seated: crate::space::M34,
}

/// A named offset.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub offset: Offset,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OffsetsCfg {
    /// Put the last offset back when the app starts. On by default
    /// (tester: "it resets me to initial position" every session).
    pub restore: bool,
    /// The headset [`Self::last`] belongs to (SteamVR's model, maker and
    /// type); empty in files from before.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub headset: String,
    pub last: Offset,
    /// Every other headset's last offset. Each headset tracks its own
    /// room, so one's offset means nothing in another's: an Index offset
    /// put back on a Steam Frame started the owner 2.4 m in the air.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub others: std::collections::BTreeMap<String, Offset>,
    /// While an offset is saved into SteamVR's room setup: the room setup
    /// without it. A run that crashed puts this back at the next start.
    pub room: Option<Room>,
    /// Must stay last: TOML arrays of tables follow plain tables.
    pub profiles: Vec<Profile>,
}

impl OffsetsCfg {
    /// The offset to start with on `headset` (empty: not known yet). A
    /// different headset than last time puts the old one's offset aside
    /// and takes its own back (none yet: no offset).
    pub fn start_for(&mut self, headset: &str) -> Offset {
        if !headset.is_empty() && headset != self.headset {
            // A file from before names no headset: its offset is taken
            // as this one's.
            if !self.headset.is_empty() {
                self.others.insert(std::mem::take(&mut self.headset), self.last);
                self.last = self.others.remove(headset).unwrap_or(Offset::ZERO);
            }
            self.headset = headset.to_owned();
        }
        if self.restore {
            self.last
        } else {
            Offset::ZERO
        }
    }
}

impl Default for OffsetsCfg {
    fn default() -> Self {
        OffsetsCfg {
            restore: true,
            headset: String::new(),
            last: Offset::default(),
            others: Default::default(),
            room: None,
            profiles: Vec::new(),
        }
    }
}

/// The user's config folder: `%APPDATA%` (Windows), `$XDG_CONFIG_HOME` or
/// `~/.config` (elsewhere).
pub fn config_home() -> PathBuf {
    config_home_from(cfg!(windows), |k| std::env::var_os(k))
}

/// [`config_home`] with the platform and environment passed in.
pub fn config_home_from(
    windows: bool,
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> PathBuf {
    // Per the XDG spec a relative or empty value is ignored.
    let abs = |k: &str| env(k).map(PathBuf::from).filter(|p| p.has_root());
    if windows {
        return env("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
    }
    abs("XDG_CONFIG_HOME")
        .or_else(|| abs("HOME").map(|h| h.join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
}

impl Settings {
    /// `%APPDATA%\RSPlayspace` on Windows, `$XDG_CONFIG_HOME/RSPlayspace`
    /// (else `~/.config/RSPlayspace`) on Linux; the working directory if
    /// neither can be found.
    pub fn dir() -> PathBuf {
        config_home().join("RSPlayspace")
    }

    pub fn path() -> PathBuf {
        Self::dir().join("settings.toml")
    }

    /// Missing file = defaults. A broken file is kept aside and replaced.
    pub fn load(path: &Path) -> Settings {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Settings::default();
        };
        match toml::from_str(&text) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("{} is broken ({e}); starting from defaults", path.display());
                let _ = std::fs::rename(path, path.with_extension("toml.broken"));
                Settings::default()
            }
        }
    }

    /// Take over what changed between `before` and `after`, and leave the
    /// rest alone: `self` may have changed meanwhile (somewhere else).
    pub fn merge(&mut self, before: &Settings, after: &Settings) {
        if self == before {
            *self = after.clone();
            return;
        }
        let v = |s: &Settings| toml::Value::try_from(s);
        let (Ok(mut mine), Ok(before), Ok(new)) = (v(self), v(before), v(after)) else {
            return;
        };
        merge_value(&mut mine, &before, &new);
        match mine.try_into() {
            Ok(s) => *self = s,
            Err(e) => tracing::warn!("merging settings: {e}"),
        }
    }

    /// Write atomically (temp file + rename).
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
        }
        let text = toml::to_string_pretty(self).context("serialising settings")?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
        Ok(())
    }
}

/// Tables key by key; anything else (lists too) as one value.
fn merge_value(mine: &mut toml::Value, before: &toml::Value, after: &toml::Value) {
    use toml::Value::Table;
    if before == after {
        return;
    }
    let (Table(m), Table(b), Table(a)) = (&mut *mine, before, after) else {
        *mine = after.clone();
        return;
    };
    for k in b.keys().filter(|k| !a.contains_key(*k)) {
        m.remove(k);
    }
    for (k, new) in a {
        match (m.get_mut(k), b.get(k)) {
            (Some(m), Some(old)) => merge_value(m, old, new),
            // Removed here, unchanged there: stays removed.
            (None, Some(old)) if old == new => {}
            _ => {
                m.insert(k.clone(), new.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn merging_takes_only_what_changed() {
        let before = Settings::default();
        let mut after = before.clone();
        after.grab.speed = 4.0;
        after.floor.last_fix = Some(0.1);
        let mut live = before.clone();
        live.grab.left = false;
        live.turn.snap_deg = 15.0;
        live.merge(&before, &after);
        assert_eq!((live.grab.speed, live.grab.left), (4.0, false));
        assert_eq!((live.turn.snap_deg, live.floor.last_fix), (15.0, Some(0.1)));
        // And an option set back to nothing.
        let mut undone = after.clone();
        undone.floor.last_fix = None;
        live.merge(&after, &undone);
        assert_eq!((live.floor.last_fix, live.grab.left), (None, false));
    }

    /// Owner: an offset made with the Index was put back on the Steam
    /// Frame (another room) and started them 2.4 m in the air.
    #[test]
    fn each_headset_starts_from_its_own_offset() {
        let off = |x: f32, y: f32| Offset { pos: [x, y, 0.0], ..Offset::ZERO };
        // A file from before: the offset has no headset yet, kept once.
        let mut o = OffsetsCfg { last: off(1.6, -2.4), ..Default::default() };
        assert_eq!(o.start_for("index"), off(1.6, -2.4));
        assert_eq!(o.headset, "index");
        // Not known yet at start: carry on with the last one.
        assert_eq!(o.start_for(""), off(1.6, -2.4));
        // Another headset: starts clean, the Index's offset put aside.
        assert_eq!(o.start_for("frame"), Offset::ZERO);
        o.last = off(0.5, 0.0);
        // Back on the Index: its offset again; the Frame's put aside.
        assert_eq!(o.start_for("index"), off(1.6, -2.4));
        assert_eq!(o.others.get("frame"), Some(&off(0.5, 0.0)));
        assert_eq!(o.start_for("frame"), off(0.5, 0.0));
        // Restore off: nothing put back, but each keeps its own.
        o.restore = false;
        assert_eq!(o.start_for("index"), Offset::ZERO);
        assert_eq!(o.last, off(1.6, -2.4));
        // It survives the settings file.
        let text = toml::to_string(&Settings { offsets: o.clone(), ..Default::default() }).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.offsets, o);
    }

    use super::*;

    #[test]
    fn wrist_turn_is_switched_off_once_in_older_settings() {
        // An older file: the field is missing (rev 0) and wrist turn was on.
        let mut s: Settings = toml::from_str(
            "[grab]
turn_with_hand = true
",
        )
        .unwrap();
        assert_eq!(s.grab.defaults_rev, 0);
        assert!(s.grab.upgrade());
        assert!(!s.grab.turn_with_hand);
        // Turned back on by the user afterwards: it stays on.
        s.grab.turn_with_hand = true;
        assert!(!s.grab.upgrade());
        assert!(s.grab.turn_with_hand);
        // Fresh settings: already current, off.
        let mut f = Settings::default();
        assert!(!f.grab.turn_with_hand && !f.grab.upgrade());
    }

    #[test]
    fn config_home_follows_the_platform() {
        let env = |pairs: &'static [(&str, &str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| std::ffi::OsString::from(*v))
            }
        };
        let win = env(&[("APPDATA", "C:\\Users\\u\\AppData\\Roaming")]);
        assert_eq!(
            config_home_from(true, win),
            PathBuf::from("C:\\Users\\u\\AppData\\Roaming")
        );
        assert_eq!(config_home_from(true, env(&[])), PathBuf::from("."));
        let xdg = env(&[("XDG_CONFIG_HOME", "/cfg"), ("HOME", "/home/u")]);
        assert_eq!(config_home_from(false, xdg), PathBuf::from("/cfg"));
        let home = env(&[("HOME", "/home/u")]);
        assert_eq!(
            config_home_from(false, home),
            PathBuf::from("/home/u/.config")
        );
        // A relative XDG value is ignored, as the spec says.
        let rel = env(&[("XDG_CONFIG_HOME", "cfg"), ("HOME", "/home/u")]);
        assert_eq!(
            config_home_from(false, rel),
            PathBuf::from("/home/u/.config")
        );
        assert_eq!(config_home_from(false, env(&[])), PathBuf::from("."));
    }

    #[test]
    fn round_trips_through_toml() {
        let mut s = Settings::default();
        s.grab.lock_y = true;
        s.recenter.offsets = OnRecenter::Keep;
        s.offsets.profiles.push(Profile {
            name: "desk".into(),
            offset: Offset {
                pos: [0.1, 0.0, -0.5],
                yaw: 1.0,
                ..Offset::ZERO
            },
        });
        s.floor.last_fix = Some(0.03);
        s.updates.skipped = "v0.1.0-beta.2".into();
        let text = toml::to_string_pretty(&s).unwrap();
        assert_eq!(toml::from_str::<Settings>(&text).unwrap(), s);
    }

    #[test]
    fn missing_fields_take_defaults() {
        let s: Settings = toml::from_str("[grab]\nleft = false\n").unwrap();
        assert!(!s.grab.left && s.grab.right);
        assert_eq!(s.turn.snap_deg, 45.0);
        assert_eq!(s.recenter.quiet_ms, 1500);
        assert!(s.updates.check && s.updates.auto_install);
        assert_eq!(s.updates.revision, 0, "not migrated yet");
    }

    #[test]
    fn old_update_settings_migrate_once_and_later_changes_stick() {
        // beta.2's settings: no auto_install / revision keys, checks off.
        let old = "[updates]\ncheck = false\nprereleases = false\nskipped = \"\"\n";
        let mut s: Settings = toml::from_str(old).unwrap();
        assert_eq!(s.updates.revision, 0);
        // A beta build: test builds on, automatic installs on.
        assert!(s.updates.migrate(true));
        assert!(s.updates.check && s.updates.auto_install && s.updates.prereleases);
        assert_eq!(s.updates.revision, UPDATES_REVISION);
        // Stored, and the user's later change survives the next start.
        s.updates.auto_install = false;
        s.updates.prereleases = false;
        let mut back: Settings = toml::from_str(&toml::to_string_pretty(&s).unwrap()).unwrap();
        assert!(!back.updates.migrate(true), "already migrated");
        assert!(!back.updates.auto_install && !back.updates.prereleases);
    }

    #[test]
    fn test_builds_follow_the_running_builds_channel() {
        let mut beta = UpdatesCfg::default();
        assert!(beta.migrate(true));
        assert!(beta.prereleases);
        let mut stable = UpdatesCfg::default();
        assert!(stable.migrate(false));
        assert!(!stable.prereleases);
        assert!(stable.auto_install && stable.check);
    }

    #[test]
    fn updated_note_only_once_and_only_after_a_change() {
        let mut u = UpdatesCfg::default();
        // First run ever: remembered, nothing said.
        assert_eq!(u.note_version("0.1.0-beta.3"), None);
        assert_eq!(u.last_version, "0.1.0-beta.3");
        assert_eq!(u.note_version("0.1.0-beta.3"), None);
        // A new version starts: said once.
        assert_eq!(
            u.note_version("0.1.0-beta.4").as_deref(),
            Some("0.1.0-beta.4")
        );
        assert_eq!(u.note_version("0.1.0-beta.4"), None);
    }

    #[test]
    fn a_broken_file_is_set_aside() {
        let dir = std::env::temp_dir().join(format!("rsp-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("settings.toml");
        std::fs::write(&p, "grab = [[[").unwrap();
        assert_eq!(Settings::load(&p), Settings::default());
        assert!(p.with_extension("toml.broken").exists());
        Settings::default().save(&p).unwrap();
        assert_eq!(Settings::load(&p), Settings::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
