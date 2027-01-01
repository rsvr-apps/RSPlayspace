//! Updates (GitHub builds): asks GitHub Releases whether a newer
//! RSPlayspace exists and, with "Install updates automatically" on (the
//! default), downloads the new exe (Linux: the bare binary), checks its SHA-256 against the
//! release's checksum file and swaps it in on a background thread, no
//! click needed. It starts the next time SteamVR starts RSPlayspace (or
//! on "Restart now"): RSPlayspace never restarts itself mid-session, as
//! that would briefly drop the playspace offset. With automatic installs
//! off, a newer version is only offered. Steam builds don't use this
//! (Steam updates them); local builds never check.
//!
//! Taken from RSOverlay's updater (same author, MIT OR Apache-2.0), so the
//! RS apps update the same way.
//!
//! Privacy: anonymous HTTPS GETs to GitHub with a generic User-Agent.
//! Nothing about the user or their machine is sent.

use rsp_core::settings::UpdatesCfg;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// GitHub `owner/repo` the releases come from.
pub const REPO: &str = "rsvr-apps/RSPlayspace";

/// Every release page link must start with this (it's opened in the
/// browser, so a URL from the response is never trusted blindly).
pub const RELEASES_URL: &str = "https://github.com/rsvr-apps/RSPlayspace/releases";

/// Where testers report problems.
pub const ISSUES_URL: &str = "https://github.com/rsvr-apps/RSPlayspace/issues";

/// Owners whose release pages and downloads are trusted: the original
/// account, and the rsvr-apps organization the repository moves to.
/// Builds from before the move ask the old address, which GitHub
/// redirects; the releases it returns live under rsvr-apps.
pub const OWNERS: [&str; 2] = ["affectioned", "rsvr-apps"];

/// The platforms a release carries a bare program for. Asset names end in
/// `-windows-x64.exe` / `-linux-x64` (each with a `.sha256` next to it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Windows,
    Linux,
}

/// ELF e_machine of this build's CPU.
const ELF_MACHINE: u8 = if cfg!(target_arch = "aarch64") {
    0xB7
} else {
    0x3E
};

/// What this build runs on (and so which release asset it updates from).
pub const THIS_OS: Os = if cfg!(windows) {
    Os::Windows
} else {
    Os::Linux
};

impl Os {
    /// Suffix of the bare program's asset name.
    pub fn program_suffix(self) -> &'static str {
        match self {
            Os::Windows => "-windows-x64.exe",
            // ARM Linux (the Steam Frame) has its own build.
            Os::Linux if cfg!(target_arch = "aarch64") => "-linux-arm64",
            Os::Linux => "-linux-x64",
        }
    }

    /// Does `bytes` look like a program of this OS (PE / ELF header)?
    pub fn is_program(self, bytes: &[u8]) -> bool {
        match self {
            Os::Windows => bytes.starts_with(b"MZ"),
            // ELF, built for this CPU: e_machine (byte 18) is 0xB7 for
            // aarch64, 0x3E for x86-64. Swapping in the other one would
            // leave a program that can't start.
            Os::Linux => bytes.starts_with(b"\x7fELF") && bytes.get(18) == Some(&ELF_MACHINE),
        }
    }
}

fn repo_name() -> &'static str {
    REPO.rsplit('/').next().unwrap_or(REPO)
}

/// This repository's releases list or one of its release pages, under
/// either owner.
pub fn is_release_page(u: &str) -> bool {
    OWNERS.iter().any(|o| {
        let base = format!("https://github.com/{o}/{}/releases", repo_name());
        u == base || u.starts_with(&format!("{base}/"))
    })
}

/// A release download of this repository, under either owner.
pub fn is_download(u: &str) -> bool {
    OWNERS.iter().any(|o| {
        u.starts_with(&format!(
            "https://github.com/{o}/{}/releases/download/",
            repo_name()
        ))
    })
}

/// This build's version: the release tag it was made from (stamped by the
/// release workflow, e.g. "0.1.0-beta.2"), else the Cargo version with
/// "-dev". Shown in the footer and About, and what the update check
/// compares against, so a beta build is told about the next beta.
pub const CURRENT: &str = match option_env!("RSP_VERSION") {
    Some(v) => v,
    None => concat!(env!("CARGO_PKG_VERSION"), "-dev"),
};

/// Short commit a release was built from (none for local builds).
pub const COMMIT: Option<&str> = option_env!("RSP_COMMIT");

/// This version's release notes (Markdown), built in by the release
/// workflow so "What's new" works offline.
pub const NOTES: Option<&str> = option_env!("RSP_NOTES");

/// Re-check this often while RSPlayspace runs.
pub const RECHECK: Duration = Duration::from_secs(6 * 60 * 60);

/// A build compiled locally (not by the release workflow): it never
/// checks for or installs updates, so it can't be "updated" over.
pub fn is_dev_build() -> bool {
    option_env!("RSP_VERSION").is_none()
}

/// This build is a pre-release (a `-beta.N` style tag, or a local
/// `-dev` build): test builds are on by default for it.
pub fn is_prerelease_build() -> bool {
    CURRENT.contains('-')
}

/// "RSPlayspace 0.1.0-beta.2 (d8843e6)": what to quote in a bug report.
pub fn version_line() -> String {
    match COMMIT {
        Some(c) => format!("RSPlayspace {CURRENT} ({c})"),
        None => format!("RSPlayspace {CURRENT}"),
    }
}

/// How this build gets updates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Local build: no checks.
    #[default]
    Dev,
    /// Steam build: Steam updates it.
    Steam,
    /// GitHub release build: checks GitHub and installs (automatically
    /// unless turned off).
    Github,
}

impl Mode {
    pub fn of_this_build() -> Mode {
        if cfg!(feature = "steam") {
            Mode::Steam
        } else if is_dev_build() {
            Mode::Dev
        } else {
            Mode::Github
        }
    }
}

/// Issue tracker "new issue" page with the version filled in.
pub fn new_issue_url() -> String {
    let body = format!(
        "**Version:** {}%0A**Headset:** %0A%0A**What happened:**%0A%0A**What I expected:**%0A",
        version_line()
    )
    .replace(' ', "%20");
    format!("{ISSUES_URL}/new?body={body}")
}

/// A published release newer than this build.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    /// Tag as published, e.g. "v0.2.0" or "v0.2.0-beta.1".
    pub tag: String,
    /// Release page (always passes [`is_release_page`]).
    pub url: String,
    /// A tester (pre-release) build.
    pub prerelease: bool,
    /// Release notes (Markdown), shown as "What's new".
    pub notes: String,
    /// The bare program for this OS + its `.sha256` (Windows: from
    /// v0.1.0-beta.2 on). `None`: this release can only be fetched from
    /// its page.
    pub exe_url: Option<String>,
    pub sha_url: Option<String>,
}

/// Semver-ish version: major.minor.patch plus an optional pre-release
/// suffix. A pre-release sorts *before* its final release
/// (0.2.0-beta.1 < 0.2.0), and pre-releases compare by their dotted
/// parts, numerically where both are numbers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub core: (u64, u64, u64),
    pub pre: Vec<String>,
}

impl Version {
    /// Parse "v1.2.3", "1.2.3" or "1.2.3-beta.4" (build metadata after
    /// `+` is ignored). `None` if it isn't a version.
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().trim_start_matches(['v', 'V']);
        let s = s.split('+').next()?;
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, p.split('.').map(str::to_string).collect()),
            None => (s, Vec::new()),
        };
        let mut it = core.split('.').map(|n| n.parse::<u64>().ok());
        let v = (it.next()??, it.next()??, it.next()??);
        if it.next().is_some() {
            return None;
        }
        Some(Self { core: v, pre })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering::*;
        self.core
            .cmp(&other.core)
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Equal,
                (true, false) => Greater,
                (false, true) => Less,
                (false, false) => {
                    for (a, b) in self.pre.iter().zip(&other.pre) {
                        let o = match (a.parse::<u64>(), b.parse::<u64>()) {
                            (Ok(x), Ok(y)) => x.cmp(&y),
                            (Ok(_), Err(_)) => Less,
                            (Err(_), Ok(_)) => Greater,
                            (Err(_), Err(_)) => a.cmp(b),
                        };
                        if o != Equal {
                            return o;
                        }
                    }
                    self.pre.len().cmp(&other.pre.len())
                }
            })
    }
}

