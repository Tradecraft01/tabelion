//! `tabelion` — owner CLI and the door launcher.
//!
//! The home directory (`--dir`, default `$TABELION_HOME` or `~/.tabelion`) holds `vault.db`
//! (SQLCipher), `keyfile.json` (wrapped master key) and `door.json` (agents; no secrets).
//! Unlocking: see [`unlock`]. Output rules (SPEC-06 §3): help goes to stdout with exit 0;
//! errors are one line on stderr (exit 1, usage mistakes exit 2); colour only on a TTY.

mod adapters;
mod agents;
mod args;
mod client;
mod clients;
mod doctor;
mod dry_run;
mod home;
mod import_cmd;
mod keys;
mod ledger_cmd;
mod me;
mod memories;
mod proxy;
mod quick;
mod review;
mod review_session;
mod rules;
mod signature;
mod ui;
mod unlock;

use std::path::Path;
use std::sync::Arc;

use anyhow::{bail, Result};
use tabelion_core::keys::MacKeychainProvider;
use tabelion_core::{Setup, SqliteStore, Vault};
use tabelion_door::{Door, DoorConfig, DoorOptions};

use crate::args::{tilde, usage, Args, UsageError};
use crate::unlock::{
    config, key_file, keychain_enabled, new_passphrase, open_vault_with, passphrase,
    with_passphrase,
};

const USAGE: &str = "\
Tabelion — the door between your AI clients and what they may know, and the record of what they did.

Set up
  tabelion init [--keychain-only]        create ~/.tabelion; prints your 12-word recovery code once
                                         (--keychain-only: no passphrase, macOS Keychain only)
  tabelion doctor                        check PATH, Keychain, vault, ledger and client configs

