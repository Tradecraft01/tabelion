//! Code signatures of `tabelion` binaries (macOS). Keychain trust follows a team signature's
//! identifier + team, so a signed CLI keeps it across rebuilds; an unsigned or ad-hoc binary
//! (what `cargo install` produces) is trusted by its exact hash, and every rebuild asks again
//! (FRICTION-LOG 2026-11-04/05). Used by `agent add|rekey --install` to point client configs
//! at a signed binary and by `doctor` to warn about unsigned ones.

use std::path::{Path, PathBuf};

/// The identifier every Tabelion CLI is signed with (`scripts/sign-cli.sh`, the app bundle):
/// one identifier, so the CLI in the app and an installed one share Keychain trust.
pub const CLI_IDENTIFIER: &str = "org.tabelion.cli";

/// What macOS sees on a binary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signature {
    /// Signed by a team certificate (Developer ID or development): trust survives rebuilds.
    Team {
        /// Signing identifier (`org.tabelion.cli` for ours).
        identifier: String,
        /// Team id.
        team: String,
    },
    /// Ad-hoc signature (the linker's default on Apple silicon): trusted by hash only.
    AdHoc,
    /// No signature at all.
    Unsigned,
    /// Not macOS, or `codesign` could not tell.
    Unknown,
}

impl Signature {
    /// Whether Keychain trust survives a rebuild of this binary.
    pub fn is_stable(&self) -> bool {
        matches!(self, Signature::Team { .. })
    }

    /// Whether this is a binary macOS will re-prompt for after every rebuild.
    pub fn is_unstable(&self) -> bool {
        matches!(self, Signature::AdHoc | Signature::Unsigned)
    }

    /// One phrase for messages.
    pub fn describe(&self) -> String {
        match self {
            Signature::Team { identifier, team } => format!("signed ({identifier}, team {team})"),
            Signature::AdHoc => "not signed with a Developer ID (ad-hoc)".into(),
            Signature::Unsigned => "unsigned".into(),
            Signature::Unknown => "signature unknown".into(),
        }
    }
}

/// Parse `codesign -dv --verbose=2` output (it writes to stderr).
pub fn parse(exit_ok: bool, out: &str) -> Signature {
    if out.contains("not signed at all") {
        return Signature::Unsigned;
    }
    if !exit_ok {
        return Signature::Unknown;
    }
    let field = |k: &str| {
        out.lines()
            .find_map(|l| l.strip_prefix(k))
            .map(|v| v.trim().to_owned())
    };
    if field("Signature=").as_deref() == Some("adhoc") {
        return Signature::AdHoc;
    }
    match (field("Identifier="), field("TeamIdentifier=")) {
        (Some(identifier), Some(team)) if team != "not set" && !team.is_empty() => {
            Signature::Team { identifier, team }
        }
        (Some(_), _) => Signature::AdHoc,
        _ => Signature::Unknown,
    }
}

/// The signature of `path` (macOS; elsewhere `Unknown`).
pub fn of(path: &Path) -> Signature {
    if !cfg!(target_os = "macos") {
        return Signature::Unknown;
    }
    match std::process::Command::new("/usr/bin/codesign")
        .args(["-dv", "--verbose=2"])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .output()
    {
        Ok(o) => parse(o.status.success(), &String::from_utf8_lossy(&o.stderr)),
        Err(_) => Signature::Unknown,
    }
}

/// Folders searched for `Tabelion.app`: `$TABELION_APPS_DIR` (colon-separated; tests point it
/// at a temp folder), else `/Applications` and `~/Applications`.
pub fn app_dirs() -> Vec<PathBuf> {
    if let Some(v) = std::env::var_os("TABELION_APPS_DIR") {
        return std::env::split_paths(&v).collect();
    }
    let mut v = vec![PathBuf::from("/Applications")];
    if let Ok(h) = crate::args::home() {
        v.push(h.join("Applications"));
    }
    v
}

/// The CLI bundled in each installed `Tabelion.app`.
pub fn bundled_clis() -> Vec<PathBuf> {
    app_dirs()
        .into_iter()
        .map(|d| d.join("Tabelion.app/Contents/MacOS/tabelion"))
        .filter(|p| p.is_file())
        .collect()
}

/// Which binary a client config should launch, and why.
#[derive(Debug, PartialEq, Eq)]
pub enum DoorBinary {
    /// This binary; it is signed.
    ThisSigned(PathBuf),
    /// This binary is not signed, but a signed Tabelion CLI (the app's) is installed: use it.
    Signed {
        /// The signed binary.
        path: PathBuf,
        /// This (unsigned) binary.
        instead_of: PathBuf,
    },
    /// Nothing signed is available (or not macOS): this binary.
    ThisUnsigned(PathBuf, Signature),
}

impl DoorBinary {
    /// The path to write into the client config.
    pub fn path(&self) -> &Path {
        match self {
            DoorBinary::ThisSigned(p) | DoorBinary::ThisUnsigned(p, _) => p,
            DoorBinary::Signed { path, .. } => path,
        }
    }
}

