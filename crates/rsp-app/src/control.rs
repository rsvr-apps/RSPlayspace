//! How the desktop window, the SteamVR loop and the process fit together.
//!
//! The window lives on the main thread (winit's event loop wants that), the
//! SteamVR loop on a thread of its own, which also decides when the app
//! ends. They reach each other through [`crate::shared::Shared`] (settings,
//! what to show, what to do) and a [`Control`] (wake the window, leave). A
//! second launch reaches the running copy through a named event on Windows,
//! a Unix socket on Linux ([`ShowSignal`]).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// Linux: where the single-instance lock and the show-window socket live:
/// `$XDG_RUNTIME_DIR` (per user, mode 0700, cleared at logout), else the
/// config folder.
#[cfg(not(windows))]
pub fn runtime_dir() -> std::path::PathBuf {
    runtime_dir_from(std::env::var_os("XDG_RUNTIME_DIR"), || {
        rsp_core::settings::Settings::dir()
    })
}

#[cfg(not(windows))]
fn runtime_dir_from(
    xdg: Option<std::ffi::OsString>,
    fallback: impl FnOnce() -> std::path::PathBuf,
) -> std::path::PathBuf {
    // Per the XDG spec a relative value is ignored.
    xdg.map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_dir())
        .unwrap_or_else(fallback)
}

/// Something for the window's event loop to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    /// Open the window, or bring it to the front (a second launch).
    Show,
    /// Leave: the app is done.
    Quit,
}

type Waker = Box<dyn Fn(Wake) + Send + Sync>;

/// `waiting`: wakes from before anyone listened, kept so none is lost.
#[derive(Default)]
struct Listener {
    waker: Option<Waker>,
    waiting: Vec<Wake>,
}

#[derive(Default)]
pub struct Control {
    quit: AtomicBool,
    listener: Mutex<Listener>,
}

impl Control {
    pub fn set_waker(&self, f: impl Fn(Wake) + Send + Sync + 'static) {
        if let Ok(mut l) = self.listener.lock() {
            l.waiting.drain(..).for_each(&f);
            l.waker = Some(Box::new(f));
        }
    }

    /// Tell the window's event loop.
    pub fn wake(&self, what: Wake) {
        if let Ok(mut l) = self.listener.lock() {
            match &l.waker {
                Some(f) => f(what),
                None => l.waiting.push(what),
            }
        }
    }

    /// The window's loop ended: the SteamVR thread should wind down.
    pub fn leave(&self) {
        self.quit.store(true, Ordering::Relaxed);
    }

    pub fn should_quit(&self) -> bool {
        self.quit.load(Ordering::Relaxed)
    }
}

/// "Show your window", from a second launch to the running copy: a named
/// auto-reset event the running copy waits on.
#[cfg(windows)]
pub struct ShowSignal(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
pub const SHOW_EVENT: &str = "Local\\RSPlayspace.show-window";

// SAFETY: an event handle may be waited on from any thread.
#[cfg(windows)]
unsafe impl Send for ShowSignal {}

#[cfg(windows)]
impl ShowSignal {
    /// The running copy's side: create the event (kept for the process).
    pub fn create(name: &str) -> Option<ShowSignal> {
        use windows::core::HSTRING;
        use windows::Win32::System::Threading::CreateEventW;
        // SAFETY: a named auto-reset event, closed on drop.
        unsafe { CreateEventW(None, false, false, &HSTRING::from(name)) }
            .ok()
            .map(ShowSignal)
    }

    /// Wait up to `ms` (`u32::MAX`: for ever); true when signalled.
    pub fn wait(&self, ms: u32) -> bool {
        use windows::Win32::Foundation::WAIT_OBJECT_0;
        use windows::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: our own event handle.
        unsafe { WaitForSingleObject(self.0, ms) == WAIT_OBJECT_0 }
    }

    /// The second launch's side: signal the running copy. False when
    /// there's no such copy (yet).
    pub fn notify(name: &str) -> bool {
        use windows::core::HSTRING;
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenEventW, SetEvent, EVENT_MODIFY_STATE};
        // SAFETY: open, set and close a named event.
        unsafe {
            let Ok(h) = OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(name)) else {
                return false;
            };
            let ok = SetEvent(h).is_ok();
            let _ = CloseHandle(h);
            ok
        }
    }

    /// Wake `ctl`'s window every time a second launch signals, on a thread
    /// of its own.
    pub fn forward_to(self, ctl: std::sync::Arc<Control>) {
        let _ = std::thread::Builder::new()
            .name("show-window".into())
            .spawn(move || loop {
                if self.wait(u32::MAX) {
                    ctl.wake(Wake::Show);
                }
            });
    }
}