Your memories
  tabelion list [--labels a,b] [--pending]
  tabelion show <id>
  tabelion me [set NAME… | clear]        the names that are you: facts agents save about them are
                                         yours (set from imports; \"I …\" is always yours)
  tabelion remember \"text\" --labels a,b
  tabelion forget <id> [--yes]           destroy a memory (also approves an agent's forget request)

Bring in what other assistants learned
  tabelion import PATH [--from chatgpt|claude] [--conversations] [--extractor auto|heuristic|ollama]
                       [--tag REF=me|other:NAME|roleplay]... [--verbose] [--dry-run | --quick [--json]]
                                         a ChatGPT or Claude export: a .zip, conversations.json, or a
                                         Claude manifest.json / its folder / a zip of its parts. The
                                         memories file is read first; conversations only with
                                         --conversations. A local model (Ollama) splits facts when one
                                         answers. Conversations that look like another person are
                                         asked about (or held back; --tag decides them). --dry-run
                                         lists every candidate with its labels and why, proposes
                                         nothing and writes nothing. --quick: Tabelion places what
                                         it can (sensitive facts locked, the rest ready) and asks
                                         only about real doubts: s sensitive · f fine · d delete
                                         (p replace · b keep both · o keep old for an update); the
                                         rest stays waiting. --json: no questions; the last line is
                                         the result as JSON (the app's wizard)
  tabelion review [--label X] [--from SOURCE] [--by-label]
                                         proposals waiting for you (imports and agents); on a terminal,
                                         grouped by label, one key each: a accept · r reject · l relabel
                                         · A/R the rest of the group · t whose conversation · s skip ·
                                         q quit (one unlock for the whole batch); a likely duplicate:
                                         o keep old · p replace · b keep both
  tabelion review list [--label X] [--from SOURCE] [--by-label]   just the table
  tabelion review session                        the one-key walk, keys read from stdin when piped
  tabelion review accept <id> [--labels a,b]
  tabelion review reject <id>
  tabelion review accept-all|reject-all --label X [--yes]
  tabelion review clear-rejected [--yes]         let imports propose rejected texts again
  tabelion review clear-attribution [--yes]      ask again whose each imported conversation is

AI clients (agents)
  tabelion agent add <name> [--install claude-desktop|cursor|claude-code | --print] [--save | --no-save]
                       [--rule | --no-rule]
                                         asks once: let it save what it learns about you (saved
                                         facts stay locked until you allow reading); shows the
                                         instruction that makes the client ask Tabelion first
                                         (Claude Code: offers to write it into ~/.claude/CLAUDE.md)
  tabelion agent save <name>             let an agent save what it learns about you
  tabelion agent rekey <name> [--install claude-desktop|cursor|claude-code | --print] [--rule | --no-rule]
  tabelion uninstall claude-desktop|cursor|claude-code   (also removes the Claude Code instruction)
  tabelion repoint [--json]                               (connected apps launch the installed app's tabelion)
  tabelion rule add|remove claude-code   the \"ask Tabelion first\" instruction in ~/.claude/CLAUDE.md
  tabelion destroy --confirm destroy     erase this Tabelion home and its Keychain unlock key
  tabelion agents                        agents, their clients and live grants

What agents may see
  tabelion grant <agent> --labels a,b [--read] [--write] [--act] [--ttl SECS] [--rate N] [--count N]
  tabelion grants [--agent NAME] [--all]
  tabelion revoke <grant-id>
  tabelion requests [--all]              grant requests waiting for you
  tabelion approve <request-id> [--ttl SECS] [--labels a,b] [--once]
                                         --once: until that client disconnects (≤ 1 h; --labels may
                                         narrow it too); a daemon
                                         restart also ends it, and the agent must ask again
  tabelion deny <request-id>

The record (ledger)
  tabelion ledger tail [-n 20]
  tabelion ledger export [--out FILE] [--format jsonl|cbor]
  tabelion ledger verify [FILE]

Plumbing
  tabelion door [--agent NAME]           what an MCP client launches (key: TABELION_AGENT_KEY)
  tabelion serve [--idle-timeout SECS]   the background daemon (started for you when needed)
  tabelion stop                          stop the daemon
  tabelion lock                          refuse every agent call (recorded) until unlocked
  tabelion unlock                        serve agents again (asks Keychain or passphrase)
  tabelion keychain add|status|remove    store, check (never prompts) or remove the Keychain unlock key

Ids: the first 4+ characters shown by list/grants/requests are enough.
Options: --dir PATH (default $TABELION_HOME or ~/.tabelion) · -h, --help";

/// `tabelion init [--keychain-only] [--json]`. `--keychain-only` (SPEC-09 §8): no passphrase;
/// the unlock key lives only in the Keychain (the recovery code is still the way back).
/// `--json` (the app's first run): no text, one JSON line with the recovery code.
async fn init(dir: &Path, a: &Args) -> Result<()> {
    a.only(&["keychain-only", "json"], 1)?;
    let keychain_only = a.has("keychain-only");
    let json_out = a.has("json");
    if keychain_only && !keychain_enabled() {
        bail!("--keychain-only needs the macOS Keychain; choose a passphrase instead");
    }
    if dir.join("keyfile.json").exists() {
        bail!("{} is already set up", tilde(dir));
    }
    if dir.exists() {
        if let home::Decision::Refuse { path, owner, me } = home::check(dir)? {
            bail!("{}", home::refusal(&path, owner, me));
        }
    }
    let pass = if keychain_only {
        None
    } else {
        Some(new_passphrase()?)
    };
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        // Created 0700 (no umask window); an existing empty home is tightened too.
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let setup = match &pass {
        Some(p) => Setup::with_passphrase(p.as_bytes())?,
        None => Setup::with_master_key(tabelion_core::keys::MasterKey::generate()?)?,
    };
    let store = SqliteStore::open_with_master(dir.join("vault.db"), &setup.master_key)?;
    Vault::init(store, &setup).await?;
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join("keyfile.json"))?
            .write_all(setup.key_file.to_json()?.as_bytes())?;
    }
    DoorConfig::default().save(&dir.join("door.json"))?;
    let mut in_keychain = false;
    if keychain_enabled() {
        match MacKeychainProvider::new(setup.key_file.vault_id()).store(&setup.master_key) {
            Ok(()) => in_keychain = true,
            // Without a passphrase the Keychain is the only unlock: undo the setup.
            Err(e) if keychain_only => {
                let _ = std::fs::remove_dir_all(dir);
                bail!("could not store the key in the Keychain ({e}); nothing was set up");
            }
            Err(e) => eprintln!(
                "warning: could not store the key in the Keychain ({e}); run `tabelion keychain add`"
            ),
        }
    }
    if json_out {
        println!(
            "{}",
            serde_json::json!({
                "home": dir.display().to_string(),
                "keychain": in_keychain,
                "passphrase": pass.is_some(),
                "recovery_code": setup.recovery_code.words().as_str(),
            })
        );
        return Ok(());
    }
    println!("Tabelion is set up in {}.", tilde(dir));
    if in_keychain {
        println!(
            "Unlock key stored in the macOS Keychain (service \"tabelion\"); commands won't ask for your passphrase."
        );
    }
    println!();
    println!("RECOVERY CODE (12 words, shown only this once):");
    println!("  {}", setup.recovery_code.words().as_str());
    println!("Write it on paper and keep it offline. It resets a forgotten passphrase.");
    println!("No app or AI client ever needs it; it is not an agent key.");
    println!();
    println!("Next:");
    println!("  tabelion remember \"Prefers green tea in the morning\" --labels food");
    println!("  tabelion agent add claude-desktop --install claude-desktop");
    doctor::warn_path();
    Ok(())
}

fn keychain(dir: &Path, a: &Args) -> Result<()> {
    a.only(&[], 2)?;
    if !cfg!(target_os = "macos") {
        bail!("the Keychain is macOS only; use TABELION_PASSPHRASE");
    }
    let kf = key_file(dir)?;
    let provider = MacKeychainProvider::new(kf.vault_id());
    match a.arg(1) {
        Some("add") => {
            let mk = with_passphrase(&kf, &passphrase()?)?;
            provider.store(&mk)?;
            println!(
                "Unlock key stored in the macOS Keychain (account {}).",
                kf.vault_id()
            );
        }
        Some("status") => {
            // Never prompts: presence from attributes, trust from a read with prompts disabled.
            let me = std::env::current_exe().unwrap_or_default();
            match provider.access()? {
                tabelion_core::keys::ItemAccess::Trusted => println!(
                    "Unlock key: in the Keychain (account {}).\nThis binary ({}) is trusted: it unlocks without asking.",
                    kf.vault_id(),
                    tilde(&me)
                ),
                tabelion_core::keys::ItemAccess::WouldPrompt => println!(
                    "Unlock key: in the Keychain (account {}).\nThis binary ({}) is not trusted yet: macOS will ask once; choose Always Allow.\n\
                     Unsigned development builds lose that trust on every rebuild; signed releases keep it.",
                    kf.vault_id(),
                    tilde(&me)
                ),
                tabelion_core::keys::ItemAccess::Missing => println!(
                    "No unlock key in the Keychain for this Tabelion home. Run `tabelion keychain add`."
                ),
            }
        }
        Some("remove") => {
            let existed = provider.remove()?;
            println!(
                "{}",
                if existed {
                    "Unlock key removed from the Keychain."
                } else {
                    "No unlock key in the Keychain."
                }
            );
        }
        _ => return Err(usage(
            "use `tabelion keychain add`, `tabelion keychain status` or `tabelion keychain remove`",
        )),
    }
    Ok(())
}

/// `tabelion serve`: the daemon, the single writer for this home (ADR-0011).
async fn serve(dir: &Path, a: &Args) -> Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt;
    a.only(&["idle-timeout", "passphrase-stdin"], 1)?;
    key_file(dir)?;
    // Same decision `doctor` reports (home.rs): repair our own home, refuse someone else's.
    match home::check(dir)? {
        home::Decision::Ok => {}
        home::Decision::Repair(fixes) => {
            home::apply(&fixes)?;
            tracing::warn!(entries = fixes.len(), "home permissions repaired");
            // stderr is daemon.log when started by a door or owner command.
            eprintln!(
                "note: repaired permissions (owner-only): {}",
                home::describe(&fixes)
            );
        }
        home::Decision::Refuse { path, owner, me } => {
            bail!("{}", home::refusal(&path, owner, me))
        }
    }
    let mut lock = std::fs::OpenOptions::new()
        .mode(0o600)
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(tabelion_door::ipc::LOCK))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            let pid =
                std::fs::read_to_string(dir.join(tabelion_door::ipc::LOCK)).unwrap_or_default();
            println!(
                "The Tabelion daemon is already running (pid {}).",
                pid.trim()
            );
            return Ok(());
        }
        Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
    }
    lock.set_len(0)?;
    write!(lock, "{}", std::process::id())?;
    lock.flush()?;

    let cfg = config(dir)?;
    let idle = match a.num::<u64>("idle-timeout")? {
        Some(s) => s,
        None => match std::env::var("TABELION_IDLE_TIMEOUT").ok() {
            Some(v) => v
                .parse()
                .map_err(|_| usage("TABELION_IDLE_TIMEOUT must be a whole number of seconds"))?,
            None => cfg.daemon_idle_secs.unwrap_or(300),
        },
    };
    let v = open_vault_with(dir, a.has("passphrase-stdin")).await?;
    let notifier = Arc::new(tabelion_door::AppNotifier::default());
    let door = Door::open(
        v,
        DoorOptions {
            space: cfg.space,
            approver: Arc::clone(&notifier) as Arc<dyn tabelion_door::Approver>,
            approval_wait: match std::env::var("TABELION_APPROVAL_WAIT").ok() {
                // Tests and headless runs: seconds, 0 = don't wait (ADR-0019).
                Some(v) => match v.parse::<u64>().map_err(|_| {
                    usage("TABELION_APPROVAL_WAIT must be a whole number of seconds")
                })? {
                    0 => None,
                    s => Some(std::time::Duration::from_secs(s.min(600))),
                },
                None => cfg.approval_wait(),
            },
            ..DoorOptions::default()
        },
    )
    .await?;
    tabelion_door::daemon::run(
        door,
        &notifier,
        tabelion_door::DaemonOptions {
            home: dir.to_path_buf(),
            idle: std::time::Duration::from_secs(idle.max(1)),
            // With no app connected the daemon locks on its own (SPEC-07 review);
            // TABELION_NO_AUTO_LOCK turns that off (tests, headless CI runners).
            auto_lock: std::env::var_os("TABELION_NO_AUTO_LOCK")
                .is_none()
                .then(|| {
                    Arc::new(tabelion_door::presence::SystemPresence)
                        as Arc<dyn tabelion_door::presence::Presence>
                }),
        },
    )
    .await?;
    // `lock` is released when the process exits.
    drop(lock);
    Ok(())
}

