//! One app per Tabelion home. A second launch (a second login mechanism, a double click on the
//! binary, launchd starting it while it already runs) must not add a menu-bar icon or a second
//! `serve`: it asks the running app to come forward and exits (owner's Mac, 2026-11-15).
//!
//! The running app holds an OS lock on `<home>/app.lock` for its life, and writes its pid there
//! only once it can take the "come forward" signal (SIGUSR1). A second launch that finds the
//! lock held reads that pid, checks it is a `tabelion-desktop` still holding the lock, and
//! signals it. Until the pid is written (the first app is still starting) it just exits: the
//! first app shows itself anyway, and a SIGUSR1 sent too early would end it.
//!
//! macOS's own one-copy-per-app rule does not cover this: it applies to launches through
//! LaunchServices (Finder, `open`, login items), not to launchd running the binary from the
//! LaunchAgent.
//!
//! **Login launch or hand launch.** A second launch started by the login must exit silently (a
//! window opening at every login is a bug of its own); one the owner makes comes forward.
//! launchd gives a process it starts from our LaunchAgent `XPC_SERVICE_NAME=<its label>`, so
//! each app knows whether the LaunchAgent started it, and the running one publishes that with
//! its start time. A second launch is a **login twin** when the LaunchAgent started it, or when
//! the LaunchAgent started the running app less than [`LOGIN_TWIN`] ago (then the second came
//! from another login mechanism: an "Open at Login" item, or macOS reopening apps). A login
//! twin leaves the marker `<home>/login-twin` (its time) for Settings and `doctor`, and exits.
//! Anything else is a hand launch. A hand launch within those first two minutes after login is
//! taken for a twin: it exits without bringing the window forward (the icon is there).

use std::io::{Read as _, Seek as _, Write as _};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::Error;

/// Lock file inside the Tabelion home (holds the running app's pid once it can be signalled).
pub const LOCK: &str = "app.lock";

/// How long a second launch waits for a starting app to publish its pid.
pub const PID_WAIT: Duration = Duration::from_secs(2);

/// The executable name a running app must have before it is signalled.
const PROCESS_NAME: &str = "tabelion-desktop";

/// The LaunchAgent's label (`login.rs`); launchd puts it in `XPC_SERVICE_NAME`.
pub const AGENT_LABEL: &str = "org.tabelion.desktop";

/// Marker left by a login twin: Tabelion is started at login by something besides our
/// LaunchAgent. Holds the twin's time (Unix ms). `doctor` reads the same file.
pub const TWIN_MARKER: &str = "login-twin";

/// A second launch this soon after a LaunchAgent start is part of the same login.
pub const LOGIN_TWIN: Duration = Duration::from_secs(120);

/// Did our LaunchAgent start this process?
pub fn started_by_login_agent() -> bool {
    std::env::var("XPC_SERVICE_NAME").is_ok_and(|v| v == AGENT_LABEL)
}

/// The running app, as it published itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Holder {
    /// Its pid.
    pub pid: u32,
    /// When it started (Unix ms).
    pub started_ms: i64,
    /// The LaunchAgent started it (at login).
    pub by_login_agent: bool,
}

/// Is a second launch part of a login (exit silently) rather than the owner's (come forward)?
pub fn is_login_twin(holder: Option<&Holder>, me_by_agent: bool, now_ms: i64) -> bool {
    me_by_agent
        || holder.is_some_and(|h| {
            h.by_login_agent && now_ms.saturating_sub(h.started_ms) < LOGIN_TWIN.as_millis() as i64
        })
}

/// Leave the login-twin marker (best effort).
pub fn mark_login_twin(home: &Path, now_ms: i64) {
    use std::os::unix::fs::OpenOptionsExt as _;
    let _ = std::fs::OpenOptions::new()
        .mode(0o600)
        .create(true)
        .truncate(true)
        .write(true)
        .open(home.join(TWIN_MARKER))
        .and_then(|mut f| write!(f, "{now_ms}"));
}

