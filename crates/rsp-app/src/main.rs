//! RSPlayspace: move, turn and level your SteamVR playspace.
//!
//! - no flags: run with SteamVR (it's an overlay app; SteamVR starts it).
//!   It also opens its desktop window (with SteamVR: unless that's turned
//!   off); started by hand while a copy runs, that copy's.
//! - `--window`: open the desktop window, whoever starts it.
//! - `--screenshot <dir>`: render every dashboard tab to 1920 × 1080 PNGs
//!   (store pictures, UI checks), no headset.
//! - `--after-update <pid>`: started by the updater; waits for the old
//!   copy (`pid`) to exit first.

// A GUI app: never opens a console window.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod control;
mod desktop;
mod gpu;
mod procs;
mod session;
mod shared;
mod steady;
mod sysfonts;
mod ui;
mod update;
mod vr;

use anyhow::{Context, Result};
use rsp_core::settings::Settings;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Restarted by the updater: let the old copy exit first. It holds the
    // single-instance lock and the log file, and two copies would fight
    // over the playspace.
    let after_update = update::after_update_pid(&args);
    if let Some(pid) = after_update {
        update::wait_for_previous(pid);
    }
    let r = match args.first().map(String::as_str) {
        Some("--screenshot") => {
            init_logging(false);
            screenshots(Path::new(
                args.get(1).map(String::as_str).unwrap_or("screenshots"),
            ))
        }
        Some("--version") => {
            println!("{}", update::version_line());
            Ok(())
        }
        // Started by SteamVR, a setting says whether the window opens. An
        // update puts back what was there.
        _ => {
            let by_steamvr = after_update.is_none() && procs::started_by_steamvr();
            let window = args.iter().any(|a| a == update::WINDOW_ARG)
                || (after_update.is_none() && !by_steamvr);
            run_app(after_update.is_some(), window, by_steamvr)
        }
    };
    if let Err(e) = r {
        tracing::error!("{e:#}");
        std::process::exit(1);
    }
}

/// `window`: open the desktop window whatever the settings say.
fn run_app(after_update: bool, window: bool, by_steamvr: bool) -> Result<()> {
    // After an update the old copy may still be letting go of the lock
    // (it waited up to 15 s already): keep trying a little longer.
    let mut tries = if after_update { 40 } else { 1 };
    let _one = loop {
        match single_instance() {
            Some(h) => break h,
            None if tries > 1 => {
                tries -= 1;
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            // No log: the file is the running copy's.
            None => {
                if window {
                    control::show_running_window();
                }
                return Ok(());
            }
        }
    };
    init_logging(true);
    // The exe an update replaced (it couldn't be deleted while running).
    update::cleanup_after_update();
    let path = Settings::path();
    let first_run = !path.exists();
    let mut s = Settings::load(&path);
    tracing::info!(
        "{} starting{}; settings {}",
        update::version_line(),
        if after_update { " after an update" } else { "" },
        path.display()
    );
    let before = s.clone();
    let updated = start_updates(&mut s.updates);
    if s.grab.upgrade() {
        tracing::info!("grab settings brought up to date: turn with your wrist off");
    }
    // Switching from OpenVR Advanced Settings: bring its settings over once.
    let mut note = None;
    if first_run {
        if let Some(r) = import_ovras(&mut s) {
            note = Some(format!(
                "Brought over your OpenVR Advanced Settings ({} saved offsets)",
                r.profiles
            ));
        }
    }
    if s != before {
        if let Err(e) = s.save(&path) {
            tracing::warn!("saving settings: {e:#}");
        }
    }
    let window = window || (by_steamvr && s.window.with_steamvr);
    let mut updater = update::Updater::new(update::Mode::of_this_build());
    updater.state.updated = updated;
    let ses = session::Session {
        path,
        s,
        note,
        updater,
    };
    let (shared, ctl) = (
        Arc::new(shared::Shared::default()),
        Arc::new(control::Control::default()),
    );
    shared.set_window_open(window);
    shared.set_with_steamvr(by_steamvr || (after_update && procs::steamvr_running()));
    // Later launches by hand open this copy's window.
    #[cfg(windows)]
    let signal = control::ShowSignal::create(control::SHOW_EVENT);
    #[cfg(not(windows))]
    let signal = control::ShowSignal::create(&control::socket_path());
    if let Some(s) = signal {
        s.forward_to(ctl.clone());
    }
    // The window needs the main thread; SteamVR gets its own.
    let (sh, c) = (shared.clone(), ctl.clone());
    let steamvr = std::thread::Builder::new()
        .name("steamvr".into())
        .spawn(move || {
            let r = session::run(ses, &sh, &c);
            end_for_sure(r.is_ok());
            r
        })
        .context("starting the SteamVR thread")?;
    let window = desktop::run(shared, ctl.clone(), window);
    ctl.leave();
    let r = steamvr
        .join()
        .unwrap_or_else(|_| Err(anyhow::anyhow!("the SteamVR thread crashed")));
    tracing::info!("clean exit");
    r.and(window)
}

/// Everything is saved and the window was told to leave. If it doesn't
/// (owner: still there minutes after SteamVR had closed), end anyway.
fn end_for_sure(ok: bool) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(5));
        tracing::warn!("the window didn't leave in 5 s: ending anyway");
        std::process::exit(i32::from(!ok));
    });
}