/// From a GitHub `/releases` response (JSON array), the newest release
/// above `current`. Drafts are skipped; pre-releases only when
/// `prereleases` is on. Release pages that fail [`is_release_page`] are
/// rejected, and so are downloads that fail [`is_download`].
pub fn newest_from_json(json: &str, current: &str, prereleases: bool) -> Option<Release> {
    newest_for(THIS_OS, json, current, prereleases)
}

/// [`newest_from_json`] picking the assets of `os`.
pub fn newest_for(os: Os, json: &str, current: &str, prereleases: bool) -> Option<Release> {
    let list: serde_json::Value = serde_json::from_str(json).ok()?;
    let current = Version::parse(current)?;
    let text =
        |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    let flag = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_bool()).unwrap_or(false);
    list.as_array()?
        .iter()
        .filter(|r| !flag(r, "draft") && (prereleases || !flag(r, "prerelease")))
        .filter(|r| text(r, "html_url").is_some_and(|u| is_release_page(&u)))
        .filter_map(|r| Version::parse(&text(r, "tag_name")?).map(|v| (v, r)))
        .filter(|(v, _)| *v > current)
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, r)| {
            let assets = r
                .get("assets")
                .and_then(|a| a.as_array())
                .cloned()
                .unwrap_or_default();
            let asset = |suffix: &str| {
                assets.iter().find_map(|a| {
                    let name = text(a, "name")?;
                    let url = text(a, "browser_download_url")?;
                    (name.ends_with(suffix) && is_download(&url)).then_some(url)
                })
            };
            let exe_name = os.program_suffix();
            let (exe_url, sha_url) = (asset(exe_name), asset(&format!("{exe_name}.sha256")));
            let both = exe_url.is_some() && sha_url.is_some();
            Release {
                tag: text(r, "tag_name").unwrap_or_default(),
                url: text(r, "html_url").unwrap_or_default(),
                prerelease: flag(r, "prerelease"),
                notes: text(r, "body").unwrap_or_default(),
                exe_url: exe_url.filter(|_| both),
                sha_url: sha_url.filter(|_| both),
            }
        })
}

/// Largest API response accepted (the release list is a few tens of KB).
const MAX_BODY: usize = 2 << 20;

/// Largest exe we'll download.
const MAX_EXE: usize = 64 << 20;

/// Ask GitHub for the newest release above this build. Blocking (run it
/// off the VR loop); one request, 15 s timeouts.
pub fn check(prereleases: bool) -> anyhow::Result<Option<Release>> {
    let body = http_get(
        "api.github.com",
        &format!("/repos/{REPO}/releases?per_page=20"),
        MAX_BODY,
        &mut |_, _| {},
    )?;
    Ok(newest_from_json(
        &String::from_utf8(body)?,
        CURRENT,
        prereleases,
    ))
}

/// A download transport: (url, max bytes, progress) → body. Real
/// downloads use HTTPS to GitHub; tests pass a fake.
pub type Transport<'a> =
    dyn FnMut(&str, usize, &mut dyn FnMut(u64, Option<u64>)) -> anyhow::Result<Vec<u8>> + 'a;

/// Download `r`'s exe, reporting (bytes so far, total if known), and
/// check it against the release's SHA-256 file. Returns the verified
/// bytes; nothing is written to disk.
pub fn download(
    r: &Release,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> anyhow::Result<Vec<u8>> {
    download_via(r, &mut |url, max, p| get_url(url, max, p), progress)
}

/// [`download`] over any transport: URLs are checked against this repo's
/// release downloads *before* the transport is asked for them.
pub fn download_via(
    r: &Release,
    get: &mut Transport<'_>,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> anyhow::Result<Vec<u8>> {
    let (Some(exe_url), Some(sha_url)) = (&r.exe_url, &r.sha_url) else {
        anyhow::bail!("this release has no in-app download");
    };
    for u in [exe_url, sha_url] {
        anyhow::ensure!(is_download(u), "refusing to download from {u}");
    }
    let sha_text = String::from_utf8(get(sha_url, 4096, &mut |_, _| {})?)?;
    let want =
        parse_sha256(&sha_text).ok_or_else(|| anyhow::anyhow!("checksum file unreadable"))?;
    let bytes = get(exe_url, MAX_EXE, progress)?;
    let got = sha256(&bytes)?;
    anyhow::ensure!(got == want, "download is damaged (checksum mismatch)");
    anyhow::ensure!(
        THIS_OS.is_program(&bytes),
        "download isn't a program for this system"
    );
    Ok(bytes)
}

/// First 64-hex-digit token of a `sha256sum` / `certutil` style file.
fn parse_sha256(text: &str) -> Option<[u8; 32]> {
    let hex = text
        .split_whitespace()
        .find(|t| t.len() == 64 && t.chars().all(|c| c.is_ascii_hexdigit()))?;
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// The running program's path. Linux appends " (deleted)" to it once an
/// update has replaced the file, which isn't a path anyone can start.
pub fn current_exe() -> std::io::Result<std::path::PathBuf> {
    let exe = std::env::current_exe()?;
    Ok(strip_deleted(exe))
}

fn strip_deleted(exe: std::path::PathBuf) -> std::path::PathBuf {
    match exe.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(s) => std::path::PathBuf::from(s),
        None => exe,
    }
}

/// Where the new program is written before it replaces the running one:
/// next to it (a rename needs the same filesystem).
fn staging_path(exe: &std::path::Path) -> std::path::PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".new");
    exe.with_file_name(name)
}

/// Swap the running exe for `bytes`: the current one is renamed to
/// `rsplayspace.old.exe` (Windows allows renaming a running exe) and the
/// new one written in its place. On any failure the original is put back.
/// Linux: the new program is written next to it, made executable and
/// renamed over the running one (Linux lets a running program's file be
/// replaced; the old copy lives on until it exits).
pub fn install(bytes: &[u8]) -> anyhow::Result<()> {
    install_at(&current_exe()?, bytes)
}

/// [`install`] for any exe path (tests use a throwaway copy).
#[cfg(windows)]
pub fn install_at(exe: &std::path::Path, bytes: &[u8]) -> anyhow::Result<()> {
    let old = exe.with_extension("old.exe");
    let tmp = exe.with_extension("new.exe");
    std::fs::write(&tmp, bytes)
        .map_err(|e| anyhow::anyhow!("can't write next to {}: {e}", exe.display()))?;
    let _ = std::fs::remove_file(&old);
    if let Err(e) = std::fs::rename(exe, &old) {
        let _ = std::fs::remove_file(&tmp);
        anyhow::bail!("can't replace {}: {e}", exe.display());
    }
    if let Err(e) = std::fs::rename(&tmp, exe) {
        let _ = std::fs::rename(&old, exe);
        let _ = std::fs::remove_file(&tmp);
        anyhow::bail!("can't install the new version: {e}");
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn install_at(exe: &std::path::Path, bytes: &[u8]) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let tmp = staging_path(exe);
    let write = || -> std::io::Result<()> {
        std::fs::write(&tmp, bytes)?;
        // Keep the old file's mode (it may be group-executable, etc.),
        // and always executable by the owner.
        let mode = std::fs::metadata(exe)
            .map(|m| m.permissions().mode())
            .unwrap_or(0o755);
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode | 0o700))
    };
    if let Err(e) = write() {
        let _ = std::fs::remove_file(&tmp);
        anyhow::bail!("can't write next to {}: {e}", exe.display());
    }
    if let Err(e) = std::fs::rename(&tmp, exe) {
        let _ = std::fs::remove_file(&tmp);
        anyhow::bail!("can't install the new version: {e}");
    }
    Ok(())
}

/// Remove the previous exe left by an update (call at startup).
pub fn cleanup_after_update() {
    if let Ok(exe) = current_exe() {
        cleanup_at(&exe);
    }
}

