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
    /// Ask for the Mac password or Touch ID before unlocking from the Keychain (SPEC-09 §14).
    /// Off by default.
    pub require_device_auth: bool,
    /// Protected standing grants already asked "Keep it?" about (SPEC-09 §9): grant ids.
    pub renewals_asked: Vec<String>,
    /// macOS "Open at Login" items for Tabelion were looked for (and removed) after the app was
    /// started twice at login; never asked again ([`crate::login::remove_login_items`]).
    pub login_items_checked: bool,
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
            require_device_auth: false,
            renewals_asked: Vec::new(),
            login_items_checked: false,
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

/// The CLI bundled in this app (`Tabelion.app/Contents/MacOS/tabelion`), when the app runs from
/// a bundle. It is signed with the app (package-macos.sh), so Keychain trust survives updates.
pub fn bundled_cli() -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    let dir = me.parent()?;
    let c = dir.join("tabelion");
    (dir.ends_with("Contents/MacOS") && c.is_file()).then_some(c)
}

/// What [`link_cli`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum CliLink {
    /// `<bin>/tabelion` now points at the bundled CLI (created or moved from another app copy).
    Linked(PathBuf),
    /// It already did.
    AlreadyLinked(PathBuf),
    /// Something else is there (a `cargo install`ed binary, the user's own link): left alone.
    Kept(PathBuf),
}

/// Put the bundled, signed CLI on PATH as the symlink `<bin_dir>/tabelion` (macOS: the app
/// calls this with `~/.local/bin` at launch; Homebrew's cask links it too). Only a missing
/// entry, a dangling link or a link into another `Tabelion.app` is replaced; a regular file
/// or another link is never touched.
pub fn link_cli(bundled: &Path, bin_dir: &Path) -> Result<CliLink, Error> {
    let at = bin_dir.join("tabelion");
    match std::fs::symlink_metadata(&at) {
        Ok(md) if md.file_type().is_symlink() => {
            let target = std::fs::read_link(&at)?;
            if target == bundled {
                return Ok(CliLink::AlreadyLinked(at));
            }
            let dangling = !at.exists();
            let other_app = target.ends_with("Contents/MacOS/tabelion")
                && target.to_string_lossy().contains(".app/");
            if !(dangling || other_app) {
                return Ok(CliLink::Kept(at));
            }
            std::fs::remove_file(&at)?;
        }
        Ok(_) => return Ok(CliLink::Kept(at)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    std::fs::create_dir_all(bin_dir)?;
    std::os::unix::fs::symlink(bundled, &at)?;
    Ok(CliLink::Linked(at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_the_bundled_cli_without_touching_other_binaries() {
        let d = tempfile::tempdir().expect("tmp");
        let app = d.path().join("A/Tabelion.app/Contents/MacOS");
        std::fs::create_dir_all(&app).expect("app");
        let cli = app.join("tabelion");
        std::fs::write(&cli, b"signed").expect("cli");
        let bin = d.path().join("bin");
        let at = bin.join("tabelion");
        assert_eq!(
            link_cli(&cli, &bin).expect("link"),
            CliLink::Linked(at.clone())
        );
        assert_eq!(std::fs::read_link(&at).expect("link"), cli);
        assert_eq!(
            link_cli(&cli, &bin).expect("again"),
            CliLink::AlreadyLinked(at.clone())
        );
        // A link into another copy of the app is moved to this one.
        let old = d.path().join("B/Tabelion.app/Contents/MacOS");
        std::fs::create_dir_all(&old).expect("old");
        std::fs::write(old.join("tabelion"), b"old").expect("old cli");
        std::fs::remove_file(&at).expect("rm");
        std::os::unix::fs::symlink(old.join("tabelion"), &at).expect("ln");
        assert_eq!(
            link_cli(&cli, &bin).expect("move"),
            CliLink::Linked(at.clone())
        );
        // A dangling link is replaced.
        std::fs::remove_file(&at).expect("rm");
        std::os::unix::fs::symlink(d.path().join("gone"), &at).expect("ln");
        assert_eq!(
            link_cli(&cli, &bin).expect("dangling"),
            CliLink::Linked(at.clone())
        );
        // The user's own binary or link is never touched.
        std::fs::remove_file(&at).expect("rm");
        std::fs::write(&at, b"cargo build").expect("file");
        assert_eq!(
            link_cli(&cli, &bin).expect("kept"),
            CliLink::Kept(at.clone())
        );
        assert_eq!(std::fs::read(&at).expect("read"), b"cargo build");
        std::fs::remove_file(&at).expect("rm");
        let mine = d.path().join("mine");
        std::fs::write(&mine, b"mine").expect("mine");
        std::os::unix::fs::symlink(&mine, &at).expect("ln");
        assert_eq!(
            link_cli(&cli, &bin).expect("kept"),
            CliLink::Kept(at.clone())
        );
        assert_eq!(std::fs::read_link(&at).expect("link"), mine);
    }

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
            require_device_auth: true,
            renewals_asked: vec!["g1".into()],
            login_items_checked: true,
        };
        assert!(!Settings::default().require_device_auth, "off by default");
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
