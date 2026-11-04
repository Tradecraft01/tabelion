//! The Tabelion home as the app sees it: where it is, its key file and `door.json`, the app's
//! own settings (`app.json`), and where the `tabelion` binary is (the daemon and the CLI paths
//! the app reuses: import, install into a client).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tabelion_core::KeyFile;
use tabelion_door::DoorConfig;

use crate::Error;

/// `$TABELION_HOME`, else `~/.tabelion` (same rule as the CLI).
pub fn default_home() -> Result<PathBuf, Error> {
    if let Some(h) = std::env::var_os("TABELION_HOME") {
        return Ok(PathBuf::from(h));
    }
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".tabelion"))
        .ok_or_else(|| Error::Setup("HOME is not set".into()))
}

/// `keyfile.json`. Missing means Tabelion isn't set up yet.
pub fn key_file(home: &Path) -> Result<KeyFile, Error> {
    let s = std::fs::read_to_string(home.join("keyfile.json")).map_err(|_| {
        Error::Setup(format!(
            "Tabelion is not set up in {} yet. Run `tabelion init` in a terminal first.",
            home.display()
        ))
    })?;
    KeyFile::from_json(&s).map_err(|e| Error::Setup(format!("keyfile.json: {e}")))
}

/// `door.json` (agents; no secrets), re-read on every use like the daemon does.
pub fn door_config(home: &Path) -> Result<DoorConfig, Error> {
    DoorConfig::load(&home.join("door.json")).map_err(|e| Error::Setup(e.to_string()))
}

/// The app's settings, in `<home>/app.json` (0600). Never secrets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Lock after this many minutes without keyboard or mouse input; 0 = never.
    pub auto_lock_minutes: u32,
    /// Lock when the computer sleeps.
    pub lock_on_sleep: bool,
    /// Lock when the screen locks.
    pub lock_on_screen_lock: bool,
    /// Start the app at login.
    pub launch_at_login: bool,
}

impl Default for Settings {
    /// The auto-lock defaults are the daemon's ([`tabelion_door::presence::AutoLock`]).
    fn default() -> Self {
        let a = tabelion_door::presence::AutoLock::default();
        Self {
            auto_lock_minutes: a.auto_lock_minutes,
            lock_on_sleep: a.lock_on_sleep,
            lock_on_screen_lock: a.lock_on_screen_lock,
            launch_at_login: false,
        }
    }
}

impl Settings {
    /// Load, or defaults when absent or unreadable.
    pub fn load(home: &Path) -> Self {
        std::fs::read_to_string(home.join("app.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Save atomically with mode 0600.
    pub fn save(&self, home: &Path) -> Result<(), Error> {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt;
        let tmp = home.join("app.json.tmp");
        let body = serde_json::to_vec_pretty(self).map_err(|e| Error::Setup(e.to_string()))?;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(&body)?;
        f.sync_all()?;
        std::fs::rename(&tmp, home.join("app.json"))?;
        Ok(())
    }
}

/// The `tabelion` binary: `$TABELION_BIN`, next to the app (bundled), on `PATH`, or in
/// `~/.cargo/bin`.
pub fn find_cli() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("TABELION_BIN") {
        return Some(PathBuf::from(p));
    }
    let name = "tabelion";
    if let Ok(me) = std::env::current_exe() {
        if let Some(dir) = me.parent() {
            let c = dir.join(name);
            if c.is_file() {
                return Some(c);
            }
        }
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    for d in std::env::split_paths(&path) {
        let c = d.join(name);
        if c.is_file() {
            return Some(c);
        }
    }
    let c = PathBuf::from(std::env::var_os("HOME")?)
        .join(".cargo/bin")
        .join(name);
    c.is_file().then_some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_owner_only_with_defaults_for_missing_fields() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().expect("tmp");
        assert_eq!(Settings::load(d.path()), Settings::default());
        let s = Settings {
            auto_lock_minutes: 15,
            lock_on_sleep: false,
            lock_on_screen_lock: false,
            launch_at_login: true,
        };
        s.save(d.path()).expect("save");
        assert_eq!(Settings::load(d.path()), s);
        let m = std::fs::metadata(d.path().join("app.json"))
            .expect("md")
            .permissions()
            .mode();
        assert_eq!(m & 0o777, 0o600);
        std::fs::write(d.path().join("app.json"), r#"{"auto_lock_minutes": 5}"#).expect("w");
        assert_eq!(Settings::load(d.path()).auto_lock_minutes, 5);
        assert!(Settings::load(d.path()).lock_on_sleep);
        assert!(
            Settings::load(d.path()).lock_on_screen_lock,
            "older app.json: on by default"
        );
    }

    #[test]
    fn missing_key_file_says_how_to_set_up() {
        let d = tempfile::tempdir().expect("tmp");
        let e = key_file(d.path()).expect_err("missing");
        assert!(e.to_string().contains("tabelion init"), "{e}");
    }
}