/// [`cleanup_after_update`] for any exe path.
pub fn cleanup_at(exe: &std::path::Path) {
    let leftovers = if cfg!(windows) {
        [exe.with_extension("old.exe"), exe.with_extension("new.exe")]
    } else {
        [staging_path(exe), staging_path(exe)]
    };
    for leftover in leftovers {
        if std::fs::remove_file(&leftover).is_ok() {
            tracing::info!("removed {} (left by the last update)", leftover.display());
        }
    }
}

/// Open the desktop window at start, whoever started us.
pub const WINDOW_ARG: &str = "--window";

/// Start the (new) exe with this process's arguments plus
/// `--after-update <pid>`, so it waits for us to exit before starting
/// (two copies would fight over the playspace, and the single-instance
/// lock would turn the new one away). `window`: the desktop window is
/// open, so the new copy opens it again.
pub fn spawn_updated(window: bool) -> anyhow::Result<()> {
    let exe = current_exe()?;
    std::process::Command::new(exe)
        .args(restart_args(
            std::env::args().skip(1),
            std::process::id(),
            window,
        ))
        .spawn()?;
    Ok(())
}

/// The arguments the restarted copy gets: ours, minus any earlier
/// `--after-update <pid>` and `--window`, plus `--after-update <our pid>`
/// and `--window` if it's open now.
pub fn restart_args(
    args: impl IntoIterator<Item = String>,
    pid: u32,
    window: bool,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        if a == "--after-update" {
            it.next();
        } else if a != WINDOW_ARG {
            out.push(a);
        }
    }
    out.push("--after-update".into());
    out.push(pid.to_string());
    if window {
        out.push(WINDOW_ARG.into());
    }
    out
}

/// The pid after `--after-update`, if we were restarted by the updater.
pub fn after_update_pid(args: &[String]) -> Option<u32> {
    let i = args.iter().position(|a| a == "--after-update")?;
    args.get(i + 1)?.parse().ok()
}

/// `--after-update <pid>`: wait (up to 15 s) for the old process to exit.
pub fn wait_for_previous(pid: u32) {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
        };
        // SAFETY: a process handle we own and close.
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                WaitForSingleObject(h, 15_000);
                let _ = CloseHandle(h);
            }
        }
    }
    #[cfg(not(windows))]
    {
        // No pidfd without libc: /proc/<pid> exists until the process is gone.
        let proc = std::path::PathBuf::from(format!("/proc/{pid}"));
        let until = Instant::now() + Duration::from_secs(15);
        while proc.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// GET a full https:// URL (only this repo's release downloads).
fn get_url(
    url: &str,
    max: usize,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> anyhow::Result<Vec<u8>> {
    anyhow::ensure!(is_download(url), "refusing to download from {url}");
    let path = &url["https://github.com".len()..];
    http_get("github.com", path, max, progress)
}

#[cfg(windows)]
fn sha256(data: &[u8]) -> anyhow::Result<[u8; 32]> {
    use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
    let mut out = [0u8; 32];
    // SAFETY: CNG one-shot hash with the SHA-256 pseudo-handle (Win10+).
    let st = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) };
    anyhow::ensure!(st.is_ok(), "SHA-256 failed: {st:?}");
    Ok(out)
}

#[cfg(not(windows))]
fn sha256(data: &[u8]) -> anyhow::Result<[u8; 32]> {
    use sha2::{Digest, Sha256};
    Ok(Sha256::digest(data).into())
}

/// Open a release page in the default browser. Refuses anything that
/// isn't one of RSPlayspace's GitHub release pages.
pub fn open_release_page(url: &str) -> bool {
    if !is_release_page(url) {
        return false;
    }
    open_url(url);
    true
}

/// Open a new issue in the browser, with this build's version filled in.
pub fn open_issues() {
    open_url(&new_issue_url());
}

/// Open the folder with `rsplayspace.log` in the file manager.
pub fn open_logs_folder() {
    let dir = rsp_core::settings::Settings::dir();
    let _ = std::fs::create_dir_all(&dir);
    open_url(&dir.to_string_lossy());
}

/// Hand `target` to the shell on a short-lived thread: starting a browser
/// can take a moment, and the VR loop must not wait for it.
#[cfg(windows)]
fn open_url(target: &str) {
    let target = target.to_string();
    let _ = std::thread::Builder::new()
        .name("rsp-open".into())
        .spawn(move || {
            use windows::core::{w, HSTRING, PCWSTR};
            use windows::Win32::Foundation::HWND;
            use windows::Win32::System::Com::{
                CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
            };
            use windows::Win32::UI::Shell::ShellExecuteW;
            use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
            // SAFETY: COM set up for this thread as ShellExecute asks; valid,
            // NUL-terminated wide strings for the call's duration.
            let r = unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
                ShellExecuteW(
                    HWND(0),
                    w!("open"),
                    &HSTRING::from(target.as_str()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_SHOWNORMAL,
                )
            };
            if r.0 <= 32 {
                tracing::warn!("couldn't open {target} (shell error {})", r.0);
            }
        });
}

/// Linux: `xdg-open` (the desktop's default browser / file manager).
#[cfg(not(windows))]
fn open_url(target: &str) {
    let target = target.to_string();
    let _ = std::thread::Builder::new()
        .name("rsp-open".into())
        .spawn(move || {
            // SteamVR starts overlay apps with its own runtime libraries on
            // LD_LIBRARY_PATH, which can break the browser we start.
            let r = std::process::Command::new("xdg-open")
                .arg(&target)
                .env_remove("LD_LIBRARY_PATH")
                .env_remove("LD_PRELOAD")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            match r {
                // Reaped here so no zombie is left behind.
                Ok(mut child) => {
                    let _ = child.wait();
                }
                Err(e) => tracing::warn!("couldn't open {target} (is xdg-open installed?): {e}"),
            }
        });
}

/// HTTPS GET `host` + `path` (redirects followed, e.g. to GitHub's
/// download CDN), up to `max` bytes, reporting progress.
#[cfg(windows)]
fn http_get(
    host: &str,
    path: &str,
    max: usize,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> anyhow::Result<Vec<u8>> {
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Networking::WinHttp::*;

    struct H(*mut core::ffi::c_void);
    impl Drop for H {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: a handle WinHTTP gave us, closed once.
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }
    let nonnull = |h: *mut core::ffi::c_void, what: &str| -> anyhow::Result<H> {
        anyhow::ensure!(!h.is_null(), "{what}: {}", std::io::Error::last_os_error());
        Ok(H(h))
    };

    // SAFETY: plain WinHTTP calls; every handle is owned by an `H` and
    // closed in reverse order; buffers outlive the calls using them.
    unsafe {
        let session = nonnull(
            WinHttpOpen(
                w!("RSPlayspace"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ),
            "WinHttpOpen",
        )?;
        WinHttpSetTimeouts(session.0, 5_000, 5_000, 15_000, 15_000)?;
        let conn = nonnull(
            WinHttpConnect(
                session.0,
                &HSTRING::from(host),
                INTERNET_DEFAULT_HTTPS_PORT,
                0,
            ),
            "WinHttpConnect",
        )?;
        let req = nonnull(
            WinHttpOpenRequest(
                conn.0,
                w!("GET"),
                &HSTRING::from(path),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            ),
            "WinHttpOpenRequest",
        )?;
        let headers: Vec<u16> =
            "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n"
                .encode_utf16()
                .collect();
        WinHttpSendRequest(req.0, Some(&headers), None, 0, 0, 0)?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut())?;
        let mut status = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut _),
            &mut len,
            std::ptr::null_mut(),
        )?;
        anyhow::ensure!(status == 200, "{host} answered HTTP {status}");
        // Content-Length, when the server sends it (for the progress bar).
        let mut total = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        let total = WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut total as *mut u32 as *mut _),
            &mut len,
            std::ptr::null_mut(),
        )
        .ok()
        .map(|()| u64::from(total));
        let mut body = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        progress(0, total);
        loop {
            let mut read = 0u32;
            WinHttpReadData(
                req.0,
                buf.as_mut_ptr() as *mut _,
                buf.len() as u32,
                &mut read,
            )?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&buf[..read as usize]);
            anyhow::ensure!(body.len() <= max, "response too large");
            progress(body.len() as u64, total);
        }
        Ok(body)
    }
}