/// When a login twin was last seen, if the marker is there.
pub fn login_twin_seen(home: &Path) -> Option<i64> {
    std::fs::read_to_string(home.join(TWIN_MARKER))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// After a login with no twin (call [`LOGIN_TWIN`] after a LaunchAgent start at `started_ms`),
/// a marker older than that start is stale: the other mechanism is gone. Returns whether it
/// removed one.
pub fn clear_stale_login_twin(home: &Path, started_ms: i64) -> bool {
    match login_twin_seen(home) {
        Some(t) if t < started_ms => std::fs::remove_file(home.join(TWIN_MARKER)).is_ok(),
        _ => false,
    }
}

/// Held by the running app; the lock goes with the process.
#[derive(Debug)]
pub struct Guard {
    file: std::fs::File,
}

impl Guard {
    /// Publish the app (`pid`, start, how it was started) as the process to bring forward.
    pub fn publish(&mut self, h: &Holder) -> Result<(), Error> {
        self.file.set_len(0)?;
        self.file.rewind()?;
        write!(
            self.file,
            "{} {} {}",
            h.pid,
            h.started_ms,
            u8::from(h.by_login_agent)
        )?;
        self.file.flush()?;
        Ok(())
    }
}

/// What [`acquire`] found.
#[derive(Debug)]
pub enum Instance {
    /// This is the only app on this home.
    First(Guard),
    /// Another app holds the home; what it published, if it has yet.
    Running(Option<Holder>),
}

/// Take the home's app lock, creating the home (0700) if it doesn't exist yet: first run, before
/// setup. `tabelion init` accepts a home holding only this file.
pub fn acquire(home: &Path) -> Result<Instance, Error> {
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
    if !home.exists() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(home)?;
    }
    let path = home.join(LOCK);
    let file = std::fs::OpenOptions::new()
        .mode(0o600)
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)?;
    match file.try_lock() {
        Ok(()) => {
            let g = Guard { file };
            // Nothing to signal until the app says so (a pid left by a crashed app is stale).
            g.file.set_len(0)?;
            Ok(Instance::First(g))
        }
        Err(std::fs::TryLockError::WouldBlock) => Ok(Instance::Running(wait_pid(&path))),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

fn read_pid(path: &Path) -> Option<Holder> {
    let mut s = String::new();
    std::fs::File::open(path)
        .ok()?
        .read_to_string(&mut s)
        .ok()?;
    let mut w = s.split_whitespace();
    let pid: u32 = w.next()?.parse().ok().filter(|p| *p > 1)?;
    Some(Holder {
        pid,
        started_ms: w.next().and_then(|t| t.parse().ok()).unwrap_or(0),
        by_login_agent: w.next() == Some("1"),
    })
}

fn wait_pid(path: &Path) -> Option<Holder> {
    let start = Instant::now();
    loop {
        if let Some(p) = read_pid(path) {
            return Some(p);
        }
        if start.elapsed() >= PID_WAIT {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Is the home's lock still held (by someone else)?
fn still_held(home: &Path) -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .open(home.join(LOCK))
        .is_ok_and(|f| matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
}

/// Is `pid` a running `tabelion-desktop`?
fn is_app(pid: u32) -> bool {
    // Linux: the executable itself (`comm` is cut to 15 characters there).
    if let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) {
        return exe.file_name().is_some_and(|n| n == PROCESS_NAME);
    }
    std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "comm="])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .is_some_and(|c| Path::new(&c).file_name().is_some_and(|n| n == PROCESS_NAME))
}

/// Ask the app holding `home` (pid `pid`) to come forward. Only a `tabelion-desktop` that still
/// holds the lock is signalled, so a pid reused by another program is never hit.
pub fn bring_forward(home: &Path, pid: u32) -> bool {
    if !still_held(home) || !is_app(pid) {
        return false;
    }
    ["/bin/kill", "/usr/bin/kill"].iter().any(|k| {
        std::process::Command::new(k)
            .args(["-USR1", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_holder_per_home_and_the_pid_only_once_published() {
        let d = tempfile::tempdir().expect("tmp");
        let home = d.path().join("new-home");
        let Instance::First(mut g) = acquire(&home).expect("first") else {
            panic!("first launch must hold the home");
        };
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&home).expect("md").permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "a home it creates is owner-only");
        // Not published yet: a second launch waits PID_WAIT, then gives up without a pid.
        let t = Instant::now();
        assert!(matches!(
            acquire(&home).expect("2nd"),
            Instance::Running(None)
        ));
        assert!(t.elapsed() >= PID_WAIT);
        let me = Holder {
            pid: 4242,
            started_ms: 1_000,
            by_login_agent: true,
        };
        g.publish(&me).expect("publish");
        assert!(matches!(
            acquire(&home).expect("3rd"),
            Instance::Running(Some(h)) if h == me
        ));
        assert!(still_held(&home));
        drop(g);
        assert!(!still_held(&home));
        // The lock goes with its holder; a stale pid is cleared by the next holder.
        let Instance::First(_g) = acquire(&home).expect("again") else {
            panic!("released lock must be free");
        };
        assert_eq!(read_pid(&home.join(LOCK)), None);
    }

    #[test]
    fn never_signals_a_process_that_is_not_the_app() {
        let d = tempfile::tempdir().expect("tmp");
        let Instance::First(mut g) = acquire(d.path()).expect("first") else {
            panic!("first");
        };
        let mut sleeper = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("sleep");
        g.publish(&Holder {
            pid: sleeper.id(),
            started_ms: 0,
            by_login_agent: false,
        })
        .expect("publish");
        assert!(
            !bring_forward(d.path(), sleeper.id()),
            "`sleep` is not the app"
        );
        assert!(sleeper.try_wait().expect("wait").is_none(), "left running");
        let _ = sleeper.kill();
        let _ = sleeper.wait();
    }

    #[test]
    fn login_twins_and_hand_launches() {
        let t0 = 1_000_000;
        let agent = Holder {
            pid: 7,
            started_ms: t0,
            by_login_agent: true,
        };
        let by_hand = Holder {
            by_login_agent: false,
            ..agent
        };
        let soon = t0 + 5_000;
        let later = t0 + LOGIN_TWIN.as_millis() as i64 + 1;
        // LaunchAgent first, then an "Open at Login" item (or macOS reopening apps).
        assert!(is_login_twin(Some(&agent), false, soon));
        // The other order: the LaunchAgent's launch is the second.
        assert!(is_login_twin(Some(&by_hand), true, soon));
        assert!(
            is_login_twin(None, true, later),
            "launchd only starts it at login"
        );
        // The owner, later: comes forward.
        assert!(!is_login_twin(Some(&agent), false, later));
        assert!(!is_login_twin(Some(&by_hand), false, soon));
        assert!(!is_login_twin(None, false, soon));
    }

    #[test]
    fn the_twin_marker_lasts_until_a_clean_login() {
        let d = tempfile::tempdir().expect("tmp");
        assert_eq!(login_twin_seen(d.path()), None);
        mark_login_twin(d.path(), 5_000);
        assert_eq!(login_twin_seen(d.path()), Some(5_000));
        assert!(
            !clear_stale_login_twin(d.path(), 4_000),
            "seen at this login: kept"
        );
        assert!(
            clear_stale_login_twin(d.path(), 6_000),
            "a later login had none"
        );
        assert_eq!(login_twin_seen(d.path()), None);
    }
}