/// `tabelion door`: what an MCP client launches. A proxy to the daemon that keeps the client's
/// session across daemon restarts ([`proxy`], ADR-0011/0012).
async fn door(dir: &Path, a: &Args) -> Result<()> {
    a.only(&["agent"], 1)?;
    config(dir)?;
    proxy::run(
        dir,
        a.flag("agent").map(str::to_owned),
        std::env::var("TABELION_AGENT_KEY").ok(),
    )
    .await
}

/// `tabelion lock` / `tabelion unlock` (ADR-0014). Unlocking first proves the unlock key
/// (Keychain, `TABELION_PASSPHRASE` or the passphrase), like the desktop app.
async fn lock_cmd(dir: &Path, a: &Args, locked: bool) -> Result<()> {
    a.only(&[], 1)?;
    if !locked {
        unlock::unlock(dir, true)?;
    }
    let op = if locked { "lock" } else { "unlock" };
    client::Owner::open(dir)
        .await?
        .call(serde_json::json!({ "op": op }))
        .await?;
    if locked {
        println!(
            "Tabelion is locked: agents' calls are refused (and recorded) until `tabelion unlock`."
        );
    } else {
        println!("Tabelion is unlocked: agents are served within their grants.");
    }
    Ok(())
}

/// `tabelion stop`
async fn stop(dir: &Path, a: &Args) -> Result<()> {
    a.only(&[], 1)?;
    match client::Owner::if_running(dir).await? {
        Some(mut o) => {
            o.call(serde_json::json!({"op": "shutdown"})).await?;
            client::wait_stopped(dir).await?;
            println!("The Tabelion daemon stopped; its record is flushed.");
        }
        None => println!("The Tabelion daemon is not running."),
    }
    Ok(())
}

