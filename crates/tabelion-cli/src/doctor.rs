//! `tabelion doctor` (SPEC-06 §5) and the PATH check shared with `init`.

use std::path::{Path, PathBuf};

use anyhow::Result;
use tabelion_core::keys::{ItemAccess, MacKeychainProvider};
use tabelion_door::{load_chain, Identity};

use crate::args::{tilde, Args};
use crate::clients::{self, Client};
use crate::home::Decision;
use crate::signature::{self, Signature};
use crate::ui::{dim, green, red, yellow};
use crate::unlock::{config, key_file, keychain_enabled, open_reader_with, space};

/// Where the running binary stands relative to `$PATH`.
pub enum OnPath {
    /// `tabelion` on PATH is this binary.
    Yes,
    /// PATH finds a different `tabelion`.
    Other(PathBuf),
    /// Not found on PATH.
    No,
}

fn canon(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

/// The app's LaunchAgent (`apps/desktop/src/login.rs`) and the marker its second launch leaves
/// when the app is started twice at login (`apps/desktop/src/instance.rs`, `TWIN_MARKER`).
const LOGIN_AGENT: &str = "Library/LaunchAgents/org.tabelion.desktop.plist";
const LOGIN_TWIN: &str = "login-twin";

/// Start at login (macOS): on or off, and whether something besides the LaunchAgent also starts
/// Tabelion. Read from files only: nothing scripted, no permission asked (NEVER-BREAK §13).
fn login_status(r: &Report, dir: &Path) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let Ok(h) = crate::args::home() else { return };
    let on = h.join(LOGIN_AGENT).is_file();
    let twin = dir.join(LOGIN_TWIN).is_file();
    match (on, twin) {
        (true, true) => r.warn(
            "start at login: Tabelion is also in macOS Login Items (started twice at login). \
             Remove it in System Settings → General → Login Items & Extensions, under Open at Login",
        ),
        (true, false) => r.ok("start at login: on (LaunchAgent org.tabelion.desktop)"),
        (false, _) => r.skip("start at login: off (Tabelion → Settings → Open Tabelion at login)"),
    }
}

/// Check `$PATH` for this binary.
pub fn on_path() -> (OnPath, PathBuf) {
    let me = std::env::current_exe()
        .map(|p| canon(&p))
        .unwrap_or_default();
    let name = me
        .file_name()
        .map(|n| n.to_owned())
        .unwrap_or_else(|| "tabelion".into());
    let path = std::env::var_os("PATH").unwrap_or_default();
    for d in std::env::split_paths(&path) {
        let cand = d.join(&name);
        if cand.is_file() {
            return if canon(&cand) == me {
                (OnPath::Yes, me)
            } else {
                (OnPath::Other(cand), me)
            };
        }
    }
    (OnPath::No, me)
}

/// The one-line shell fix to put `dir` on PATH.
pub fn path_fix(dir: &Path) -> String {
    let shell = std::env::var("SHELL").unwrap_or_default();
    let rc = if shell.ends_with("zsh") {
        "~/.zshrc"
    } else if shell.ends_with("bash") {
        if cfg!(target_os = "macos") {
            "~/.bash_profile"
        } else {
            "~/.bashrc"
        }
    } else {
        "your shell's startup file"
    };
    let d = tilde(dir).replacen('~', "$HOME", 1);
    format!("echo 'export PATH=\"{d}:$PATH\"' >> {rc}   (then open a new terminal)")
}

/// Warn on stderr when the shell won't find `tabelion` by name.
pub fn warn_path() {
    let (state, me) = on_path();
    let dir = me.parent().map(Path::to_path_buf).unwrap_or_default();
    match state {
        OnPath::Yes => {}
        OnPath::No => eprintln!(
            "{} your shell can't run `tabelion` by name ({} is not on PATH). Fix: {}",
            yellow("note:"),
            tilde(&dir),
            path_fix(&dir)
        ),
        OnPath::Other(p) => eprintln!(
            "{} `tabelion` on your PATH is {}, not this binary ({}).",
            yellow("note:"),
            tilde(&p),
            tilde(&me)
        ),
    }
}

struct Report {
    failed: bool,
}

impl Report {
    fn ok(&self, what: &str) {
        println!("{}  {what}", green("ok  "));
    }
    fn warn(&self, what: &str) {
        println!("{}  {what}", yellow("warn"));
    }
    fn skip(&self, what: &str) {
        println!("{}  {what}", dim("skip"));
    }
    fn fail(&mut self, what: &str) {
        self.failed = true;
        println!("{}  {what}", red("FAIL"));
    }
}

