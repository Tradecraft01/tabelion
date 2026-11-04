//! Launch at login without a helper: a per-user LaunchAgent on macOS, an XDG autostart entry on
//! Linux. Both point at the running app binary.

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
}