/// `tabelion destroy --confirm destroy` (SPEC-09 §8b.3): stop the daemon, remove this home's
/// Keychain unlock key and erase the home. The exact word is required, never a default.
async fn destroy(dir: &Path, a: &Args) -> Result<()> {
    a.only(&["confirm"], 1)?;
    if a.flag("confirm") != Some("destroy") {
        return Err(args::usage(
            "this erases every memory, grant and the record: run it with --confirm destroy",
        ));
    }
    let kf = key_file(dir)?;
    if let Some(mut o) = client::Owner::if_running(dir).await? {
        o.call(serde_json::json!({"op": "shutdown"})).await?;
        client::wait_stopped(dir).await?;
    }
    if keychain_enabled() {
        MacKeychainProvider::new(kf.vault_id()).remove()?;
    }
    anyhow::Context::with_context(std::fs::remove_dir_all(dir), || {
        format!("cannot erase {}", tilde(dir))
    })?;
    println!("Erased {} and its Keychain unlock key.", tilde(dir));
    Ok(())
}

/// `tabelion rule add|remove claude-code` (SPEC-09 §11, §8b.2): the instruction in the client's
/// rules file, between Tabelion's markers.
fn rule(a: &Args) -> Result<()> {
    a.only(&[], 3)?;
    let c = clients::Client::parse(a.need(2, "client: claude-code")?)?;
    let Some(path) = rules::rules_path(c)? else {
        bail!(
            "{} keeps its rules in its settings: paste the instruction into {}",
            c.name(),
            rules::where_to_paste(c)
        );
    };
    match a.arg(1) {
        Some("add") => {
            rules::write_rule(&path)?;
            println!("Instruction added to {}.", tilde(&path));
        }
        Some("remove") => {
            if rules::remove_rule(&path)? {
                println!("Instruction removed from {}.", tilde(&path));
            } else {
                println!("No Tabelion instruction in {}.", tilde(&path));
            }
        }
        _ => return Err(args::usage("use `tabelion rule add|remove claude-code`")),
    }
    Ok(())
}