/// Linux: ureq over rustls with the bundled Mozilla roots. HTTPS only,
/// redirects followed (to GitHub's download CDN), 5 s to connect, 15 s
/// without data, 5 minutes in all.
#[cfg(not(windows))]
fn http_get(
    host: &str,
    path: &str,
    max: usize,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> anyhow::Result<Vec<u8>> {
    use std::io::Read;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .user_agent("RSPlayspace")
        .https_only(true)
        .max_redirects(5)
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_per_read(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(300)))
        .build()
        .into();
    let mut resp = agent
        .get(format!("https://{host}{path}"))
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .call()
        .map_err(|e| anyhow::anyhow!("{host}: {e}"))?;
    anyhow::ensure!(
        resp.status().as_u16() == 200,
        "{host} answered HTTP {}",
        resp.status().as_u16()
    );
    let total = resp.body().content_length();
    let mut reader = resp.body_mut().as_reader();
    let mut body = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    progress(0, total);
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&buf[..n]);
        anyhow::ensure!(body.len() <= max, "response too large");
        progress(body.len() as u64, total);
    }
    Ok(body)
}

// ── The background worker ─────────────────────────────────────────────

/// What the last check found.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Failed(String),
}

/// In-app install, step by step.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Install {
    #[default]
    Idle,
    Downloading {
        done: u64,
        total: Option<u64>,
    },
    Installing,
    /// Installed; takes effect on restart.
    Ready(String),
    Failed(String),
}

/// What the dashboard shows about updates.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub mode: Mode,
    pub status: Status,
    pub install: Install,
    /// This run is the first of a new version (said once: "Updated to").
    pub updated: Option<String>,
}

impl State {
    /// The release to offer: found, and not the one the user skipped.
    pub fn offered<'a>(&'a self, prefs: &UpdatesCfg) -> Option<&'a Release> {
        match &self.status {
            Status::Available(r) if r.tag != prefs.skipped => Some(r),
            _ => None,
        }
    }

    /// A version installed this run, waiting for the next start.
    pub fn installed(&self) -> Option<&str> {
        match &self.install {
            Install::Ready(tag) => Some(tag),
            _ => None,
        }
    }
}

/// What the worker does over the network and on disk. The app uses
/// [`Backend::real`]; tests pass a fake release server and a throwaway exe.
pub struct Backend {
    /// (test builds too?) → the newest release above this build.
    pub check: Box<CheckFn>,
    /// Download and verify (see [`download`]).
    pub download: Box<DownloadFn>,
    /// Swap the verified bytes in (see [`install`]).
    pub install: Box<InstallFn>,
}

pub type CheckFn = dyn Fn(bool) -> anyhow::Result<Option<Release>> + Send + Sync;
pub type DownloadFn =
    dyn Fn(&Release, &mut dyn FnMut(u64, Option<u64>)) -> anyhow::Result<Vec<u8>> + Send + Sync;
pub type InstallFn = dyn Fn(&[u8]) -> anyhow::Result<()> + Send + Sync;

impl Backend {
    pub fn real() -> Backend {
        Backend {
            check: Box::new(check),
            download: Box::new(download),
            install: Box::new(install),
        }
    }
}

#[derive(Default)]
struct Shared {
    status: Mutex<Status>,
    /// A check is wanted (with pre-releases or not).
    request: Mutex<Option<bool>>,
    install: Mutex<Install>,
    install_request: Mutex<Option<Release>>,
}

fn set<T>(slot: &Mutex<T>, v: T) {
    if let Ok(mut s) = slot.lock() {
        *s = v;
    }
}

fn get<T: Clone + Default>(slot: &Mutex<T>) -> T {
    slot.lock().map(|s| s.clone()).unwrap_or_default()
}

/// Checks at start, every [`RECHECK`], on "Check now" and when "Include
/// test builds" changes. A newer version found is installed straight away
/// with "Install updates automatically" on, else when the user clicks
/// Install. Never restarts RSPlayspace: the new version starts next time.
/// The network work happens on its own thread: [`Updater::tick`] only
/// reads what it found.
pub struct Updater {
    pub state: State,
    shared: Option<Arc<Shared>>,
    last_request: Option<Instant>,
    checked_with: Option<bool>,
    check_now: bool,
    /// The release an automatic install was started for since the last
    /// check: one try per check, so a failure is retried at the next one.
    auto_tried: Option<String>,
}

impl Updater {
    /// A worker thread only for GitHub builds.
    pub fn new(mode: Mode) -> Updater {
        Updater::with_backend(mode, Backend::real())
    }

    /// [`Updater::new`] over any backend (tests fake GitHub and the exe).
    pub fn with_backend(mode: Mode, backend: Backend) -> Updater {
        let shared = (mode == Mode::Github).then(|| {
            let shared = Arc::new(Shared::default());
            spawn_worker(&shared, backend);
            shared
        });
        Updater {
            state: State {
                mode,
                ..Default::default()
            },
            shared,
            last_request: None,
            checked_with: None,
            check_now: false,
            auto_tried: None,
        }
    }

    pub fn check_now(&mut self) {
        self.check_now = true;
    }

    /// Download and swap in the offered release (the Install button, or
    /// [`Updater::tick`] with automatic installs on). Not again once a
    /// version is installed this run.
    pub fn install(&mut self, prefs: &UpdatesCfg) {
        let (Some(s), Some(r)) = (&self.shared, self.state.offered(prefs)) else {
            return;
        };
        if matches!(
            self.state.install,
            Install::Downloading { .. } | Install::Installing | Install::Ready(_)
        ) {
            return;
        }
        set(
            &s.install,
            Install::Downloading {
                done: 0,
                total: None,
            },
        );
        set(&s.install_request, Some(r.clone()));
        self.state.install = Install::Downloading {
            done: 0,
            total: None,
        };
    }

    /// Ask for a check when one is due; pick up what the worker found and,
    /// with automatic installs on, start installing it. True when anything
    /// the dashboard shows changed.
    pub fn tick(&mut self, prefs: &UpdatesCfg) -> bool {
        let Some(s) = &self.shared else {
            return false;
        };
        let pre = prefs.prereleases;
        let due = (prefs.check && self.last_request.is_none_or(|t| t.elapsed() >= RECHECK))
            || (prefs.check && self.checked_with.is_some_and(|p| p != pre));
        if std::mem::take(&mut self.check_now) || due {
            self.last_request = Some(Instant::now());
            self.checked_with = Some(pre);
            self.auto_tried = None;
            set(&s.request, Some(pre));
            // Shown straight away, not when the worker wakes up.
            set(&s.status, Status::Checking);
        }
        let before = self.state.clone();
        self.state.status = get(&s.status);
        self.state.install = get(&s.install);
        if prefs.auto_install {
            self.auto_install(prefs);
        }
        before != self.state
    }

    /// Install what the check found, once per check; not while an install
    /// runs or after one finished this run.
    fn auto_install(&mut self, prefs: &UpdatesCfg) {
        let Some(r) = self.state.offered(prefs) else {
            return;
        };
        if r.exe_url.is_none()
            || self.auto_tried.as_deref() == Some(r.tag.as_str())
            || !matches!(self.state.install, Install::Idle | Install::Failed(_))
        {
            return;
        }
        tracing::info!("installing {} automatically", r.tag);
        self.auto_tried = Some(r.tag.clone());
        self.install(prefs);
    }
}

