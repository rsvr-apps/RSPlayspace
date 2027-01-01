//! Which programs run: is SteamVR up, and did SteamVR start us?

/// One running program.
#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
}

/// Is SteamVR's server running? Initialising OpenVR can itself start
/// SteamVR, so the app only connects when it's already up.
pub fn steamvr_running() -> bool {
    list().iter().any(|p| is(&p.name, "vrserver"))
}

/// SteamVR started this copy (its server does, for overlay apps): no
/// window then, the dashboard tab is the UI. Looks a few parents up, for
/// launch wrappers on Linux.
pub fn started_by_steamvr() -> bool {
    under_steamvr(&list(), std::process::id())
}

fn under_steamvr(all: &[Proc], pid: u32) -> bool {
    let find = |pid| all.iter().find(|p| p.pid == pid);
    let mut at = find(pid);
    for _ in 0..5 {
        let Some(parent) = at.and_then(|p| find(p.parent)) else {
            return false;
        };
        if ["vrserver", "vrmonitor", "vrstartup"]
            .iter()
            .any(|n| is(&parent.name, n))
        {
            return true;
        }
        at = Some(parent);
    }
    false
}

/// `name` is the program `want` (with or without `.exe`).
fn is(name: &str, want: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name) == want
}

#[cfg(windows)]
fn list() -> Vec<Proc> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let mut out = Vec::new();
    // SAFETY: a process snapshot we close; the entry is sized as required.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut e = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let n = e.szExeFile.iter().take_while(|c| **c != 0).copied();
            out.push(Proc {
                pid: e.th32ProcessID,
                parent: e.th32ParentProcessID,
                name: String::from_utf16_lossy(&n.collect::<Vec<_>>()),
            });
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// Linux: `/proc/<pid>/stat`, which reads `pid (name) state parent …`.
#[cfg(not(windows))]
fn list() -> Vec<Proc> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.flatten()
        .filter_map(|e| std::fs::read_to_string(e.path().join("stat")).ok())
        .filter_map(|s| parse_stat(&s))
        .collect()
}

/// The name may itself hold spaces and brackets: up to the last `)`.
#[cfg_attr(windows, allow(dead_code))]
fn parse_stat(s: &str) -> Option<Proc> {
    let (open, close) = (s.find('(')?, s.rfind(')')?);
    Some(Proc {
        pid: s[..open].trim().parse().ok()?,
        name: s.get(open + 1..close)?.into(),
        parent: s[close + 1..].split_whitespace().nth(1)?.parse().ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, parent: u32, name: &str) -> Proc {
        Proc {
            pid,
            parent,
            name: name.into(),
        }
    }

    #[test]
    fn knows_who_started_it() {
        let all = [
            p(10, 1, "explorer.exe"),
            p(20, 10, "vrserver.exe"),
            p(21, 20, "rsplayspace.exe"),
            p(22, 10, "rsplayspace.exe"),
            p(30, 1, "vrserver"),
            p(31, 30, "sh"),
            p(32, 31, "rsplayspace"),
            p(40, 40, "loop"),
        ];
        assert!(under_steamvr(&all, 21), "SteamVR's autostart");
        assert!(!under_steamvr(&all, 22), "a double-click");
        assert!(under_steamvr(&all, 32), "through a wrapper");
        assert!(!under_steamvr(&all, 40) && !under_steamvr(&all, 99));
    }

    #[test]
    fn names_match_whole_and_in_any_case() {
        assert!(is("VRServer.EXE", "vrserver") && is("vrserver", "vrserver"));
        assert!(!is("myvrserver.exe", "vrserver") && !is("vrserver.exe.bak", "vrserver"));
    }

    #[test]
    fn linux_stat_lines_parse() {
        let q = parse_stat("32 (a (b) c) S 31 32 32 0").unwrap();
        assert_eq!((q.pid, q.parent, q.name.as_str()), (32, 31, "a (b) c"));
        assert!(parse_stat("nonsense").is_none());
    }

    #[test]
    fn lists_this_process() {
        let me = std::process::id();
        assert!(list().iter().any(|p| p.pid == me));
    }
}
