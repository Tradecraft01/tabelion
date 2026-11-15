//! A second launch of the app on a home that already has one (owner's Mac, 2026-11-15: two
//! menu-bar icons after login). Runs the real `tabelion-desktop` binary; it exits before any
//! window or icon exists, so this needs no display.
//!
//! The "running app" here is a stand-in: this test binary copied as `tabelion-desktop` and run
//! as the ignored test `stand_in` (it just waits), with its pid published in the home's lock.
//! SIGUSR1 ends it (default action), which is how the test sees that the second launch asked it
//! to come forward. (A copy of the system `sleep` is killed by macOS on launch.)

use std::os::unix::process::ExitStatusExt as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tabelion_desktop::instance::{acquire, login_twin_seen, Holder, Instance, AGENT_LABEL};

/// `by_agent`: launched as launchd launches it from our LaunchAgent.
fn second_launch(home: &Path, user: &Path, by_agent: bool) -> std::process::Output {
    let start = Instant::now();
    let mut c = Command::new(env!("CARGO_BIN_EXE_tabelion-desktop"));
    c.env_clear()
        .env("HOME", user)
        .env("TABELION_HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null());
    if by_agent {
        c.env("XPC_SERVICE_NAME", AGENT_LABEL);
    }
    let out = c.output().expect("run the app");
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "a second launch exits at once"
    );
    out
}

fn start_stand_in(dir: &Path) -> std::process::Child {
    let exe = dir.join("tabelion-desktop");
    std::fs::copy(std::env::current_exe().expect("me"), &exe).expect("copy");
    Command::new(&exe)
        .args(["stand_in", "--exact", "--ignored", "--test-threads=1"])
        .env("TABELION_STAND_IN", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("stand-in")
}

/// Not a test: the stand-in's body (see the module comment).
#[test]
#[ignore = "run only as the stand-in"]
fn stand_in() {
    if std::env::var_os("TABELION_STAND_IN").is_some() {
        std::thread::sleep(Duration::from_secs(60));
    }
}

#[test]
fn a_second_launch_brings_the_running_app_forward_and_exits() {
    let d = tempfile::tempdir().expect("tmp");
    let home = d.path().join("home");
    let Instance::First(mut guard) = acquire(&home).expect("lock") else {
        panic!("fresh home");
    };
    let mut app = start_stand_in(d.path());
    std::thread::sleep(Duration::from_millis(300)); // past exec, waiting in `stand_in`
    assert!(app.try_wait().expect("wait").is_none(), "stand-in runs");
    // Started by hand, a while ago.
    guard
        .publish(&Holder {
            pid: app.id(),
            started_ms: now_ms() - 600_000,
            by_login_agent: true,
        })
        .expect("publish");

    let out = second_launch(&home, d.path(), false);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "exit 0: {err}");
    assert!(
        err.contains("already running") && err.contains("brought it forward"),
        "{err}"
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(s) = app.try_wait().expect("wait") {
            break s;
        }
        assert!(
            Instant::now() < deadline,
            "the running app was not signalled"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(
        status.signal(),
        Some(libc_sigusr1()),
        "come forward = SIGUSR1"
    );
    assert!(
        !home.join("door.sock").exists() && !home.join("daemon.lock").exists(),
        "no second serve was started"
    );
}

#[test]
fn a_second_launch_while_the_first_is_still_starting_just_exits() {
    let d = tempfile::tempdir().expect("tmp");
    let home = d.path().join("home");
    let Instance::First(_guard) = acquire(&home).expect("lock") else {
        panic!("fresh home");
    };
    // No pid published yet: nothing may be signalled (SIGUSR1 would end a starting app).
    let out = second_launch(&home, d.path(), false);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(
        err.contains("already running") && !err.contains("brought"),
        "{err}"
    );
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Both login mechanisms at once: the second exits silently, without bringing the window
/// forward (a window at every login is a bug), and leaves the marker Settings and doctor read.
#[test]
fn a_second_launch_at_login_exits_silently_and_leaves_the_marker() {
    for (running_by_agent, me_by_agent) in [(true, false), (false, true)] {
        let d = tempfile::tempdir().expect("tmp");
        let home = d.path().join("home");
        let Instance::First(mut guard) = acquire(&home).expect("lock") else {
            panic!("fresh home");
        };
        let mut app = start_stand_in(d.path());
        std::thread::sleep(Duration::from_millis(300));
        guard
            .publish(&Holder {
                pid: app.id(),
                started_ms: now_ms() - 3_000,
                by_login_agent: running_by_agent,
            })
            .expect("publish");
        let out = second_launch(&home, d.path(), me_by_agent);
        assert!(out.status.success());
        assert!(
            out.stderr.is_empty(),
            "silent: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            app.try_wait().expect("wait").is_none(),
            "not brought forward ({running_by_agent}, {me_by_agent})"
        );
        assert!(login_twin_seen(&home).is_some(), "marker left");
        let _ = app.kill();
        let _ = app.wait();
    }
}

fn libc_sigusr1() -> i32 {
    if cfg!(target_os = "linux") {
        10
    } else {
        30
    }
}