/// Is `p` the CLI bundled inside a `Tabelion.app` (`…/Tabelion.app/Contents/MacOS/tabelion`)?
pub fn is_bundled(p: &Path) -> bool {
    p.ends_with("Contents/MacOS/tabelion")
        && p.components().any(|c| c.as_os_str() == "Tabelion.app")
}

/// Choose the door binary. A client config must launch the CLI of the installed app, which an
/// app update replaces in place and which always matches the app's daemon, never a `cargo
/// install`ed copy that drifts from it (owner's Mac, 2026-11-15). So: `me` when it is itself a
/// signed app CLI; else the first signed candidate (an installed app's CLI); else `me` (signed
/// or not: no app installed). `sig` is injected for tests.
pub fn choose(me: &Path, candidates: &[PathBuf], sig: impl Fn(&Path) -> Signature) -> DoorBinary {
    let mine = sig(me);
    if mine.is_stable() && is_bundled(me) {
        return DoorBinary::ThisSigned(me.to_path_buf());
    }
    for c in candidates {
        if c != me && sig(c).is_stable() {
            return DoorBinary::Signed {
                path: c.clone(),
                instead_of: me.to_path_buf(),
            };
        }
    }
    if mine.is_stable() {
        return DoorBinary::ThisSigned(me.to_path_buf());
    }
    DoorBinary::ThisUnsigned(me.to_path_buf(), mine)
}

/// The door binary for `--install`: [`choose`] over the installed app CLIs.
/// `$TABELION_DOOR_BIN` overrides the choice (an explicit path is used as given).
pub fn door_binary(me: &Path) -> DoorBinary {
    if let Some(p) = std::env::var_os("TABELION_DOOR_BIN") {
        let p = PathBuf::from(p);
        let s = of(&p);
        return if s.is_stable() {
            DoorBinary::ThisSigned(p)
        } else {
            DoorBinary::ThisUnsigned(p, s)
        };
    }
    choose(me, &bundled_clis(), of)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEV_ID: &str = "Executable=/Users/x/.cargo/bin/tabelion\nIdentifier=org.tabelion.cli\n\
        Format=Mach-O thin (arm64)\nCodeDirectory v=20500 size=31188 flags=0x10000(runtime)\n\
        Authority=Developer ID Application: Someone (ABCDE12345)\nTeamIdentifier=ABCDE12345\n";
    const ADHOC: &str = "Executable=/x/tabelion\nIdentifier=tabelion-55e1\n\
        CodeDirectory v=20400 size=1 flags=0x20002(adhoc,linker-signed)\nSignature=adhoc\n\
        TeamIdentifier=not set\n";

    #[test]
    fn parses_codesign_output() {
        assert_eq!(
            parse(true, DEV_ID),
            Signature::Team {
                identifier: "org.tabelion.cli".into(),
                team: "ABCDE12345".into()
            }
        );
        assert_eq!(parse(true, ADHOC), Signature::AdHoc);
        assert_eq!(
            parse(false, "/x/tabelion: code object is not signed at all\n"),
            Signature::Unsigned
        );
        assert_eq!(
            parse(false, "/x: No such file or directory"),
            Signature::Unknown
        );
        assert!(parse(true, DEV_ID).is_stable());
        assert!(Signature::AdHoc.is_unstable() && Signature::Unsigned.is_unstable());
        assert!(!Signature::Unknown.is_unstable() && !Signature::Unknown.is_stable());
    }

    #[test]
    fn client_configs_launch_the_installed_apps_cli_not_a_cargo_one() {
        let me = PathBuf::from("/u/.cargo/bin/tabelion");
        let app = PathBuf::from("/Applications/Tabelion.app/Contents/MacOS/tabelion");
        let signed = |p: &Path| {
            if p == app {
                parse(true, DEV_ID)
            } else {
                Signature::AdHoc
            }
        };
        assert_eq!(
            choose(&me, std::slice::from_ref(&app), signed),
            DoorBinary::Signed {
                path: app.clone(),
                instead_of: me.clone()
            }
        );
        // A signed cargo `me` still gives way to the installed app's CLI.
        let all = |_: &Path| parse(true, DEV_ID);
        assert_eq!(
            choose(&me, std::slice::from_ref(&app), all),
            DoorBinary::Signed {
                path: app.clone(),
                instead_of: me.clone()
            }
        );
        // No app installed: a signed `me`.
        assert_eq!(choose(&me, &[], all), DoorBinary::ThisSigned(me.clone()));
        // The app's own CLI (another copy, e.g. ~/Applications) is itself.
        let other = PathBuf::from("/Users/u/Applications/Tabelion.app/Contents/MacOS/tabelion");
        assert_eq!(
            choose(&other, std::slice::from_ref(&app), all),
            DoorBinary::ThisSigned(other.clone())
        );
        // Nothing signed anywhere: this binary, with what it is.
        let none = |_: &Path| Signature::Unsigned;
        assert_eq!(
            choose(&me, std::slice::from_ref(&app), none),
            DoorBinary::ThisUnsigned(me.clone(), Signature::Unsigned)
        );
        assert_eq!(choose(&me, &[], none).path(), me.as_path());
    }
}
