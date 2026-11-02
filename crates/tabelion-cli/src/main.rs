//! `tabelion` — owner CLI and the door launcher.
//!
//! The home directory (`--dir`, default `$TABELION_HOME` or `~/.tabelion`) holds `vault.db`
//! (SQLCipher), `keyfile.json` (wrapped master key) and `door.json` (agents; no secrets).
//! Unlocking: on macOS the master key comes from the Keychain (service `tabelion`, account =
//! vault id), stored by `tabelion init` / `tabelion keychain add`. `TABELION_PASSPHRASE` is a
//! fallback for Linux and CI and prints a warning; interactive commands also accept the
//! passphrase on stdin. `TABELION_NO_KEYCHAIN=1` disables the Keychain (tests, CI).

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use tabelion_core::keys::master::{unlock_with_passphrase, KeyFile};
use tabelion_core::keys::{KeyProvider, MacKeychainProvider};
use tabelion_core::{
    AgentId, Label, Limits, MasterKey, MemoryType, NewGrant, NewMemory, Ops, Provenance, Setup,
    SqliteStore, Vault,
};
use tabelion_door::{serve_stdio, Door, DoorConfig, DoorOptions};

const USAGE: &str = "usage:
  tabelion init                                   set up Tabelion here (prints the recovery code once)
  tabelion agent add <name>                       register an MCP client; prints its key once
  tabelion grant <agent> --labels a,b [--read] [--write] [--act] [--ttl SECS] [--rate N] [--count N]
  tabelion remember <text> --labels a,b           add an accepted memory as the owner
  tabelion ledger export [--format jsonl|cbor]    write the door ledger to stdout; pubkey to stderr
  tabelion door [--agent <name>]                  serve tabelion.v1 over stdio (agent key: TABELION_AGENT_KEY)
  tabelion keychain add|remove                    store / remove the master key in the macOS Keychain
options: --dir <path> (default $TABELION_HOME or ~/.tabelion)";

struct Args {
    pos: Vec<String>,
    flags: Vec<(String, Option<String>)>,
}

impl Args {
    fn parse(raw: impl Iterator<Item = String>) -> Self {
        let mut pos = Vec::new();
        let mut flags = Vec::new();
        let mut it = raw.peekable();
        while let Some(a) = it.next() {
            if let Some(name) = a.strip_prefix("--") {
                let takes_value = !matches!(name, "read" | "write" | "act");
                let value = if takes_value { it.next() } else { None };
                flags.push((name.to_owned(), value));
            } else {
                pos.push(a);
            }
        }
        Self { pos, flags }
    }

    fn flag(&self, name: &str) -> Option<&str> {
        self.flags
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| v.as_deref())
    }

    fn has(&self, name: &str) -> bool {
        self.flags.iter().any(|(n, _)| n == name)
    }

    fn dir(&self) -> Result<PathBuf> {
        if let Some(d) = self.flag("dir") {
            return Ok(PathBuf::from(d));
        }
        if let Ok(d) = std::env::var("TABELION_HOME") {
            return Ok(PathBuf::from(d));
        }
        let home = std::env::var("HOME").context("set --dir or TABELION_HOME")?;
        Ok(Path::new(&home).join(".tabelion"))
    }

    fn labels(&self) -> Result<Vec<Label>> {
        let raw = self.flag("labels").context("--labels a,b is required")?;
        raw.split(',')
            .map(|s| Label::new(s.trim()).map_err(|_| anyhow::anyhow!("invalid label {s:?}")))
            .collect()
    }

    fn num<T: std::str::FromStr>(&self, name: &str) -> Result<Option<T>> {
        self.flag(name)
            .map(|v| {
                v.parse()
                    .map_err(|_| anyhow::anyhow!("--{name} must be a number"))
            })
            .transpose()
    }
}

const ENV_WARNING: &str = "warning: using TABELION_PASSPHRASE (fallback for Linux/CI). \
On macOS run `tabelion keychain add` and remove the variable.";

fn keychain_enabled() -> bool {
    cfg!(target_os = "macos") && std::env::var_os("TABELION_NO_KEYCHAIN").is_none()
}

fn env_passphrase() -> Option<String> {
    let p = std::env::var("TABELION_PASSPHRASE").ok()?;
    tracing::warn!("TABELION_PASSPHRASE fallback used");
    eprintln!("{ENV_WARNING}");
    Some(p)
}

/// Passphrase from the env fallback, else the first line of stdin.
fn passphrase() -> Result<String> {
    if let Some(p) = env_passphrase() {
        return Ok(p);
    }
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    let p = line.trim_end_matches(['\n', '\r']).to_owned();
    if p.is_empty() {
        bail!("passphrase required (TABELION_PASSPHRASE or stdin)");
    }
    Ok(p)
}

