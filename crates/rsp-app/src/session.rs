//! One run of the app: the settings and the updater, which outlive any one
//! SteamVR session, and what happens while SteamVR isn't there.

use crate::control::{Control, Wake};
use crate::procs;
use crate::shared::{Shared, Snap};
use crate::ui::Action;
use crate::update::{self, Updater};
use anyhow::Result;
use rsp_core::settings::Settings;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tracing::{info, warn};

pub struct Session {
    pub path: PathBuf,
    pub s: Settings,
    /// Said once, when SteamVR's side is up (imported settings).
    pub note: Option<String>,
    pub updater: Updater,
}

/// Why a SteamVR session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    SteamVrQuit,
    /// The new version is starting, or the process is leaving.
    Leave,
}

/// What became of a button that doesn't need SteamVR.
pub enum Done {
    Yes,
    /// Done, and worth telling.
    Note(String),
    /// The new copy is starting: leave.
    Restart,
    /// Not one of these: the SteamVR loop's to handle.
    NotMine(Action),
}

/// Buttons that work with and without SteamVR.
pub fn common(act: Action, s: &mut Settings, updater: &mut Updater, shared: &Shared) -> Done {
    match act {
        Action::ImportOvras => {
            return match crate::import_ovras(s) {
                Some(r) => {
                    Done::Note(format!("Imported again ({} new saved offsets)", r.profiles))
                }
                None => Done::Yes,
            }
        }
        Action::DeleteProfile(i) => {
            if i < s.offsets.profiles.len() {
                s.offsets.profiles.remove(i);
            }
        }
        Action::CheckUpdates => updater.check_now(),
        Action::InstallUpdate => updater.install(&s.updates),
        // The new copy waits for this one to exit (see main).
        Action::RestartForUpdate => match update::spawn_updated(shared.window_open()) {
            Ok(()) => return Done::Restart,
            Err(e) => warn!("restarting on the new version: {e:#}"),
        },
        Action::OpenReleasePage(url) => {
            if !update::open_release_page(&url) {
                warn!("not a release page: {url}");
            }
        }
        Action::ReportProblem => update::open_issues(),
        Action::OpenLogs => update::open_logs_folder(),
        act => return Done::NotMine(act),
    }
    Done::Yes
}

/// What ended a stretch without SteamVR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    Connect,
    Leave,
}

/// Look for SteamVR this often while it isn't running.
const LOOK_EVERY: Duration = Duration::from_secs(2);