async fn run(a: Args) -> Result<()> {
    let cmd = a.arg(0);
    if cmd.is_none() || cmd == Some("help") || a.has("help") {
        println!("{USAGE}");
        return Ok(());
    }
    let dir = a.dir()?;
    match (cmd, a.arg(1)) {
        (Some("init"), _) => init(&dir, &a).await,
        (Some("doctor"), _) => doctor::doctor(&dir, &a).await,
        (Some("list"), _) => memories::list(&dir, &a).await,
        (Some("show"), _) => memories::show(&dir, &a).await,
        (Some("remember"), _) => memories::remember(&dir, &a).await,
        (Some("forget"), _) => memories::forget(&dir, &a).await,
        (Some("agent"), Some("add")) => agents::agent_add(&dir, &a, false).await,
        (Some("agent"), Some("rekey")) => agents::agent_add(&dir, &a, true).await,
        (Some("agent"), Some("save")) => agents::agent_save(&dir, &a).await,
        (Some("agent"), _) => Err(usage(
            "use `tabelion agent add <name>`, `tabelion agent rekey <name>` or `tabelion agent save <name>`",
        )),
        (Some("agents"), _) => agents::agents(&dir, &a).await,
        (Some("me"), _) => me::me(&dir, &a).await,
        (Some("uninstall"), _) => agents::uninstall(&a),
        (Some("repoint"), _) => agents::repoint(&dir, &a),
        (Some("rule"), _) => rule(&a),
        (Some("destroy"), _) => destroy(&dir, &a).await,
        (Some("grant"), _) => agents::grant(&dir, &a).await,
        (Some("grants"), _) => agents::grants(&dir, &a).await,
        (Some("revoke"), _) => agents::revoke(&dir, &a).await,
        (Some("requests"), _) => agents::requests(&dir, &a).await,
        (Some("approve"), _) => agents::decide_cmd(&dir, &a, true).await,
        (Some("deny"), _) => agents::decide_cmd(&dir, &a, false).await,
        (Some("ledger"), Some("export")) => ledger_cmd::export(&dir, &a).await,
        (Some("ledger"), Some("verify")) => ledger_cmd::verify(&dir, &a).await,
        (Some("ledger"), Some("tail")) => ledger_cmd::tail(&dir, &a).await,
        (Some("ledger"), _) => Err(usage("use `tabelion ledger tail|export|verify`")),
        (Some("import"), _) => import_cmd::import(&dir, &a).await,
        (Some("review"), _) => review::review(&dir, &a).await,
        (Some("door"), _) => door(&dir, &a).await,
        (Some("serve"), _) => serve(&dir, &a).await,
        (Some("stop"), _) => stop(&dir, &a).await,
        (Some("lock"), _) => lock_cmd(&dir, &a, true).await,
        (Some("unlock"), _) => lock_cmd(&dir, &a, false).await,
        (Some("keychain"), _) => keychain(&dir, &a),
        (Some(other), _) => Err(usage(format!("unknown command {other:?}"))),
        (None, _) => Ok(()),
    }
}

#[tokio::main]
async fn main() {
    let result = match Args::parse(std::env::args().skip(1)) {
        Ok(a) => run(a).await,
        Err(e) => Err(e),
    };
    if let Err(e) = result {
        let usage_error = e.downcast_ref::<UsageError>().is_some();
        // One line: the error and its causes joined by ": " (no backtrace, no Debug dump).
        let line = format!("{e:#}").replace('\n', " ");
        if usage_error {
            eprintln!("{} {line}. Run `tabelion --help`.", ui::red_err("error:"));
            exit(2);
        }
        eprintln!("{} {line}", ui::red_err("error:"));
        exit(1);
    }
    unlock::forget_keys();
}

/// Exit, zeroizing any key this process cached first.
pub fn exit(code: i32) -> ! {
    unlock::forget_keys();
    std::process::exit(code)
}
