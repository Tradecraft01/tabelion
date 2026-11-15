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

/// Held by the running app; the lock goes with the process.
#[derive(Debug)]
pub struct Guard {
    file: std::fs::File,
}

impl Guard {
    /// Publish `pid` (the app's own) as the process to bring forward.
    pub fn publish(&mut self, pid: u32) -> Result<(), Error> {
        self.file.set_len(0)?;
        self.file.rewind()?;
        write!(self.file, "{pid}")?;
        self.file.flush()?;
        Ok(())
    }
}

/// What [`acquire`] found.
#[derive(Debug)]
pub enum Instance {
    /// This is the only app on this home.
    First(Guard),
    /// Another app holds the home; its pid when it has published one.
    Running(Option<u32>),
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

fn read_pid(path: &Path) -> Option<u32> {
    let mut s = String::new();
    std::fs::File::open(path)
        .ok()?
        .read_to_string(&mut s)
        .ok()?;
    s.trim().parse().ok().filter(|p| *p > 1)
}

fn wait_pid(path: &Path) -> Option<u32> {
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
        g.publish(4242).expect("publish");
        assert!(matches!(
            acquire(&home).expect("3rd"),
            Instance::Running(Some(4242))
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
        g.publish(sleeper.id()).expect("publish");
        assert!(
            !bring_forward(d.path(), sleeper.id()),
            "`sleep` is not the app"
        );
        assert!(sleeper.try_wait().expect("wait").is_none(), "left running");
        let _ = sleeper.kill();
        let _ = sleeper.wait();
    }
}
