//! What the desktop window and the SteamVR loop share.
//!
//! The loop owns the settings. The window draws a copy ([`Snap`]) and hands
//! back what you changed in it as (before, after) pairs; the loop merges
//! each into its own, so a change made in the headset at the same moment
//! isn't undone. What you do in the window shows in the copy at once: a
//! drag adds to the value on screen, so that must never be an old one.

use crate::ui::{Action, View};
use crate::update;
use rsp_core::engine::Status;
use rsp_core::settings::Settings;
use rsp_core::space::Offset;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Everything the page shows, owned.
#[derive(Clone, Debug, PartialEq)]
pub struct Snap {
    pub settings: Settings,
    pub status: Status,
    pub offset: Offset,
    pub measuring_floor: bool,
    pub headset: String,
    pub self_recentering: bool,
    pub wireless: bool,
    pub preview_only: bool,
    pub update: update::State,
    pub sync: String,
    pub ovras_settings: bool,
    pub ovras_autolaunch: Option<bool>,
    pub steamvr: bool,
    pub dashboard_open: bool,
}

impl Default for Snap {
    /// SteamVR isn't running.
    fn default() -> Self {
        Snap {
            settings: Settings::default(),
            status: Status::default(),
            offset: Offset::ZERO,
            measuring_floor: false,
            headset: String::new(),
            self_recentering: false,
            wireless: false,
            preview_only: false,
            update: update::State::default(),
            sync: "Not connected".into(),
            ovras_settings: false,
            ovras_autolaunch: None,
            steamvr: false,
            dashboard_open: false,
        }
    }
}

impl Snap {
    pub fn view(&self) -> View<'_> {
        View {
            status: &self.status,
            offset: self.offset,
            measuring_floor: self.measuring_floor,
            headset: &self.headset,
            self_recentering: self.self_recentering,
            wireless: self.wireless,
            steam_frame: self.self_recentering,
            preview_only: self.preview_only,
            update: &self.update,
            sync: &self.sync,
            ovras_settings: self.ovras_settings,
            ovras_autolaunch: self.ovras_autolaunch,
            steamvr: self.steamvr,
            dashboard_open: self.dashboard_open,
        }
    }
}

#[derive(Default)]
struct Inner {
    snap: Option<Snap>,
    version: u64,
    edits: Vec<(Settings, Settings)>,
    acts: Vec<Action>,
}

#[derive(Default)]
pub struct Shared {
    window_open: AtomicBool,
    with_steamvr: AtomicBool,
    inner: Mutex<Inner>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn window_open(&self) -> bool {
        self.window_open.load(Ordering::Relaxed)
    }

    pub fn set_window_open(&self, on: bool) {
        self.window_open.store(on, Ordering::Relaxed);
    }

    /// SteamVR started this copy or it has served SteamVR since, so it
    /// ends with SteamVR, window or not (as RSFaceTracking does).
    pub fn with_steamvr(&self) -> bool {
        self.with_steamvr.load(Ordering::Relaxed)
    }

    pub fn set_with_steamvr(&self, on: bool) {
        self.with_steamvr.store(on, Ordering::Relaxed);
    }

    /// Keep going without SteamVR: for a window you opened yourself, until
    /// SteamVR has run.
    pub fn stays_without_steamvr(&self) -> bool {
        self.window_open() && !self.with_steamvr()
    }

    // ── The window's side.

    /// Goes up whenever there is something new to draw.
    pub fn version(&self) -> u64 {
        self.lock().version
    }

    pub fn snapshot(&self) -> Option<(u64, Snap)> {
        let g = self.lock();
        g.snap.clone().map(|s| (g.version, s))
    }

    /// The page turned the settings `before` into `after`.
    pub fn edit(&self, before: &Settings, after: &Settings) {
        if before == after {
            return;
        }
        let mut g = self.lock();
        if let Some(s) = &mut g.snap {
            s.settings.merge(before, after);
        }
        g.version += 1;
        g.edits.push((before.clone(), after.clone()));
    }

    /// Buttons pressed on the page.
    pub fn act(&self, acts: Vec<Action>) {
        if acts.is_empty() {
            return;
        }
        let mut g = self.lock();
        for a in &acts {
            if let (Action::SetOffset(o), Some(s)) = (a, &mut g.snap) {
                s.offset = *o;
            }
        }
        g.version += 1;
        g.acts.extend(acts);
    }

    // ── The SteamVR loop's side.

    /// Merge the window's changes into `s`; true if there were any, and
    /// the buttons pressed.
    pub fn take(&self, s: &mut Settings) -> (bool, Vec<Action>) {
        let (edits, acts) = {
            let mut g = self.lock();
            (std::mem::take(&mut g.edits), std::mem::take(&mut g.acts))
        };
        for (before, after) in &edits {
            s.merge(before, after);
        }
        (!edits.is_empty(), acts)
    }

    /// What the window should show. Not while it has changes waiting to be
    /// taken: this would be from before them.
    pub fn publish(&self, snap: Snap) {
        let mut g = self.lock();
        if g.edits.is_empty() && g.acts.is_empty() && g.snap.as_ref() != Some(&snap) {
            g.snap = Some(snap);
            g.version += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(s: &Settings) -> Snap {
        Snap {
            settings: s.clone(),
            ..Default::default()
        }
    }

    #[test]
    fn edits_from_the_window_and_the_headset_both_stay() {
        let sh = Shared::default();
        let mut live = Settings::default();
        sh.publish(snap(&live));
        let (_, seen) = sh.snapshot().unwrap();
        // In the headset: another speed. In the window: another snap turn.
        live.grab.speed = 5.0;
        let mut mine = seen.settings.clone();
        mine.turn.snap_deg = 90.0;
        sh.edit(&seen.settings, &mine);
        assert!(sh.take(&mut live).0);
        assert_eq!((live.grab.speed, live.turn.snap_deg), (5.0, 90.0));
        assert!(!sh.take(&mut live).0, "once");
    }

    #[test]
    fn the_window_never_steps_back_to_an_older_value() {
        let sh = Shared::default();
        let mut live = Settings::default();
        sh.publish(snap(&live));
        let (v0, seen) = sh.snapshot().unwrap();
        let mut mine = seen.settings.clone();
        mine.grab.speed = 3.0;
        sh.edit(&seen.settings, &mine);
        let moved = Offset {
            pos: [0.5, 0.0, 0.0],
            ..Offset::ZERO
        };
        sh.act(vec![Action::SetOffset(moved)]);
        // The loop publishes before it took them: ignored.
        sh.publish(snap(&live));
        let (v1, now) = sh.snapshot().unwrap();
        assert!(v1 > v0);
        assert_eq!((now.settings.grab.speed, now.offset), (3.0, moved));
        let (edited, acts) = sh.take(&mut live);
        assert!(edited && acts == [Action::SetOffset(moved)]);
        sh.publish(snap(&live));
        assert_eq!(sh.snapshot().unwrap().1.settings.grab.speed, 3.0);
        // The same again is nothing new to draw.
        let v = sh.version();
        sh.publish(snap(&live));
        assert_eq!(sh.version(), v);
    }
}
