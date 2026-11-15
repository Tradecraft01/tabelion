//! Launch at login without a helper: a per-user LaunchAgent on macOS, an XDG autostart entry on
//! Linux. Both point at the running app binary.
//!
//! This is the one start-at-login mechanism (owner's Mac, 2026-11-15: the LaunchAgent and an
//! "Open at Login" item named Tabelion both started the app). No Tabelion code ever created such
//! a login item (no `osascript`, System Events or `SMAppService` call in any commit). One added by
//! hand is never removed silently: when the app is started twice at login (`instance.rs`),
//! Settings and `doctor` say so and open [`LOGIN_ITEMS_PANE`]; only uninstall, at the owner's
//! request, tries [`remove_login_items`]. Nothing here asks for an admin password
//! (NEVER-BREAK §13).

use std::path::{Path, PathBuf};

use crate::Error;

const LABEL: &str = "org.tabelion.desktop";

fn entry_path(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/LaunchAgents")
            .join(format!("{LABEL}.plist"))
    } else {
        home.join(".config/autostart/tabelion.desktop")
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The file that makes the app start at login.
pub fn entry(exe: &Path) -> String {
    let exe = exe.display().to_string();
    if cfg!(target_os = "macos") {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key><array><string>{}</string></array>
  <key>RunAtLoad</key><true/>
  <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
"#,
            xml_escape(&exe)
        )
    } else {
        format!(
            "[Desktop Entry]\nType=Application\nName=Tabelion\nExec=\"{}\"\nX-GNOME-Autostart-enabled=true\nNoDisplay=true\n",
            exe.replace('"', "\\\"")
        )
    }
}

/// Turn launch at login on or off for the user whose home is `user_home`.
pub fn set(user_home: &Path, exe: &Path, on: bool) -> Result<(), Error> {
    let p = entry_path(user_home);
    if on {
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(&p, entry(exe))?;
    } else {
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Is it on?
pub fn is_set(user_home: &Path) -> bool {
    entry_path(user_home).is_file()
}

/// The program the entry starts, if there is an entry.
pub fn program(user_home: &Path) -> Option<String> {
    let body = std::fs::read_to_string(entry_path(user_home)).ok()?;
    let p = if cfg!(target_os = "macos") {
        let rest = &body[body.find("<array><string>")? + "<array><string>".len()..];
        rest[..rest.find("</string>")?]
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&")
    } else {
        let line = body.lines().find_map(|l| l.strip_prefix("Exec="))?;
        line.trim_matches('"').replace("\\\"", "\"")
    };
    Some(p)
}

/// A running app bundle's binary (`…/X.app/Contents/MacOS/…`), the only kind the entry may be
/// moved to: a development build must never take over the installed app's login entry.
fn in_bundle(exe: &Path) -> bool {
    exe.parent().is_some_and(|d| d.ends_with("Contents/MacOS"))
        && exe
            .components()
            .any(|c| c.as_os_str().to_string_lossy().ends_with(".app"))
}

/// With launch at login on, point the entry at `exe` when the app moved (or was replaced by a
/// copy elsewhere). Returns whether it rewrote the entry.
pub fn heal(user_home: &Path, exe: &Path) -> Result<bool, Error> {
    match program(user_home) {
        Some(p) if in_bundle(exe) && Path::new(&p) != exe => {
            set(user_home, exe, true)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// System Settings → General → Login Items & Extensions (opening it needs no permission).
pub const LOGIN_ITEMS_PANE: &str =
    "x-apple.systempreferences:com.apple.LoginItems-Settings.extension";

/// The AppleScript that deletes macOS "Open at Login" items for Tabelion and returns how many.
pub const REMOVE_LOGIN_ITEMS: &str = r#"tell application "System Events"
  set found to (every login item whose name is "Tabelion" or path contains "/Tabelion.app")
  set n to count of found
  if n > 0 then delete (every login item whose name is "Tabelion" or path contains "/Tabelion.app")
  return n
end tell"#;

/// Remove "Open at Login" items for Tabelion (macOS; elsewhere none exist). Uninstall only:
/// macOS asks the owner once whether Tabelion may control System Events (an automation
/// consent, never an admin password). Returns how many were removed.
pub fn remove_login_items() -> Result<u32, String> {
    if !cfg!(target_os = "macos") {
        return Ok(0);
    }
    let out = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", REMOVE_LOGIN_ITEMS])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .map_err(|_| "unexpected answer from System Events".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_and_off() {
        let d = tempfile::tempdir().expect("tmp");
        let exe = Path::new("/Applications/Tabelion.app/Contents/MacOS/tabelion-desktop");
        set(d.path(), exe, true).expect("on");
        assert!(is_set(d.path()));
        let body = std::fs::read_to_string(entry_path(d.path())).expect("read");
        assert!(body.contains("tabelion-desktop"));
        set(d.path(), exe, false).expect("off");
        assert!(!is_set(d.path()));
        set(d.path(), exe, false).expect("off twice is fine");
    }

    #[test]
    fn a_moved_app_takes_its_login_entry_along_but_a_dev_build_never_does() {
        let d = tempfile::tempdir().expect("tmp");
        let old = Path::new("/Applications/Tabelion.app/Contents/MacOS/tabelion-desktop");
        let new =
            Path::new("/Users/u/Applications/Tabelion & Co.app/Contents/MacOS/tabelion-desktop");
        let dev = Path::new("/Users/u/src/tabelion/target/release/tabelion-desktop");
        assert!(!heal(d.path(), new).expect("off"), "off stays off");
        assert_eq!(program(d.path()), None);
        set(d.path(), old, true).expect("on");
        assert_eq!(program(d.path()).as_deref(), old.to_str());
        assert!(!heal(d.path(), old).expect("same"));
        assert!(
            !heal(d.path(), dev).expect("dev"),
            "a dev build never takes over"
        );
        assert_eq!(program(d.path()).as_deref(), old.to_str());
        assert!(heal(d.path(), new).expect("moved"));
        assert_eq!(
            program(d.path()).as_deref(),
            new.to_str(),
            "escaped and read back"
        );
        assert!(is_set(d.path()));
    }

    #[test]
    fn the_login_item_script_only_touches_tabelion() {
        assert!(REMOVE_LOGIN_ITEMS.contains(r#"name is "Tabelion""#));
        assert!(REMOVE_LOGIN_ITEMS.contains(r#"path contains "/Tabelion.app""#));
        assert_eq!(REMOVE_LOGIN_ITEMS.matches("delete").count(), 1);
    }
}