/// At start: bring older update settings to the plug & play defaults
/// once (test builds following this build's channel), and note which
/// version runs. Returns this version when it's the first run of it
/// (an update just happened). Local builds never say "Updated".
fn start_updates(u: &mut rsp_core::settings::UpdatesCfg) -> Option<String> {
    if u.migrate(update::is_prerelease_build()) {
        tracing::info!(
            "update settings brought up to date: checks on, automatic installs on, test builds {}",
            if u.prereleases { "on" } else { "off" }
        );
    }
    if update::is_dev_build() {
        return None;
    }
    let v = u.note_version(update::CURRENT)?;
    tracing::info!("first start of {v}");
    Some(v)
}

/// Import OpenVR Advanced Settings' settings into `s`, if it has any.
pub fn import_ovras(s: &mut Settings) -> Option<rsp_core::migrate::Report> {
    use rsp_core::migrate;
    let p = migrate::ovras_ini()?;
    let text = std::fs::read_to_string(&p)
        .map_err(|e| tracing::warn!("reading {}: {e}", p.display()))
        .ok()?;
    let r = migrate::import(&migrate::Ini::parse(&text), s);
    tracing::info!(
        "imported from OpenVR Advanced Settings: {} settings, {} saved offsets",
        r.settings,
        r.profiles
    );
    Some(r)
}

/// Log to `%APPDATA%\RSPlayspace\rsplayspace.log` (Linux:
/// `~/.config/RSPlayspace/`; fresh each run) and stderr. `RUST_LOG` overrides
/// the level. `to_file`: only for the one copy that runs; starting a second
/// one used to empty the first one's log.
fn init_logging(to_file: bool) {
    use tracing_subscriber::{fmt, prelude::*, EnvFilter};
    let file = to_file
        .then(|| {
            let dir = Settings::dir();
            let _ = std::fs::create_dir_all(&dir);
            std::fs::File::create(dir.join("rsplayspace.log")).ok()
        })
        .flatten();
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new(
            // During the beta, rsp_core at debug: room-setup checks, grabs
            // and the dashboard, so a tester's log explains a bug report.
            // Local only (a few hundred KB an hour on a Steam Frame).
            "info,rsp_core=debug,wgpu_core=warn,wgpu_hal=warn,naga=warn",
        )
    });
    let reg = tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer().with_writer(std::io::stderr));
    match file {
        Some(f) => reg
            .with(
                fmt::layer()
                    .with_ansi(false)
                    .with_writer(std::sync::Mutex::new(f)),
            )
            .init(),
        None => reg.init(),
    }
}

/// Two copies would fight over the playspace: only the first one runs.
#[cfg(windows)]
fn single_instance() -> Option<windows::Win32::Foundation::HANDLE> {
    use windows::core::w;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    // SAFETY: a named mutex, held (never closed) for the process lifetime.
    unsafe {
        let h = CreateMutexW(None, true, w!("Local\\RSPlayspace.single-instance")).ok()?;
        let exists =
            GetLastError().err().map(|e| e.code()) == Some(ERROR_ALREADY_EXISTS.to_hresult());
        (!exists).then_some(h)
    }
}

/// Linux: an exclusive `flock` on `$XDG_RUNTIME_DIR/rsplayspace.lock` (else
/// a file in the config folder), held for the process lifetime and dropped
/// by the kernel when we exit, however we exit.
#[cfg(not(windows))]
fn single_instance() -> Option<std::fs::File> {
    let dir = control::runtime_dir();
    let _ = std::fs::create_dir_all(&dir);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("rsplayspace.lock"))
        .map_err(|e| tracing::warn!("single-instance lock: {e}"))
        .ok()?;
    match file.try_lock() {
        Ok(()) => Some(file),
        Err(std::fs::TryLockError::WouldBlock) => None,
        // A filesystem without locks: better to run than to refuse.
        Err(e) => {
            tracing::warn!("single-instance lock unavailable: {e}");
            Some(file)
        }
    }
}