fn key_file(dir: &Path) -> Result<KeyFile> {
    let kf = std::fs::read_to_string(dir.join("keyfile.json"))
        .context("Tabelion is not set up here; run `tabelion init`")?;
    KeyFile::from_json(&kf).map_err(|e| anyhow::anyhow!("key file: {e}"))
}

fn with_passphrase(kf: &KeyFile, p: &str) -> Result<MasterKey> {
    unlock_with_passphrase(p.as_bytes(), kf).map_err(|e| anyhow::anyhow!("unlock: {e}"))
}

/// Keychain first (macOS); then the `TABELION_PASSPHRASE` fallback; then, for interactive
/// commands only, stdin (the door's stdin is the MCP channel).
fn unlock(dir: &Path, interactive: bool) -> Result<MasterKey> {
    let kf = key_file(dir)?;
    if keychain_enabled() {
        match MacKeychainProvider::new(kf.vault_id()).master_key() {
            Ok(k) if k.verifier()? == kf.verifier => return Ok(k),
            Ok(_) => bail!("the Keychain item does not match this Tabelion home"),
            Err(e) => tracing::info!(error = %e, "no usable keychain item"),
        }
    }
    if let Some(p) = env_passphrase() {
        return with_passphrase(&kf, &p);
    }
    if interactive {
        return with_passphrase(&kf, &passphrase()?);
    }
    bail!(
        "cannot unlock: no key in the macOS Keychain (run `tabelion keychain add`); \
         on Linux/CI set TABELION_PASSPHRASE"
    )
}

async fn open_vault(dir: &Path) -> Result<Vault<SqliteStore>> {
    open_vault_with(dir, true).await
}

async fn open_vault_with(dir: &Path, interactive: bool) -> Result<Vault<SqliteStore>> {
    let mk = unlock(dir, interactive)?;
    let store = SqliteStore::open_with_master(dir.join("vault.db"), &mk)?;
    Ok(Vault::open(store, &mk).await?)
}

fn config(dir: &Path) -> Result<DoorConfig> {
    Ok(DoorConfig::load(&dir.join("door.json"))?)
}

async fn init(dir: &Path) -> Result<()> {
    if dir.join("keyfile.json").exists() {
        bail!("{} is already set up", dir.display());
    }
    std::fs::create_dir_all(dir)?;
    let setup = Setup::with_passphrase(passphrase()?.as_bytes())?;
    let store = SqliteStore::open_with_master(dir.join("vault.db"), &setup.master_key)?;
    Vault::init(store, &setup).await?;
    std::fs::write(dir.join("keyfile.json"), setup.key_file.to_json()?)?;
    DoorConfig::default().save(&dir.join("door.json"))?;
    println!("Tabelion is set up in {}.", dir.display());
    if keychain_enabled() {
        match MacKeychainProvider::new(setup.key_file.vault_id()).store(&setup.master_key) {
            Ok(()) => println!(
                "Key stored in the macOS Keychain (service \"tabelion\", account {}).",
                setup.key_file.vault_id()
            ),
            Err(e) => eprintln!(
                "warning: could not store the key in the Keychain ({e}); run `tabelion keychain add`"
            ),
        }
    }
    println!("Recovery code (write it down; it is shown only once):");
    println!("  {}", setup.recovery_code.words().as_str());
    Ok(())
}

fn agent_add(dir: &Path, name: &str) -> Result<()> {
    let mut cfg = config(dir)?;
    let (entry, key) = cfg.add_agent(name)?;
    cfg.save(&dir.join("door.json"))?;
    let exe = std::env::current_exe()?.display().to_string();
    let snippet = serde_json::json!({
        "mcpServers": {
            "tabelion": {
                "command": exe,
                "args": ["door", "--dir", dir.display().to_string(), "--agent", entry.name],
                "env": {"TABELION_AGENT_KEY": key}
            }
        }
    });
    println!("Agent {name} = {}", entry.agent_id);
    println!("Key (shown once): {key}");
    println!("MCP client config (Claude Desktop / Cursor):");
    println!("{}", serde_json::to_string_pretty(&snippet)?);
    if !cfg!(target_os = "macos") {
        println!("(Linux/CI: the door also needs TABELION_PASSPHRASE in its environment.)");
    }
    Ok(())
}