/// `tabelion doctor`. Exit 1 if any check fails. Never prints keys or memory text.
pub async fn doctor(dir: &Path, a: &Args) -> Result<()> {
    a.only(&[], 1)?;
    let mut r = Report { failed: false };

    let (state, me) = on_path();
    match state {
        OnPath::Yes => r.ok(&format!("tabelion is on PATH ({})", tilde(&me))),
        OnPath::Other(p) => r.warn(&format!(
            "PATH runs {}, but this is {}",
            tilde(&p),
            tilde(&me)
        )),
        OnPath::No => {
            let d = me.parent().map(Path::to_path_buf).unwrap_or_default();
            r.fail(&format!("tabelion is not on PATH. Fix: {}", path_fix(&d)))
        }
    }

    own_signature(&r, &me);

    let kf = match key_file(dir) {
        Ok(kf) => {
            r.ok(&format!("Tabelion home {}", tilde(dir)));
            kf
        }
        Err(e) => {
            r.fail(&format!("{e:#}"));
            crate::exit(1);
        }
    };
    home_permissions(&mut r, dir);

    // Never reads the key here (that would be a second Keychain prompt on an unsigned build):
    // the item's presence and trust come without one; the key is read once, below, to open.
    if keychain_enabled() {
        match MacKeychainProvider::new(kf.vault_id()).access() {
            Ok(ItemAccess::Trusted) => {
                r.ok("unlock key is in the macOS Keychain; this build may read it")
            }
            Ok(ItemAccess::WouldPrompt) => r.warn(
                "unlock key is in the macOS Keychain, but this build isn't trusted yet \
                 (an unsigned rebuild): macOS asks once; choose Always Allow",
            ),
            Ok(ItemAccess::Missing) => {
                r.fail("no unlock key in the macOS Keychain; run `tabelion keychain add`")
            }
            Err(e) => r.fail(&format!("Keychain: {e}")),
        }
    } else if cfg!(target_os = "macos") {
        r.skip("Keychain (TABELION_NO_KEYCHAIN is set)");
    } else {
        r.skip("Keychain (macOS only; the door uses TABELION_PASSPHRASE)");
    }

    let cfg = match config(dir) {
        Ok(c) => c,
        Err(e) => {
            r.fail(&format!("door.json: {e:#}"));
            crate::exit(1);
        }
    };
    if let Err(e) = crate::client::flush_if_running(dir).await {
        r.warn(&format!("daemon did not flush: {e:#}"));
    }
    match open_reader_with(dir, false).await {
        Ok(v) => {
            r.ok("unlocks and opens your data");
            let pk = tabelion_ledger::Signer::public_key(v.signer());
            match load_chain(v.store(), &space(&cfg, &v), &[pk]).await {
                Ok(Some(c)) => r.ok(&format!(
                    "ledger verified: {} entries, reaches its stored head",
                    c.len()
                )),
                Ok(None) => r.ok("ledger: none yet (created when an agent first connects)"),
                Err(e) => r.fail(&format!("ledger: {e}")),
            }
            // SPEC-09 §6: the owner's corrections; the first number should stay 0.
            match tabelion_door::corrections::load(&v, &space(&cfg, &v)).await {
                Ok(c) => {
                    let line = crate::dry_run::corrections_line(&c);
                    if c.ready_to_sensitive > 0 {
                        r.warn(&line);
                    } else {
                        r.ok(&line);
                    }
                }
                Err(e) => r.warn(&format!("corrections: {e:#}")),
            }
        }
        Err(e) => r.fail(&format!("cannot open your data: {e:#}")),
    }

    daemon_status(&mut r, dir).await;
    login_status(&r, dir);

    let my_dir = canon(dir);
    for c in Client::ALL {
        let found = match clients::inspect(c) {
            Ok(f) => f,
            Err(e) => {
                r.fail(&format!("{}: {e:#}", c.name()));
                continue;
            }
        };
        let Some(f) = found else {
            r.skip(&format!(
                "{}: not connected (tabelion agent add <name> --install {})",
                c.name(),
                c.flag()
            ));
            continue;
        };
        let mut problems = Vec::new();
        let mut unsigned = None;
        match f.command.as_deref().map(Path::new) {
            None => problems.push("no command".to_owned()),
            Some(cmd) if !cmd.is_file() => {
                problems.push(format!("command {} does not exist", tilde(cmd)))
            }
            Some(cmd) => {
                let sig = signature::of(cmd);
                // Another binary is fine when it is a signed Tabelion CLI (the app's, or one
                // installed by scripts/install-cli.sh): that is what `--install` prefers.
                if canon(cmd) != me && !sig.is_stable() {
                    problems.push(format!(
                        "command is {}, not this binary {}",
                        tilde(cmd),
                        tilde(&me)
                    ));
                }
                if sig.is_unstable() {
                    unsigned = Some((cmd.to_path_buf(), sig));
                }
            }
        }
        if !f.runs_door {
            problems.push("args do not start with \"door\"".into());
        }
        match f.dir.as_deref() {
            Some(d) if canon(Path::new(d)) == my_dir => {}
            Some(d) => problems.push(format!("--dir is {d}, not {}", tilde(dir))),
            None => problems.push("no --dir".into()),
        }
        let agent = f.agent.clone().unwrap_or_default();
        match cfg.identify(f.agent.as_deref(), f.key.as_deref().map(|k| k.as_str())) {
            Identity::Known { .. } => {}
            Identity::Unknown if !cfg.agents.iter().any(|e| e.name == agent) => problems.push(
                format!("agent {agent:?} is not registered (tabelion agents)"),
            ),
            Identity::Unknown => problems.push(format!(
                "the key does not match agent {agent:?}; run `tabelion agent rekey {agent} --install {}`",
                c.flag()
            )),
        }
        if f.has_passphrase {
            problems.push("the entry contains TABELION_PASSPHRASE; remove it".into());
        }
        let flag = c.flag();
        if problems.is_empty() {
            let which = match f.command.as_deref() {
                Some(cmd) if canon(Path::new(cmd)) != me => {
                    format!("the signed {}", tilde(Path::new(cmd)))
                }
                _ => "this tabelion".into(),
            };
            r.ok(&format!(
                "{}: runs {which} as agent {agent} ({})",
                c.name(),
                tilde(&f.path)
            ));
        } else {
            r.fail(&format!("{}: {}", c.name(), problems.join("; ")));
        }
        // An installed app's CLI is what clients must launch (it matches the app's daemon and
        // an update replaces it in place); anything else is repaired by `tabelion repoint`.
        if let (Some(cmd), apps) = (f.command.as_deref(), signature::bundled_clis()) {
            let cmd = canon(Path::new(cmd));
            if !apps.is_empty() && !apps.iter().any(|a| canon(a) == cmd) {
                r.warn(&format!(
                    "{}: launches {}, not the app's {}. Fix: `tabelion repoint` (the app does it at start)",
                    c.name(),
                    tilde(&cmd),
                    tilde(&apps[0])
                ));
            }
        }
        if let Some((cmd, sig)) = unsigned {
            r.warn(&format!(
                "{}: launches {}, which is {}: macOS asks for Keychain access on every door start \
                 after a rebuild. Fix: scripts/install-cli.sh (or install Tabelion.app), then \
                 `tabelion agent rekey {agent} --install {flag}`",
                c.name(),
                tilde(&cmd),
                sig.describe()
            ));
        }
    }

    if r.failed {
        crate::exit(1);
    }
    println!("All checks passed.");
    Ok(())
}