/// Every tab as a PNG (store pictures, and checking the UI without VR).
fn screenshots(dir: &Path) -> Result<()> {
    use rsp_core::engine::Status;
    use rsp_core::space::Offset;
    std::fs::create_dir_all(dir)?;
    let g = gpu::Gpu::new()?;
    let mut s = Settings::default();
    // A beta build's settings after its first start.
    s.updates.migrate(true);
    s.offsets.profiles.push(rsp_core::settings::Profile {
        name: "Desk".into(),
        offset: Offset {
            pos: [-0.4, 0.0, 1.1],
            yaw: 0.5,
            ..Offset::ZERO
        },
    });
    for (name, pos, yaw) in [
        ("Couch", [1.2, 0.0, -0.6], -1.57),
        ("Cockpit", [0.0, -0.35, 0.4], 0.0),
    ] {
        s.offsets.profiles.push(rsp_core::settings::Profile {
            name: name.into(),
            offset: Offset {
                pos,
                yaw,
                ..Offset::ZERO
            },
        });
    }
    s.floor.last_fix = Some(0.023);
    s.warning.enabled = true;
    let status = Status {
        ready: true,
        turns: 1.6,
        note: "Floor moved -2.3 cm".into(),
        wall_distance: Some(0.65),
        walls_found: true,
        ..Default::default()
    };
    let offset = Offset {
        pos: [-0.3, 0.05, 1.2],
        yaw: 0.26,
        ..Offset::ZERO
    };
    // About as a GitHub build: up to date, a test build found and
    // downloading in the background, then installed and waiting for the
    // next start (with Restart now), and the first start after an update.
    let up_to_date = update::State {
        mode: update::Mode::Github,
        status: update::Status::UpToDate,
        install: update::Install::Idle,
        updated: None,
    };
    let found = update::State {
        status: update::Status::Available(update::Release {
            tag: "v0.1.0-beta.4".into(),
            url: format!("{}/tag/v0.1.0-beta.4", update::RELEASES_URL),
            prerelease: true,
            notes: "## What's new\n- Updates install by themselves".into(),
            exe_url: Some(String::new()),
            sha_url: Some(String::new()),
        }),
        install: update::Install::Downloading {
            done: 2_400_000,
            total: Some(6_100_000),
        },
        ..up_to_date.clone()
    };
    let installed = update::State {
        install: update::Install::Ready("v0.1.0-beta.4".into()),
        ..found.clone()
    };
    let updated = update::State {
        updated: Some("0.1.0-beta.4".into()),
        ..up_to_date.clone()
    };
    let tabs = [
        (ui::Tab::Move, "dashboard-move", &up_to_date),
        (ui::Tab::Turn, "dashboard-turn", &up_to_date),
        (ui::Tab::Floor, "dashboard-floor", &up_to_date),
        (ui::Tab::AutoTurn, "dashboard-autoturn", &up_to_date),
        (ui::Tab::Profiles, "dashboard-profiles", &up_to_date),
        (ui::Tab::About, "dashboard-about", &up_to_date),
        (ui::Tab::About, "dashboard-about-update", &found),
        (ui::Tab::About, "dashboard-about-installed", &installed),
        (ui::Tab::About, "dashboard-about-updated", &updated),
    ];
    let mut written: Vec<PathBuf> = Vec::new();
    for (tab, name, update) in tabs {
        // 1920 × 1080 (store size) with the dashboard's layout: the same
        // 1067 × 600 points as in VR, drawn at 1.8 px per point.
        let mut panel = gpu::Panel::new(&g, [1920, 1080], 1.8, false)?;
        let mut page = ui::Page::on(tab);
        let view = ui::View {
            status: &status,
            offset,
            measuring_floor: false,
            headset: "valve index",
            self_recentering: false,
            wireless: false,
            steam_frame: false,
            preview_only: false,
            update,
            sync: "Synced with your PC just now",
            ovras_settings: true,
            ovras_autolaunch: Some(false),
            steamvr: true,
            dashboard_open: true,
        };
        // Twice: egui lays out on the first frame.
        for _ in 0..2 {
            panel.render(&g, egui::RawInput::default(), |ctx| {
                page.show(ctx, &mut s, &view);
            });
        }
        let path = dir.join(format!("{name}.png"));
        write_png(&path, &panel, &g)?;
        written.push(path);
    }
    // The desktop window before SteamVR runs, at its first size.
    {
        let mut panel = gpu::Panel::new(&g, [1650, 1020], 1.5, false)?;
        let mut page = ui::Page::on(ui::Tab::Move);
        let snap = shared::Snap {
            update: up_to_date.clone(),
            ..Default::default()
        };
        for _ in 0..2 {
            panel.render(&g, egui::RawInput::default(), |ctx| {
                page.show(ctx, &mut s, &snap.view());
            });
        }
        let path = dir.join("desktop-window.png");
        write_png(&path, &panel, &g)?;
        written.push(path);
    }
    for p in written {
        println!("{}", p.display());
    }
    Ok(())
}

fn write_png(path: &Path, panel: &gpu::Panel, g: &gpu::Gpu) -> Result<()> {
    let rgba = panel.read_rgba(g);
    let f = std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), panel.size[0], panel.size[1]);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&rgba)?;
    Ok(())
}