fn spawn_worker(shared: &Arc<Shared>, backend: Backend) {
    let weak = Arc::downgrade(shared);
    let _ = std::thread::Builder::new()
        .name("rsp-updates".into())
        .spawn(move || {
            // Ends when the Updater is dropped.
            while let Some(s) = weak.upgrade() {
                let req = s.request.lock().ok().and_then(|mut r| r.take());
                if let Some(pre) = req {
                    let result = match (backend.check)(pre) {
                        Ok(Some(r)) => {
                            tracing::info!("update available: {}", r.tag);
                            Status::Available(r)
                        }
                        Ok(None) => Status::UpToDate,
                        Err(e) => {
                            tracing::info!("update check failed: {e:#}");
                            Status::Failed(e.to_string())
                        }
                    };
                    set(&s.status, result);
                }
                let install = s.install_request.lock().ok().and_then(|mut r| r.take());
                if let Some(r) = install {
                    run_install(
                        &s.install,
                        &r,
                        |r, p| (backend.download)(r, p),
                        |b| (backend.install)(b),
                    );
                }
                drop(s);
                std::thread::sleep(Duration::from_millis(300));
            }
        });
}

/// The install steps, with the download / swap passed in (tests fake
/// them; the app uses the real ones).
fn run_install(
    state: &Mutex<Install>,
    r: &Release,
    download: impl FnOnce(&Release, &mut dyn FnMut(u64, Option<u64>)) -> anyhow::Result<Vec<u8>>,
    install: impl FnOnce(&[u8]) -> anyhow::Result<()>,
) {
    let result = download(r, &mut |done, total| {
        set(state, Install::Downloading { done, total })
    })
    .and_then(|bytes| {
        set(state, Install::Installing);
        install(&bytes)
    });
    match result {
        Ok(()) => {
            tracing::info!("update {} installed; restart to finish", r.tag);
            set(state, Install::Ready(r.tag.clone()));
        }
        Err(e) => {
            tracing::warn!("update {} failed: {e:#}", r.tag);
            set(state, Install::Failed(e.to_string()));
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn both_owners_are_trusted_and_nobody_else() {
        let name = repo_name();
        for o in ["affectioned", "rsvr-apps"] {
            assert!(is_release_page(&format!(
                "https://github.com/{o}/{name}/releases/tag/v1.0.0"
            )));
            assert!(is_release_page(&format!(
                "https://github.com/{o}/{name}/releases"
            )));
            assert!(is_download(&format!(
                "https://github.com/{o}/{name}/releases/download/v1.0.0/x.exe"
            )));
        }
        assert!(!is_release_page(&format!(
            "https://github.com/evil/{name}/releases/tag/v1.0.0"
        )));
        assert!(!is_release_page(&format!(
            "https://github.com/rsvr-apps/{name}Evil/releases/tag/v1"
        )));
        assert!(!is_download(&format!(
            "https://github.com/evil/{name}/releases/download/v1/x.exe"
        )));
        assert!(!is_download("https://evil.example/x.exe"));
    }
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    const PAGE: &str = "https://github.com/rsvr-apps/RSPlayspace/releases/tag";
    const DL: &str = "https://github.com/rsvr-apps/RSPlayspace/releases/download";

    #[test]
    fn versions_order_like_semver() {
        assert!(v("v0.2.0") > v("0.1.9"));
        assert!(v("0.2.0") > v("0.2.0-beta.3"));
        assert!(v("0.2.0-beta.10") > v("0.2.0-beta.9"));
        assert!(v("0.2.0-rc.1") > v("0.2.0-beta.9"));
        assert!(v("1.0.0") == v("v1.0.0+build.5"));
        assert!(Version::parse("nightly").is_none());
        assert!(Version::parse("1.2").is_none());
        assert!(Version::parse("1.2.3.4").is_none());
    }

    #[test]
    fn beta_builds_are_offered_the_next_beta() {
        // Comparing against the bare Cargo version ("0.1.0") would hide
        // every 0.1.0-beta.N from beta testers.
        let list = format!(
            r#"[{{"tag_name":"v0.1.0-beta.2","html_url":"{PAGE}/v0.1.0-beta.2","prerelease":true}}]"#
        );
        assert!(newest_from_json(&list, "0.1.0-beta.1", true).is_some());
        assert!(newest_from_json(&list, "0.1.0", true).is_none());
    }

    fn list() -> String {
        format!(
            r#"[
            {{"tag_name":"v0.3.0-beta.1","html_url":"{PAGE}/v0.3.0-beta.1","draft":false,"prerelease":true}},
            {{"tag_name":"v0.2.0","html_url":"{PAGE}/v0.2.0","draft":false,"prerelease":false}},
            {{"tag_name":"v9.0.0","html_url":"{PAGE}/v9.0.0","draft":true,"prerelease":false}},
            {{"tag_name":"v8.0.0","html_url":"https://evil.example/RSPlayspace/releases/tag/v8.0.0","prerelease":false}},
            {{"tag_name":"v0.1.0","html_url":"{PAGE}/v0.1.0","draft":false,"prerelease":false}}
        ]"#
        )
    }

    #[test]
    fn picks_the_newest_stable_unless_test_builds_are_on() {
        assert_eq!(
            newest_from_json(&list(), "0.1.0", false).unwrap().tag,
            "v0.2.0"
        );
        let beta = newest_from_json(&list(), "0.1.0", true).unwrap();
        assert_eq!(beta.tag, "v0.3.0-beta.1");
        assert!(beta.prerelease);
    }

    #[test]
    fn nothing_newer_drafts_and_foreign_pages_ignored() {
        // v9 is a draft, v8's page is off-site: neither is offered.
        assert_eq!(newest_from_json(&list(), "0.2.0", false), None);
        assert_eq!(newest_from_json("not json", "0.1.0", true), None);
        assert_eq!(newest_from_json("{}", "0.1.0", true), None);
    }

    #[test]
    fn assets_and_notes_come_only_from_this_repo() {
        let list = format!(
            r#"[{{"tag_name":"v9.0.0","html_url":"{PAGE}/v9.0.0","body":"New\n- thing","assets":[
                {{"name":"RSPlayspace-v9.0.0-windows-x64.zip","browser_download_url":"{DL}/v9.0.0/RSPlayspace-v9.0.0-windows-x64.zip"}},
                {{"name":"RSPlayspace-v9.0.0-windows-x64.exe","browser_download_url":"{DL}/v9.0.0/RSPlayspace-v9.0.0-windows-x64.exe"}},
                {{"name":"RSPlayspace-v9.0.0-windows-x64.exe.sha256","browser_download_url":"{DL}/v9.0.0/RSPlayspace-v9.0.0-windows-x64.exe.sha256"}}]}},
              {{"tag_name":"v8.0.0","html_url":"{PAGE}/v8.0.0","assets":[
                {{"name":"RSPlayspace-v8.0.0-windows-x64.exe","browser_download_url":"https://evil.example/x.exe"}},
                {{"name":"RSPlayspace-v8.0.0-windows-x64.exe.sha256","browser_download_url":"{DL}/v8.0.0/x.sha256"}}]}}]"#
        );
        let r = newest_for(Os::Windows, &list, "1.0.0", false).unwrap();
        assert_eq!(r.tag, "v9.0.0");
        assert!(r.notes.contains("thing"));
        assert_eq!(
            r.exe_url.as_deref(),
            Some(&*format!("{DL}/v9.0.0/RSPlayspace-v9.0.0-windows-x64.exe"))
        );
        assert!(r.sha_url.as_deref().unwrap().ends_with(".exe.sha256"));
        // An off-site exe means no in-app install at all for that release
        // (its page is still offered).
        let r8 = newest_for(
            Os::Windows,
            &list.replace("v9.0.0", "v7.0.0"),
            "1.0.0",
            false,
        )
        .unwrap();
        assert_eq!(r8.tag, "v8.0.0");
        assert!(r8.exe_url.is_none() && r8.sha_url.is_none());
        // The Windows-only release has nothing in-app for Linux (the page
        // is still offered).
        let linux = newest_for(Os::Linux, &list, "1.0.0", false).unwrap();
        assert_eq!(linux.tag, "v9.0.0");
        assert!(linux.exe_url.is_none() && linux.sha_url.is_none());
    }

    #[test]
    fn linux_takes_the_bare_binary_not_the_tarball_or_the_exe() {
        let list = format!(
            r#"[{{"tag_name":"v9.0.0","html_url":"{PAGE}/v9.0.0","assets":[
                {{"name":"RSPlayspace-v9.0.0-windows-x64.exe","browser_download_url":"{DL}/v9.0.0/RSPlayspace-v9.0.0-windows-x64.exe"}},
                {{"name":"RSPlayspace-v9.0.0-windows-x64.exe.sha256","browser_download_url":"{DL}/v9.0.0/RSPlayspace-v9.0.0-windows-x64.exe.sha256"}},
                {{"name":"RSPlayspace-v9.0.0-linux-x64.tar.gz","browser_download_url":"{DL}/v9.0.0/RSPlayspace-v9.0.0-linux-x64.tar.gz"}},
                {{"name":"RSPlayspace-v9.0.0-linux-x64.tar.gz.sha256","browser_download_url":"{DL}/v9.0.0/RSPlayspace-v9.0.0-linux-x64.tar.gz.sha256"}},
                {{"name":"RSPlayspace-v9.0.0-linux-x64.sha256","browser_download_url":"{DL}/v9.0.0/RSPlayspace-v9.0.0-linux-x64.sha256"}},
                {{"name":"RSPlayspace-v9.0.0-linux-x64","browser_download_url":"{DL}/v9.0.0/RSPlayspace-v9.0.0-linux-x64"}},
                {{"name":"RSPlayspace-v9.0.0-linux-arm64.sha256","browser_download_url":"{DL}/v9.0.0/RSPlayspace-v9.0.0-linux-arm64.sha256"}},
                {{"name":"RSPlayspace-v9.0.0-linux-arm64","browser_download_url":"{DL}/v9.0.0/RSPlayspace-v9.0.0-linux-arm64"}}]}}]"#
        );
        // This CPU's Linux build: -linux-x64 on x86_64, -linux-arm64 on ARM
        // (the Steam Frame), never the other one.
        let suffix = Os::Linux.program_suffix();
        let l = newest_for(Os::Linux, &list, "1.0.0", false).unwrap();
        assert_eq!(
            l.exe_url.as_deref(),
            Some(&*format!("{DL}/v9.0.0/RSPlayspace-v9.0.0{suffix}"))
        );
        assert_eq!(
            l.sha_url.as_deref(),
            Some(&*format!("{DL}/v9.0.0/RSPlayspace-v9.0.0{suffix}.sha256"))
        );
        let w = newest_for(Os::Windows, &list, "1.0.0", false).unwrap();
        assert!(w.exe_url.unwrap().ends_with("-windows-x64.exe"));
    }

    #[test]
    fn programs_are_told_apart_by_their_header() {
        assert!(Os::Windows.is_program(b"MZ\x90\0"));
        assert!(!Os::Windows.is_program(b"\x7fELF\x02"));
        let elf = |machine: u8| {
            let mut h = b"\x7fELF\x02\x01".to_vec();
            h.resize(20, 0);
            h[18] = machine;
            h
        };
        assert!(Os::Linux.is_program(&elf(ELF_MACHINE)));
        let other = if ELF_MACHINE == 0xB7 { 0x3E } else { 0xB7 };
        assert!(
            !Os::Linux.is_program(&elf(other)),
            "an ELF for the other CPU"
        );
        assert!(!Os::Linux.is_program(b"MZ\x90\0"));
        assert!(!Os::Linux.is_program(b"<html>"));
    }

    #[test]
    fn a_replaced_linux_exe_path_is_cleaned_and_staging_sits_next_to_it() {
        use std::path::PathBuf;
        assert_eq!(
            strip_deleted(PathBuf::from("/opt/rsp/rsplayspace (deleted)")),
            PathBuf::from("/opt/rsp/rsplayspace")
        );
        assert_eq!(
            strip_deleted(PathBuf::from("/opt/rsp/rsplayspace")),
            PathBuf::from("/opt/rsp/rsplayspace")
        );
        assert_eq!(
            staging_path(&PathBuf::from("/opt/rsp/rsplayspace")),
            PathBuf::from("/opt/rsp/rsplayspace.new")
        );
    }

    /// Linux only (it runs in CI): download verified against a fake
    /// server, written next to the exe, executable, renamed over it.
    #[cfg(unix)]
    #[test]
    fn linux_download_verify_and_swap() {
        use std::os::unix::fs::PermissionsExt;
        let mut elf = b"\x7fELF".to_vec();
        elf.extend((0..100_000u32).map(|i| (i % 241) as u8));
        elf[18] = ELF_MACHINE;
        let hex: String = sha256(&elf)
            .unwrap()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let sha = format!("{hex}  RSPlayspace-v9.9.9-linux-x64\n");
        let r = Release {
            tag: "v9.9.9".into(),
            url: format!("{PAGE}/v9.9.9"),
            prerelease: true,
            notes: String::new(),
            exe_url: Some(format!("{DL}/v9.9.9/RSPlayspace-v9.9.9-linux-x64")),
            sha_url: Some(format!("{DL}/v9.9.9/RSPlayspace-v9.9.9-linux-x64.sha256")),
        };
        let mut serve = |url: &str, _max: usize, _p: &mut dyn FnMut(u64, Option<u64>)| {
            Ok(if url.ends_with(".sha256") {
                sha.clone().into_bytes()
            } else {
                elf.clone()
            })
        };
        let bytes = download_via(&r, &mut serve, &mut |_, _| {}).unwrap();
        assert_eq!(bytes, elf);
        // A damaged download and a Windows exe are both refused.
        let mut bad = |url: &str, _max: usize, _p: &mut dyn FnMut(u64, Option<u64>)| {
            Ok(if url.ends_with(".sha256") {
                sha.clone().into_bytes()
            } else {
                b"\x7fELF damaged".to_vec()
            })
        };
        assert!(download_via(&r, &mut bad, &mut |_, _| {}).is_err());

        let dir = std::env::temp_dir().join(format!("rsp-updater-linux-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("rsplayspace");
        std::fs::write(&exe, b"\x7fELF old").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        install_at(&exe, &bytes).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), elf);
        let mode = std::fs::metadata(&exe).unwrap().permissions().mode();
        assert!(mode & 0o100 != 0, "owner-executable, got {mode:o}");
        assert!(!staging_path(&exe).exists());
        // A leftover staging file from an interrupted update is swept.
        std::fs::write(staging_path(&exe), b"x").unwrap();
        cleanup_at(&exe);
        assert!(!staging_path(&exe).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_skipped_version_is_not_offered_but_the_next_one_is() {
        let r = newest_from_json(&list(), "0.1.0", true).unwrap();
        let st = State {
            mode: Mode::Github,
            status: Status::Available(r),
            install: Install::Idle,
            updated: None,
        };
        let mut prefs = UpdatesCfg::default();
        assert_eq!(st.offered(&prefs).unwrap().tag, "v0.3.0-beta.1");
        prefs.skipped = "v0.3.0-beta.1".into();
        assert!(st.offered(&prefs).is_none());
        prefs.skipped = "v0.2.0".into();
        assert!(st.offered(&prefs).is_some());
    }

    #[test]
    fn checksum_files_parse() {
        let h = "a".repeat(64);
        assert_eq!(
            parse_sha256(&format!("{h}  rsplayspace.exe\n")).unwrap(),
            [0xaa; 32]
        );
        assert_eq!(
            parse_sha256(&format!("{} *x.exe", "AB".repeat(32))).unwrap(),
            [0xab; 32]
        );
        assert!(parse_sha256("nope").is_none());
    }

    #[test]
    fn sha256_matches_the_known_vector() {
        // SHA-256("abc").
        let d = sha256(b"abc").unwrap();
        assert_eq!(d[..4], [0xba, 0x78, 0x16, 0xbf]);
        assert_eq!(d[28..], [0xf2, 0x00, 0x15, 0xad]);
    }

    #[test]
    fn downloads_refuse_other_hosts() {
        assert!(get_url("https://evil.example/x.exe", 10, &mut |_, _| {}).is_err());
        assert!(get_url(
            "https://github.com/rsvr-apps/RSOverlay/releases/download/v1/x.exe",
            10,
            &mut |_, _| {}
        )
        .is_err());
    }

    #[test]
    fn release_pages_only_from_this_repo() {
        assert!(!open_release_page("https://evil.example/"));
        assert!(!open_release_page(
            "https://github.com/rsvr-apps/RSPlayspace/releasesX"
        ));
    }

    #[test]
    fn issue_link_carries_the_version() {
        let u = new_issue_url();
        assert!(u.starts_with("https://github.com/rsvr-apps/RSPlayspace/issues/new?body="));
        assert!(u.contains(CURRENT));
        assert!(!u.contains(' '));
    }

    #[test]
    fn local_builds_never_check() {
        if is_dev_build() {
            assert!(CURRENT.ends_with("-dev"));
            if !cfg!(feature = "steam") {
                assert_eq!(Mode::of_this_build(), Mode::Dev);
            }
        }
        let mut u = Updater::new(Mode::Dev);
        assert!(!u.tick(&UpdatesCfg::default()));
        u.check_now();
        assert!(!u.tick(&UpdatesCfg::default()));
        assert_eq!(u.state.status, Status::Idle);
        let mut s = Updater::new(Mode::Steam);
        assert!(!s.tick(&UpdatesCfg::default()));
    }

    #[test]
    fn restart_args_carry_ours_and_replace_the_wait_pid() {
        let args = ["--x", "--after-update", "111", "--y"].map(String::from);
        let out = restart_args(args, 222, false);
        assert_eq!(
            out,
            ["--x", "--y", "--after-update", "222"].map(String::from)
        );
        assert_eq!(after_update_pid(&out), Some(222));
        // SteamVR starts us with no arguments.
        assert_eq!(
            restart_args(vec!["--window".into()], 7, false),
            ["--after-update", "7"].map(String::from)
        );
        // The window comes back if it's open now.
        assert_eq!(
            restart_args(Vec::new(), 7, true),
            ["--after-update", "7", "--window"].map(String::from)
        );
        assert_eq!(after_update_pid(&[]), None);
        assert_eq!(after_update_pid(&["--after-update".into()]), None);
        assert_eq!(
            after_update_pid(&["--after-update".into(), "x".into()]),
            None
        );
    }

    fn release() -> Release {
        Release {
            tag: "v9.9.9".into(),
            url: format!("{PAGE}/v9.9.9"),
            prerelease: true,
            notes: String::new(),
            exe_url: Some(format!("{DL}/v9.9.9/RSPlayspace-v9.9.9-windows-x64.exe")),
            sha_url: Some(format!(
                "{DL}/v9.9.9/RSPlayspace-v9.9.9-windows-x64.exe.sha256"
            )),
        }
    }

    #[test]
    fn install_walks_progress_then_ready() {
        let s = Mutex::new(Install::Idle);
        let mut mid = None;
        run_install(
            &s,
            &release(),
            |_, progress| {
                progress(5, Some(10));
                mid = Some(get(&s));
                progress(10, Some(10));
                Ok(b"MZ new".to_vec())
            },
            |bytes| {
                assert_eq!(bytes, b"MZ new");
                assert_eq!(
                    get(&s),
                    Install::Installing,
                    "installing shown while swapping"
                );
                Ok(())
            },
        );
        assert_eq!(
            mid,
            Some(Install::Downloading {
                done: 5,
                total: Some(10)
            })
        );
        assert_eq!(get(&s), Install::Ready("v9.9.9".into()));
    }

    #[test]
    fn a_failed_download_is_never_installed() {
        let s = Mutex::new(Install::Idle);
        let mut swapped = false;
        run_install(
            &s,
            &release(),
            |_, _| Err(anyhow::anyhow!("download is damaged (checksum mismatch)")),
            |_| {
                swapped = true;
                Ok(())
            },
        );
        assert!(!swapped);
        assert!(matches!(get(&s), Install::Failed(e) if e.contains("checksum")));
    }

    #[test]
    fn install_only_starts_for_an_offered_release() {
        // No worker (dev build): nothing happens.
        let mut u = Updater::new(Mode::Dev);
        u.state.status = Status::Available(release());
        u.install(&UpdatesCfg::default());
        assert_eq!(u.state.install, Install::Idle);
    }
}

/// The updater end to end without a network: a fake release server
/// (transport), a throwaway exe in a temp folder, real hashing, swapping
/// and waiting.
#[cfg(all(test, windows))]
mod sandbox {
    use super::*;
    use std::path::PathBuf;

    fn release() -> Release {
        let base = "https://github.com/rsvr-apps/RSPlayspace/releases/download/v9.9.9/";
        Release {
            tag: "v9.9.9".into(),
            url: format!("{RELEASES_URL}/tag/v9.9.9"),
            prerelease: true,
            notes: String::new(),
            exe_url: Some(format!("{base}RSPlayspace-v9.9.9-windows-x64.exe")),
            sha_url: Some(format!("{base}RSPlayspace-v9.9.9-windows-x64.exe.sha256")),
        }
    }

    /// A "new version": MZ header + filler, and its checksum file (as
    /// `sha256sum` writes it in the release workflow).
    fn new_exe() -> (Vec<u8>, String) {
        let mut exe = b"MZ".to_vec();
        exe.extend((0..200_000u32).map(|i| (i % 251) as u8));
        let hex: String = sha256(&exe)
            .unwrap()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        (exe, format!("{hex} *RSPlayspace-v9.9.9-windows-x64.exe\n"))
    }

    /// Fake release server: serves `exe` / `sha` with progress in 64 KB
    /// steps and records what was asked for.
    fn server<'a>(exe: &'a [u8], sha: &'a str, asked: &'a mut Vec<String>) -> Box<Transport<'a>> {
        Box::new(
            move |url: &str, max: usize, progress: &mut dyn FnMut(u64, Option<u64>)| {
                asked.push(url.to_string());
                let body = if url.ends_with(".sha256") {
                    sha.as_bytes()
                } else {
                    exe
                };
                anyhow::ensure!(body.len() <= max, "too large");
                let total = Some(body.len() as u64);
                for end in (0..=body.len()).step_by(64 * 1024).chain([body.len()]) {
                    progress(end as u64, total);
                }
                Ok(body.to_vec())
            },
        )
    }

    fn temp_install(tag: &str) -> (PathBuf, PathBuf) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("rsp-updater-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("rsplayspace.exe");
        std::fs::write(&exe, b"MZ old version").unwrap();
        (dir, exe)
    }

    #[test]
    fn download_verify_swap_and_cleanup() {
        let (exe_bytes, sha) = new_exe();
        let mut asked = Vec::new();
        let mut seen = Vec::new();
        let bytes = {
            let mut get = server(&exe_bytes, &sha, &mut asked);
            download_via(&release(), &mut *get, &mut |d, t| seen.push((d, t)))
                .expect("verified download")
        };
        assert_eq!(bytes, exe_bytes);
        assert_eq!(asked.len(), 2, "checksum + exe");
        assert!(asked[0].ends_with(".sha256"), "checksum fetched first");
        let n = exe_bytes.len() as u64;
        assert_eq!(seen.first(), Some(&(0, Some(n))));
        assert_eq!(seen.last(), Some(&(n, Some(n))));

        let (dir, exe) = temp_install("swap");
        install_at(&exe, &bytes).expect("installed");
        assert_eq!(
            std::fs::read(&exe).unwrap(),
            exe_bytes,
            "new version in place"
        );
        assert_eq!(
            std::fs::read(exe.with_extension("old.exe")).unwrap(),
            b"MZ old version",
            "old one kept until the restart"
        );
        assert!(!exe.with_extension("new.exe").exists());
        // The next start tidies up.
        cleanup_at(&exe);
        assert!(!exe.with_extension("old.exe").exists());
        assert_eq!(std::fs::read(&exe).unwrap(), exe_bytes);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_checksum_mismatch_is_rejected() {
        let (exe_bytes, sha) = new_exe();
        // One byte changed in transit.
        let mut bad = exe_bytes.clone();
        bad[1000] ^= 1;
        let mut asked = Vec::new();
        let mut get = server(&bad, &sha, &mut asked);
        let e = download_via(&release(), &mut *get, &mut |_, _| {}).unwrap_err();
        assert!(e.to_string().contains("checksum mismatch"), "{e}");

        // Matching checksum, but not a Windows program.
        let junk = b"not an exe".to_vec();
        let hex: String = sha256(&junk)
            .unwrap()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let mut asked = Vec::new();
        let mut get = server(&junk, &hex, &mut asked);
        assert!(download_via(&release(), &mut *get, &mut |_, _| {}).is_err());

        // Unreadable checksum file.
        let mut asked = Vec::new();
        let mut get = server(&exe_bytes, "garbage", &mut asked);
        assert!(download_via(&release(), &mut *get, &mut |_, _| {}).is_err());
    }

    #[test]
    fn foreign_download_urls_never_reach_the_transport() {
        let called = std::cell::Cell::new(false);
        let mut get =
            |_: &str, _: usize, _: &mut dyn FnMut(u64, Option<u64>)| -> anyhow::Result<Vec<u8>> {
                called.set(true);
                Ok(Vec::new())
            };
        let mut r = release();
        r.exe_url = Some("https://evil.example/rsplayspace.exe".into());
        assert!(download_via(&r, &mut get, &mut |_, _| {}).is_err());
        let mut r = release();
        r.sha_url = Some("https://evil.example/x.sha256".into());
        assert!(download_via(&r, &mut get, &mut |_, _| {}).is_err());
        let mut r = release();
        r.exe_url = None;
        assert!(download_via(&r, &mut get, &mut |_, _| {}).is_err());
        assert!(!called.get(), "the transport was never asked");
    }

    #[test]
    fn a_failed_swap_leaves_the_original_untouched() {
        use std::os::windows::fs::OpenOptionsExt;
        let (dir, exe) = temp_install("locked");
        // Held open without FILE_SHARE_DELETE, renaming fails, like an exe
        // locked by antivirus.
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&exe)
            .unwrap();
        let e = install_at(&exe, b"MZ new").unwrap_err();
        drop(lock);
        assert!(e.to_string().contains("can't replace"), "{e}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ old version");
        assert!(!exe.with_extension("new.exe").exists(), "temp file removed");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A backend over the fake release server: the check always finds
    /// `release()`, downloads go through [`download_via`] (real SHA-256),
    /// installs swap `exe`. The first `bad_downloads` downloads arrive with
    /// a byte changed. Also returns the download count and the good exe.
    fn fake_backend(
        exe: PathBuf,
        bad_downloads: usize,
    ) -> (Backend, Arc<std::sync::atomic::AtomicUsize>, Vec<u8>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (good, sha) = new_exe();
        let downloads = Arc::new(AtomicUsize::new(0));
        let n = downloads.clone();
        let served = good.clone();
        let backend = Backend {
            check: Box::new(|_| Ok(Some(release()))),
            download: Box::new(move |r, progress| {
                let mut body = served.clone();
                if n.fetch_add(1, Ordering::SeqCst) < bad_downloads {
                    body[1000] ^= 1;
                }
                let mut asked = Vec::new();
                let mut get = server(&body, &sha, &mut asked);
                download_via(r, &mut *get, progress)
            }),
            install: Box::new(move |bytes| install_at(&exe, bytes)),
        };
        (backend, downloads, good)
    }

    /// Tick like the VR loop (every 20 ms here) until `done`, up to 10 s.
    fn tick_until(u: &mut Updater, prefs: &UpdatesCfg, done: impl Fn(&State) -> bool) {
        let t = Instant::now();
        while !done(&u.state) {
            assert!(
                t.elapsed() < Duration::from_secs(10),
                "stuck at {:?}",
                u.state
            );
            u.tick(prefs);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Keep ticking for a while (to see nothing more happens).
    fn idle(u: &mut Updater, prefs: &UpdatesCfg) {
        for _ in 0..40 {
            u.tick(prefs);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn plug_and_play() -> UpdatesCfg {
        let mut p = UpdatesCfg::default();
        p.migrate(true);
        p
    }

    fn count(n: &std::sync::atomic::AtomicUsize) -> usize {
        n.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[test]
    fn found_is_installed_with_no_click() {
        let (dir, exe) = temp_install("auto");
        let (backend, downloads, good) = fake_backend(exe.clone(), 0);
        let prefs = plug_and_play();
        let mut u = Updater::with_backend(Mode::Github, backend);
        tick_until(&mut u, &prefs, |s| s.installed().is_some());
        assert_eq!(u.state.installed(), Some("v9.9.9"));
        assert_eq!(std::fs::read(&exe).unwrap(), good, "swapped in, no click");
        // It stays installed and waiting: no second download.
        idle(&mut u, &prefs);
        assert_eq!(count(&downloads), 1);
        assert_eq!(u.state.installed(), Some("v9.9.9"));
        // A later check still says installed (not "available" again).
        u.check_now();
        idle(&mut u, &prefs);
        assert_eq!(count(&downloads), 1);
        assert_eq!(u.state.installed(), Some("v9.9.9"));
        drop(u);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn with_automatic_installs_off_it_is_only_offered() {
        let (dir, exe) = temp_install("manual");
        let (backend, downloads, good) = fake_backend(exe.clone(), 0);
        let mut prefs = plug_and_play();
        prefs.auto_install = false;
        let mut u = Updater::with_backend(Mode::Github, backend);
        tick_until(&mut u, &prefs, |s| s.offered(&prefs).is_some());
        idle(&mut u, &prefs);
        assert_eq!(u.state.install, Install::Idle);
        assert_eq!(count(&downloads), 0);
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ old version");
        // The Install button still works.
        u.install(&prefs);
        tick_until(&mut u, &prefs, |s| s.installed().is_some());
        assert_eq!(std::fs::read(&exe).unwrap(), good);
        drop(u);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_skipped_version_is_not_installed_automatically() {
        let (dir, exe) = temp_install("skipped");
        let (backend, downloads, _) = fake_backend(exe.clone(), 0);
        let mut prefs = plug_and_play();
        prefs.skipped = "v9.9.9".into();
        let mut u = Updater::with_backend(Mode::Github, backend);
        tick_until(&mut u, &prefs, |s| matches!(s.status, Status::Available(_)));
        idle(&mut u, &prefs);
        assert_eq!(count(&downloads), 0);
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ old version");
        drop(u);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_verify_is_not_installed_and_retried_at_the_next_check() {
        let (dir, exe) = temp_install("retry");
        let (backend, downloads, good) = fake_backend(exe.clone(), 1);
        let prefs = plug_and_play();
        let mut u = Updater::with_backend(Mode::Github, backend);
        tick_until(&mut u, &prefs, |s| matches!(s.install, Install::Failed(_)));
        assert!(matches!(&u.state.install, Install::Failed(e) if e.contains("checksum")));
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ old version");
        // Not hammered: one try per check.
        idle(&mut u, &prefs);
        assert_eq!(count(&downloads), 1);
        // The next check (here Check now; normally 6 hours on) tries
        // again, and this download is good.
        u.check_now();
        tick_until(&mut u, &prefs, |s| s.installed().is_some());
        assert_eq!(count(&downloads), 2);
        assert_eq!(std::fs::read(&exe).unwrap(), good);
        drop(u);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_restarted_copy_waits_for_the_old_one_to_exit() {
        // A real process that lives ~1 s (full path: cargo test's PATH can
        // grow past what's searchable).
        let ping =
            PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
                .join("System32")
                .join("PING.EXE");
        let mut child = std::process::Command::new(ping)
            .args(["-n", "2", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let t = Instant::now();
        wait_for_previous(child.id());
        let waited = t.elapsed();
        let _ = child.wait();
        assert!(
            waited >= Duration::from_millis(500),
            "returned before the process exited: {waited:?}"
        );
        assert!(waited < Duration::from_secs(10));
        // A pid that's gone: no wait at all.
        let t = Instant::now();
        wait_for_previous(u32::MAX - 7);
        assert!(t.elapsed() < Duration::from_millis(200));
    }
}

#[cfg(all(test, windows))]
mod live {
    /// Real request to api.github.com (run with --ignored).
    #[test]
    #[ignore]
    fn live_check_reaches_github() {
        let r = super::check(true).expect("GitHub reachable");
        println!("newest above {}: {r:?}", super::CURRENT);
    }
}
