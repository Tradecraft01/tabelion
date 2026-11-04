//! When to lock on its own: the user has been away (no keyboard or mouse input) for the
//! auto-lock time, or the computer slept.
//!
//! - Idle time: macOS reports it as `HIDIdleTime` (ns) of `IOHIDSystem`, read with `ioreg`
//!   (no private API, no extra permission). Elsewhere it is unknown, and the app falls back
//!   to the time since the owner last used the app.
//! - Sleep: the monotonic clock stops while the machine sleeps and the wall clock doesn't, so a
//!   wall-clock jump much larger than the monotonic one between two ticks means it slept.

use std::time::{Duration, Instant, SystemTime};

/// Seconds since the last keyboard/mouse input, if the platform tells us.
pub fn user_idle_secs() -> Option<u64> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = std::process::Command::new("/usr/sbin/ioreg")
        .args(["-c", "IOHIDSystem", "-d", "4", "-r", "-k", "HIDIdleTime"])
        .output()
        .ok()?;
    parse_hid_idle(&String::from_utf8_lossy(&out.stdout))
}

/// `"HIDIdleTime" = 1234567890` (ns) → seconds.
pub fn parse_hid_idle(ioreg: &str) -> Option<u64> {
    ioreg
        .lines()
        .find_map(|l| l.trim().strip_prefix("\"HIDIdleTime\" = "))
        .and_then(|n| n.trim().parse::<u64>().ok())
        .map(|ns| ns / 1_000_000_000)
}

/// Detects sleep between ticks.
#[derive(Debug)]
pub struct SleepWatch {
    mono: Instant,
    wall: SystemTime,
}

impl Default for SleepWatch {
    fn default() -> Self {
        Self {
            mono: Instant::now(),
            wall: SystemTime::now(),
        }
    }
}

/// A wall-clock gap this much larger than the monotonic one counts as sleep.
pub const SLEPT_THRESHOLD: Duration = Duration::from_secs(20);

impl SleepWatch {
    /// Call on every tick; true if the machine slept since the previous tick.
    pub fn tick(&mut self) -> bool {
        self.tick_at(Instant::now(), SystemTime::now())
    }

    /// [`SleepWatch::tick`] with given clocks (tests).
    pub fn tick_at(&mut self, mono: Instant, wall: SystemTime) -> bool {
        let dm = mono.saturating_duration_since(self.mono);
        let dw = wall.duration_since(self.wall).unwrap_or_default();
        self.mono = mono;
        self.wall = wall;
        dw > dm + SLEPT_THRESHOLD
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ioreg_output() {
        let s = "+-o IOHIDSystem  <class IOHIDSystem>\n    {\n      \"HIDIdleTime\" = 93000000000\n    }\n";
        assert_eq!(parse_hid_idle(s), Some(93));
        assert_eq!(parse_hid_idle("nothing"), None);
    }

    #[test]
    fn sleep_is_a_wall_jump_the_monotonic_clock_did_not_make() {
        let (m0, w0) = (Instant::now(), SystemTime::now());
        let mut s = SleepWatch { mono: m0, wall: w0 };
        assert!(!s.tick_at(m0 + Duration::from_secs(5), w0 + Duration::from_secs(5)));
        assert!(s.tick_at(
            m0 + Duration::from_secs(10),
            w0 + Duration::from_secs(5 + 5 + 3600)
        ));
        // A wall clock set backwards is not sleep.
        assert!(!s.tick_at(m0 + Duration::from_secs(15), w0));
    }
}