fn keychain(dir: &Path, action: Option<&str>) -> Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("the Keychain is macOS only; use TABELION_PASSPHRASE");
    }
    let kf = key_file(dir)?;
    let provider = MacKeychainProvider::new(kf.vault_id());
    match action {
        Some("add") => {
            let mk = with_passphrase(&kf, &passphrase()?)?;
            provider.store(&mk)?;
            println!(
                "Key stored in the macOS Keychain (account {}).",
                kf.vault_id()
            );
        }
        Some("remove") => {
            let existed = provider.remove()?;
            println!(
                "{}",
                if existed {
                    "Key removed from the Keychain."
                } else {
                    "No key in the Keychain."
                }
            );
        }
        _ => bail!("usage: tabelion keychain add|remove"),
    }
    Ok(())
}

async fn grant(dir: &Path, a: &Args) -> Result<()> {
    let name = a.pos.get(1).context(USAGE)?;
    let cfg = config(dir)?;
    let agent: AgentId = cfg
        .agents
        .iter()
        .find(|e| &e.name == name)
        .map(|e| e.agent_id)
        .with_context(|| format!("unknown agent {name:?}"))?;
    let ops = Ops {
        read: a.has("read"),
        write: a.has("write"),
        act: a.has("act"),
    };
    if !(ops.read || ops.write || ops.act) {
        bail!("give at least one of --read --write --act");
    }
    let mut v = open_vault(dir).await?;
    let space = cfg.space.unwrap_or_else(|| v.personal_space());
    let owner = v.owner();
    let id = v
        .issue_grant(
            &space,
            NewGrant {
                agent_id: agent,
                labels: a.labels()?,
                ops,
                ttl_secs: a.num("ttl")?.unwrap_or(30 * 86_400),
                limits: Limits {
                    rate_per_min: a.num("rate")?,
                    budget: None,
                    count: a.num("count")?,
                },
                issued_by: owner,
            },
        )
        .await?;
    println!("Grant {id} issued to {name}.");
    Ok(())
}

async fn remember(dir: &Path, a: &Args) -> Result<()> {
    let text = a.pos.get(1).context(USAGE)?;
    let cfg = config(dir)?;
    let mut v = open_vault(dir).await?;
    let space = cfg.space.unwrap_or_else(|| v.personal_space());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    let id = v
        .propose_memory(
            &space,
            NewMemory {
                memory_type: MemoryType::Fact,
                content: text.clone(),
                labels: a.labels()?,
                provenance: Provenance {
                    source: "manual".into(),
                    actor: v.owner().to_string(),
                    ts: now,
                    derivation: "verbatim".into(),
                },
                confidence: 1.0,
            },
        )
        .await?;
    v.accept_memory(&space, id).await?;
    println!("Memory {id} added.");
    Ok(())
}

async fn ledger_export(dir: &Path, a: &Args) -> Result<()> {
    let cfg = config(dir)?;
    let v = open_vault(dir).await?;
    let space = cfg.space.unwrap_or_else(|| v.personal_space());
    let pk = tabelion_ledger::Signer::public_key(v.signer());
    let chain = tabelion_door::load_chain(v.store(), &space, &[pk])
        .await?
        .context("no ledger yet: the door has not run")?;
    eprintln!("pubkey {}", tabelion_ledger::hex::encode(&pk));
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    match a.flag("format").unwrap_or("jsonl") {
        "jsonl" => out.write_all(tabelion_ledger::to_jsonl(chain.entries()).as_bytes())?,
        "cbor" => out.write_all(&tabelion_ledger::encode_chain(chain.entries()))?,
        f => bail!("unknown format {f:?}"),
    }
    Ok(())
}

async fn door(dir: &Path, a: &Args) -> Result<()> {
    let cfg = config(dir)?;
    let key = std::env::var("TABELION_AGENT_KEY").ok();
    let identity = cfg.identify(a.flag("agent"), key.as_deref());
    let v = open_vault_with(dir, false).await?;
    let door = Door::open(
        v,
        DoorOptions {
            space: cfg.space,
            ..DoorOptions::default()
        },
    )
    .await?;
    serve_stdio(Arc::clone(&door), identity).await?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let a = Args::parse(std::env::args().skip(1));
    let dir = a.dir()?;
    match (
        a.pos.first().map(String::as_str),
        a.pos.get(1).map(String::as_str),
    ) {
        (Some("init"), _) => init(&dir).await,
        (Some("agent"), Some("add")) => agent_add(&dir, a.pos.get(2).context(USAGE)?),
        (Some("grant"), _) => grant(&dir, &a).await,
        (Some("remember"), _) => remember(&dir, &a).await,
        (Some("ledger"), Some("export")) => ledger_export(&dir, &a).await,
        (Some("door"), _) => door(&dir, &a).await,
        (Some("keychain"), action) => keychain(&dir, action),
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
}