#[cfg(windows)]
impl Drop for ShowSignal {
    fn drop(&mut self) {
        // SAFETY: our handle.
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// Linux: "show your window" is a connection to a Unix socket the running
/// copy listens on (`rsplayspace.sock` in [`runtime_dir`]); what is
/// sent doesn't matter. The running copy removes any stale socket file
/// first: it holds the single-instance lock, so no other copy owns it.
#[cfg(not(windows))]
pub struct ShowSignal(std::os::unix::net::UnixListener);

#[cfg(not(windows))]
pub fn socket_path() -> std::path::PathBuf {
    runtime_dir().join("rsplayspace.sock")
}

#[cfg(not(windows))]
impl ShowSignal {
    /// The running copy's side: listen on `path`.
    pub fn create(path: &std::path::Path) -> Option<ShowSignal> {
        let _ = std::fs::remove_file(path);
        match std::os::unix::net::UnixListener::bind(path) {
            Ok(l) => Some(ShowSignal(l)),
            Err(e) => {
                tracing::warn!("show-window socket {}: {e}", path.display());
                None
            }
        }
    }

    /// The second launch's side: knock on the running copy's socket. False
    /// when nobody listens (yet).
    pub fn notify(path: &std::path::Path) -> bool {
        use std::io::Write;
        std::os::unix::net::UnixStream::connect(path)
            .and_then(|mut s| s.write_all(b"show\n"))
            .is_ok()
    }

    /// Wake `ctl`'s window for every knock, on a thread of its own.
    pub fn forward_to(self, ctl: std::sync::Arc<Control>) {
        let _ = std::thread::Builder::new()
            .name("show-window".into())
            .spawn(move || {
                for conn in self.0.incoming() {
                    if conn.is_ok() {
                        ctl.wake(Wake::Show);
                    }
                }
            });
    }
}

/// A second launch: ask the running copy to show its window (it may still
/// be starting: try for a couple of seconds).
pub fn show_running_window() -> bool {
    for _ in 0..40 {
        #[cfg(windows)]
        let ok = ShowSignal::notify(SHOW_EVENT);
        #[cfg(not(windows))]
        let ok = ShowSignal::notify(&socket_path());
        if ok {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn a_wake_from_before_the_window_loop_runs_is_not_lost() {
        let c = Control::default();
        c.wake(Wake::Quit);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        c.set_waker(move |w| s.lock().unwrap().push(w));
        c.wake(Wake::Show);
        assert_eq!(*seen.lock().unwrap(), vec![Wake::Quit, Wake::Show]);
    }

    /// A second launch wakes the running copy's window.
    #[test]
    fn a_second_launch_reaches_the_running_copy() {
        #[cfg(windows)]
        let (name, dir) = (format!("Local\\RSPlayspace.test-{}", std::process::id()), ());
        #[cfg(not(windows))]
        let (name, dir) = {
            let d = std::env::temp_dir().join(format!("rsp-show-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            (d.join("t.sock"), d)
        };
        assert!(!ShowSignal::notify(&name), "nobody running yet");
        let ctl = Arc::new(Control::default());
        let (tx, rx) = std::sync::mpsc::channel();
        ctl.set_waker(move |w| {
            let _ = tx.send(w);
        });
        ShowSignal::create(&name).unwrap().forward_to(ctl);
        assert!(ShowSignal::notify(&name));
        let got = rx.recv_timeout(std::time::Duration::from_secs(5));
        assert_eq!(got, Ok(Wake::Show));
        #[cfg(not(windows))]
        let _ = std::fs::remove_dir_all(dir);
        #[cfg(windows)]
        let () = dir;
    }
}