/// This binary's signature (macOS): unsigned builds re-prompt for the Keychain on every rebuild.
fn own_signature(r: &Report, me: &Path) {
    match signature::of(me) {
        Signature::Team { identifier, .. } if identifier == signature::CLI_IDENTIFIER => r.ok(
            &format!("this binary is signed ({identifier}); Keychain trust survives updates"),
        ),
        Signature::Team { identifier, .. } => r.warn(&format!(
            "this binary is signed as {identifier}, not {}: it doesn't share Keychain trust with \
             Tabelion.app; re-sign with scripts/install-cli.sh",
            signature::CLI_IDENTIFIER
        )),
        s @ (Signature::AdHoc | Signature::Unsigned) => r.warn(&format!(
            "this binary is {}: macOS asks for Keychain access after every rebuild; \
             install a signed one with scripts/install-cli.sh",
            s.describe()
        )),
        Signature::Unknown => {}
    }
}

/// Ownership and modes of the home: exactly what the daemon will decide at start (home.rs).
/// Doctor only reports; the daemon makes the repair.
fn home_permissions(r: &mut Report, dir: &Path) {
    match crate::home::check(dir) {
        Ok(Decision::Ok) => r.ok("home is yours and owner-only (0700, files 0600)"),
        Ok(Decision::Repair(fixes)) => r.warn(&format!(
            "home is yours but not owner-only; the daemon will repair it at start: {}",
            crate::home::describe(&fixes)
        )),
        Ok(Decision::Refuse { path, owner, me }) => r.fail(&format!(
            "the daemon will refuse to start: {}",
            crate::home::refusal(&path, owner, me)
        )),
        Err(e) => r.fail(&format!("home permissions: {e:#}")),
    }
}

/// Running daemon (pid, uptime, connections) or not; flags a stale socket.
async fn daemon_status(r: &mut Report, dir: &Path) {
    let sock = tabelion_door::ipc::connect_path(dir);
    match crate::client::Owner::if_running(dir).await {
        Ok(Some(mut o)) => match o.call(serde_json::json!({"op": "status"})).await {
            Ok(st) => {
                r.ok(&format!(
                    "daemon running: pid {}, up {}, {} other connection(s), stops after {} idle",
                    st["pid"],
                    crate::ui::span(st["uptime_secs"].as_i64().unwrap_or(0)),
                    st["connections"].as_u64().unwrap_or(1).saturating_sub(1),
                    crate::ui::span(st["idle_timeout_secs"].as_i64().unwrap_or(0)),
                ));
                if st["locked"] == true {
                    r.warn("locked: agents' calls are refused until `tabelion unlock`");
                }
            }
            Err(e) => r.fail(&format!("daemon answers but status failed: {e:#}")),
        },
        Ok(None) if sock.exists() => r.warn(
            "daemon socket present but nobody answers (crashed?); it is replaced on the next start",
        ),
        Ok(None) => {
            r.ok("daemon not running (starts with the first door or owner command)");
            if dir.join(tabelion_door::daemon::LOCKED).exists() {
                r.warn("locked: agents' calls are refused until `tabelion unlock`");
            }
        }
        Err(e) => r.fail(&format!("daemon: {e:#}")),
    }
}