/// No SteamVR: keep the window going (settings, updates) until SteamVR is
/// up, or the window closes. `gone_first`: SteamVR is just quitting; only
/// connect once it has been seen gone (connecting would start it again).
fn offline(
    ses: &mut Session,
    shared: &Shared,
    ctl: &Control,
    steamvr_up: &dyn Fn() -> bool,
    mut gone_first: bool,
    not_before: Duration,
) -> Next {
    let t0 = Instant::now();
    let ovras_settings = rsp_core::migrate::ovras_ini().is_some();
    let mut saved = ses.s.clone();
    let mut save_at: Option<Instant> = None;
    let mut look_at = t0 + not_before;
    let mut note = String::new();
    let next = loop {
        if ctl.should_quit() {
            break Next::Leave;
        }
        let (_, acts) = shared.take(&mut ses.s);
        let mut restart = false;
        for act in acts {
            match common(act, &mut ses.s, &mut ses.updater, shared) {
                Done::Restart => restart = true,
                Done::Note(n) => note = n,
                // The page greys these out without SteamVR.
                Done::Yes | Done::NotMine(_) => {}
            }
        }
        ses.updater.tick(&ses.s.updates);
        let mut snap = Snap {
            settings: ses.s.clone(),
            update: ses.updater.state.clone(),
            ovras_settings,
            ..Default::default()
        };
        snap.status.note.clone_from(&note);
        shared.publish(snap);
        if ses.s != saved {
            let at = *save_at.get_or_insert(Instant::now() + Duration::from_secs(1));
            if Instant::now() >= at {
                save(ses);
                saved = ses.s.clone();
                save_at = None;
            }
        }
        if restart || !shared.window_open() {
            break Next::Leave;
        }
        if Instant::now() >= look_at {
            look_at = Instant::now() + LOOK_EVERY;
            match steamvr_up() {
                false => gone_first = false,
                true if !gone_first => break Next::Connect,
                true => {}
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // What the window did last (a change, then the close button).
    shared.take(&mut ses.s);
    if ses.s != saved {
        save(ses);
    }
    next
}

fn save(ses: &Session) {
    if let Err(e) = ses.s.save(&ses.path) {
        warn!("saving settings: {e:#}");
    }
}

/// The SteamVR thread: serve SteamVR while it runs, the window while it
/// hasn't yet, and end the app when SteamVR quits or there's neither.
pub fn run(mut ses: Session, shared: &Shared, ctl: &Control) -> Result<()> {
    let r = serve(&mut ses, shared, ctl);
    ctl.wake(Wake::Quit);
    r
}

fn serve(ses: &mut Session, shared: &Shared, ctl: &Control) -> Result<()> {
    // Started by SteamVR: connect straight away.
    let mut connect = !shared.stays_without_steamvr();
    let (mut gone_first, mut not_before) = (false, Duration::ZERO);
    let mut told = false;
    loop {
        if !connect {
            if !told && !procs::steamvr_running() {
                info!("SteamVR isn't running: settings only, until it starts");
                told = true;
            }
            let up = &procs::steamvr_running;
            if offline(ses, shared, ctl, up, gone_first, not_before) == Next::Leave {
                return Ok(());
            }
        }
        connect = false;
        match crate::vr::run(ses, shared, ctl) {
            Ok(End::Leave) => return Ok(()),
            Ok(End::SteamVrQuit) if !shared.stays_without_steamvr() => return Ok(()),
            Ok(End::SteamVrQuit) => (gone_first, not_before, told) = (true, Duration::ZERO, false),
            Err(e) if !shared.stays_without_steamvr() => return Err(e),
            Err(e) => {
                warn!("SteamVR: {e:#}; trying again");
                (gone_first, not_before) = (false, Duration::from_secs(5));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn session(name: &str) -> (Session, PathBuf) {
        let dir = std::env::temp_dir().join(format!("rsp-{name}-{}", std::process::id()));
        let ses = Session {
            path: dir.join("settings.toml"),
            s: Settings::default(),
            note: None,
            updater: Updater::new(update::Mode::Dev),
        };
        (ses, dir)
    }

    /// The point of the window: change things without SteamVR, close it,
    /// and they are there when SteamVR starts.
    #[test]
    fn changes_made_without_steamvr_are_saved() {
        let (mut ses, dir) = session("offline");
        let (sh, ctl) = (Shared::default(), Control::default());
        sh.set_window_open(true);
        let looks = Cell::new(0);
        let up = || {
            // First look: the window has its copy; change a setting, close.
            looks.set(looks.get() + 1);
            let (_, seen) = sh.snapshot().expect("published before looking");
            assert!(!seen.steamvr);
            let mut mine = seen.settings.clone();
            mine.turn.snap_deg = 90.0;
            sh.edit(&seen.settings, &mine);
            sh.set_window_open(false);
            false
        };
        let n = offline(&mut ses, &sh, &ctl, &up, false, Duration::ZERO);
        assert_eq!((n, looks.get()), (Next::Leave, 1));
        assert_eq!(Settings::load(&ses.path).turn.snap_deg, 90.0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_a_window_opened_by_hand_waits_for_steamvr() {
        let sh = Shared::default();
        assert!(!sh.stays_without_steamvr(), "no window");
        sh.set_window_open(true);
        assert!(sh.stays_without_steamvr(), "opened by hand");
        // Started by SteamVR, or connected to it since.
        sh.set_with_steamvr(true);
        assert!(!sh.stays_without_steamvr(), "ends with SteamVR");
    }

    #[test]
    fn it_never_reconnects_to_a_steamvr_that_is_still_quitting() {
        let (mut ses, _) = session("quitting");
        let (sh, ctl) = (Shared::default(), Control::default());
        sh.set_window_open(true);
        // Up (still quitting), gone, then up again: started anew.
        let looks = Cell::new(0);
        let up = || {
            looks.set(looks.get() + 1);
            looks.get() != 2
        };
        let n = offline(&mut ses, &sh, &ctl, &up, true, Duration::ZERO);
        assert_eq!((n, looks.get()), (Next::Connect, 3));
    }
}
