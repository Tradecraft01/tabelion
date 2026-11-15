//! `agents`, `agent add|rekey`, `uninstall`, `grant`, `grants`, `revoke`, `requests`,
//! `approve`, `deny` (SPEC-06 §1–2).

use std::path::Path;

use anyhow::{bail, Context, Result};
use serde_json::json;
use tabelion_core::projection::GrantStatus;
use tabelion_core::{AgentId, Grant, Label, Limits, Ops, SqliteStore, Vault};
use tabelion_door::ipc::RequestMsg;
use tabelion_door::requests::decided;
use tabelion_door::{DecidedRequest, DoorConfig, NS_LEDGER};

use crate::args::{tilde, usage, Args};
use crate::client::Owner;
use std::io::IsTerminal as _;

use crate::clients::{self, Client, Repointed, Uninstalled};
use crate::memories::agent_name;
use crate::ui::{by_prefix, clean, dim, excerpt, green, now_ms, short, span, table, utc, yellow};
use crate::unlock::{config, open_vault, save_config, space};

fn labels_str(l: &[Label]) -> String {
    l.iter().map(Label::as_str).collect::<Vec<_>>().join(",")
}

/// `read,write,act` subset.
pub fn ops_str(o: &Ops) -> String {
    let mut v = Vec::new();
    if o.read {
        v.push("read");
    }
    if o.write {
        v.push("write");
    }
    if o.act {
        v.push("act");
    }
    v.join(",")
}

fn agent_by_name(cfg: &DoorConfig, name: &str) -> Result<AgentId> {
    cfg.agents
        .iter()
        .find(|e| e.name == name)
        .map(|e| e.agent_id)
        .with_context(|| format!("unknown agent {name:?}; see `tabelion agents`"))
}

fn exe() -> Result<std::path::PathBuf> {
    let e = std::env::current_exe().context("cannot find the tabelion binary")?;
    Ok(e.canonicalize().unwrap_or(e))
}

fn grant_state(g: &Grant, now: i64) -> String {
    match g.status {
        GrantStatus::Revoked => "revoked".into(),
        GrantStatus::Active if g.is_live(now) => {
            format!("{} left", span((g.expires_at - now) / 1000))
        }
        GrantStatus::Active => "expired".into(),
    }
}

async fn usage_count(v: &Vault<SqliteStore>, g: &Grant) -> Result<String> {
    use tabelion_core::KeyStore;
    let used = v
        .store()
        .kv_get(NS_LEDGER, &format!("usage/{}", g.id))
        .await?
        .and_then(|b| <[u8; 8]>::try_from(b.as_slice()).ok())
        .map_or(0, u64::from_be_bytes);
    Ok(match g.limits.count {
        Some(c) => format!("{used}/{c}"),
        None => used.to_string(),
    })
}

/// The save grant (ADR-0022 §1): write only, the canonical vocabulary, 10 years, 6 a minute.
pub const SAVE_TTL_SECS: u64 = 10 * 365 * 86_400;
/// Saves a minute under the save grant.
pub const SAVE_RATE_PER_MIN: u32 = 6;

/// The question asked once when an agent is connected (SPEC-09 §7).
pub fn save_question(name: &str) -> String {
    format!(
        "Let {name} save what it learns about you. Saved facts stay locked until you allow reading."
    )
}

/// Issue the save grant to `name` (an owner decision, recorded like any grant).
pub async fn issue_save_grant(dir: &Path, name: &str) -> Result<String> {
    let cfg = config(dir)?;
    let agent = agent_by_name(&cfg, name)?;
    let r = Owner::open(dir)
        .await?
        .call(json!({
            "op": "grant", "agent_id": agent, "labels": tabelion_core::vocabulary::CANONICAL,
            "ops": {"read": false, "write": true, "act": false},
            "ttl_secs": SAVE_TTL_SECS,
            "limits": {"rate_per_min": SAVE_RATE_PER_MIN, "budget": null, "count": null},
        }))
        .await?;
    Ok(r["grant_id"].as_str().unwrap_or("").to_owned())
}

/// `tabelion agent add <name> [--install CLIENT | --print] [--save | --no-save]` and
/// `agent rekey <name> …`. On a terminal, adding an agent asks the save question once
/// (SPEC-09 §7); `--save` / `--no-save` answer it; without a terminal and without a flag the
/// agent cannot save.
pub async fn agent_add(dir: &Path, a: &Args, rekey: bool) -> Result<()> {
    a.only(
        &["install", "print", "save", "no-save", "rule", "no-rule"],
        3,
    )?;
    if a.has("save") && a.has("no-save") {
        return Err(usage("use either --save or --no-save"));
    }
    let name = a.need(2, "agent name, e.g. claude-desktop")?;
    let client = a.flag("install").map(Client::parse).transpose()?;
    if client.is_some() && a.has("print") {
        return Err(usage("use either --install or --print"));
    }
    let mut cfg = config(dir)?;
    let (entry, key) = if rekey {
        cfg.rekey_agent(name)?
    } else {
        if cfg.agents.iter().any(|e| e.name == name) {
            bail!(
                "agent {name:?} already exists; to connect it to a client again run \
                 `tabelion agent rekey {name} --install <client>`"
            );
        }
        cfg.add_agent(name)?
    };
    // The client launches a signed binary when one is installed (Keychain trust survives).
    let bin = crate::signature::door_binary(&exe()?);
    let mcp = clients::entry(bin.path(), dir, &entry.name, &key);
    let verb = if rekey { "has a new key" } else { "registered" };
    match client {
        Some(c) => {
            let done = clients::install(c, &mcp)?;
            save_config(dir, &cfg)?;
            println!("Agent {name} {verb}.");
            println!(
                "{} {}: mcpServers.tabelion {} in {}.",
                green("Installed into"),
                c.name(),
                if done.replaced { "replaced" } else { "added" },
                tilde(&done.path)
            );
            if let Some(b) = &done.backup {
                println!("Backup of the previous file: {}", tilde(b));
            }
            println!(
                "The agent key was written there and is not shown. Quit and reopen {} to connect.",
                c.name()
            );
            door_binary_note(&bin);
        }
        None => {
            save_config(dir, &cfg)?;
            if !a.has("print") {
                println!("Agent {name} {verb}.");
            }
            println!(
                "Agent key for {name} (connects this one client; it is not your recovery code). Shown once:"
            );
            println!("  {key}");
            println!("MCP client config entry:");
            println!("{}", clients::print_entry(&mcp)?);
            if !a.has("print") {
                println!(
                    "{}",
                    dim(&format!("Tip: `tabelion agent rekey {name} --install claude-desktop` (or cursor) writes this for you."))
                );
            }
        }
    }
    if rekey {
        println!("The previous key no longer works; grants are unchanged.");
    } else {
        let save = if a.has("save") {
            true
        } else if a.has("no-save") || a.has("print") || !std::io::stdin().is_terminal() {
            false
        } else {
            println!("{} [y/N]", save_question(name));
            crate::keys::confirm(crate::keys::stdin_input().as_mut())?
        };
        if save {
            let id = issue_save_grant(dir, name).await?;
            println!(
                "{name} may save what it learns about you (grant {}); saved facts stay locked until you allow reading.",
                short(&id)
            );
        } else if !a.has("print") {
            println!(
                "{}",
                dim(&format!(
                    "{name} cannot save facts. Allow it later: tabelion agent save {name}"
                ))
            );
        }
        if !a.has("print") {
            println!(
                "{}",
                dim(&format!(
                    "It can read nothing yet. Grant access, e.g.: tabelion grant {name} --labels food --read"
                ))
            );
        }
    }
    if !a.has("print") {
        setup_instruction(client, a)?;
    }
    if !cfg!(target_os = "macos") {
        println!("(Linux/CI: the door also needs TABELION_PASSPHRASE in its environment.)");
    }
    Ok(())
}

/// The setup instruction (SPEC-09 §11): shown with where to paste it (copied on a Mac
/// terminal); for Claude Code, written into `~/.claude/CLAUDE.md` with the owner's consent
/// (`--rule` / `--no-rule` answer it; off a terminal, nothing is written).
fn setup_instruction(client: Option<Client>, a: &Args) -> Result<()> {
    use crate::rules::{copy, rules_path, where_to_paste, write_rule, SETUP_TEXT};
    let tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    println!();
    println!("So it asks Tabelion first, give it this instruction:");
    println!("  {SETUP_TEXT}");
    if let Some(path) = client.map(rules_path).transpose()?.flatten() {
        let yes = if a.has("rule") {
            true
        } else if a.has("no-rule") || !tty {
            false
        } else {
            println!(
                "Add it to {} (between Tabelion markers)? [y/N]",
                tilde(&path)
            );
            crate::keys::confirm(crate::keys::stdin_input().as_mut())?
        };
        if yes {
            if write_rule(&path)? {
                println!(
                    "{} {} (`tabelion uninstall claude-code` removes it).",
                    green("Added to"),
                    tilde(&path)
                );
            } else {
                println!("Already in {}.", tilde(&path));
            }
        } else {
            println!(
                "{}",
                dim(&format!(
                    "Not written. To add it later: tabelion agent rekey <name> --install claude-code --rule, or paste it into {}.",
                    tilde(&path)
                ))
            );
        }
        return Ok(());
    }
    let c = client.unwrap_or(Client::ClaudeDesktop);
    let copied = tty && copy(SETUP_TEXT);
    println!(
        "Paste it into {}{}.",
        where_to_paste(c),
        if copied {
            " (it is on your clipboard)"
        } else {
            ""
        }
    );
    Ok(())
}

/// `tabelion agent save <name>`: the save question answered yes after connecting.
pub async fn agent_save(dir: &Path, a: &Args) -> Result<()> {
    a.only(&[], 3)?;
    let name = a.need(2, "agent name (see `tabelion agents`)")?;
    let id = issue_save_grant(dir, name).await?;
    println!(
        "{name} may save what it learns about you (grant {}); saved facts stay locked until you allow reading.",
        short(&id)
    );
    Ok(())
}

/// Say which binary the client will launch when it isn't simply this signed one.
fn door_binary_note(bin: &crate::signature::DoorBinary) {
    use crate::signature::DoorBinary;
    match bin {
        DoorBinary::ThisSigned(_) => {}
        DoorBinary::Signed { path, instead_of } => println!(
            "{}",
            dim(&format!(
                "It launches the app's {} instead of this {}, so the door always matches the app and keeps Keychain trust across updates.",
                tilde(path),
                tilde(instead_of)
            ))
        ),
        DoorBinary::ThisUnsigned(path, sig) if sig.is_unstable() => println!(
            "{} {} is {}: macOS will ask for Keychain access again after every rebuild. \
             Install a signed CLI (scripts/install-cli.sh, or Tabelion.app) and run this again.",
            yellow("note:"),
            tilde(path),
            sig.describe()
        ),
        DoorBinary::ThisUnsigned(..) => {}
    }
}

/// `tabelion repoint [--json]`: every client entry for this home launches the door binary
/// `--install` would write (the installed app's CLI). Only `command` changes; the agent key and
/// args stay. The app runs this at every start, so a moved app or a config written by a
/// `cargo install`ed CLI heals itself.
pub fn repoint(dir: &Path, a: &Args) -> Result<()> {
    a.only(&["json"], 1)?;
    let bin = crate::signature::door_binary(&exe()?);
    let mut changed = Vec::new();
    let mut failed = Vec::new();
    for c in Client::ALL {
        match clients::repoint(c, bin.path(), dir) {
            Ok(Repointed::Changed { from }) => changed.push((c, from)),
            Ok(Repointed::Already | Repointed::NotOurs) => {}
            Err(e) => failed.push((c, format!("{e:#}"))),
        }
    }
    if a.has("json") {
        println!(
            "{}",
            json!({
                "door": bin.path().display().to_string(),
                "changed": changed.iter().map(|(c, from)| json!({"client": c.flag(), "from": from})).collect::<Vec<_>>(),
                "failed": failed.iter().map(|(c, e)| json!({"client": c.flag(), "error": e})).collect::<Vec<_>>(),
            })
        );
    } else {
        for (c, from) in &changed {
            println!(
                "{}: now launches {} (was {}). Quit and reopen it to use it.",
                c.name(),
                tilde(bin.path()),
                from.as_deref()
                    .map(|f| tilde(Path::new(f)))
                    .unwrap_or_else(|| "none".into())
            );
        }
        for (c, e) in &failed {
            println!("{}: {e}", c.name());
        }
        if changed.is_empty() && failed.is_empty() {
            println!(
                "Every connected app already launches {}.",
                tilde(bin.path())
            );
        }
    }
    Ok(())
}

/// `tabelion uninstall <client>`
pub fn uninstall(a: &Args) -> Result<()> {
    a.only(&[], 2)?;
    let c = Client::parse(a.need(1, "client: claude-desktop, cursor or claude-code")?)?;
    let path = c.config_path()?;
    if let Some(rules) = crate::rules::rules_path(c)? {
        if crate::rules::remove_rule(&rules)? {
            println!("Removed Tabelion's instruction from {}.", tilde(&rules));
        }
    }
    match clients::uninstall(c)? {
        Uninstalled::NotInstalled => println!("Tabelion is not installed in {}.", c.name()),
        Uninstalled::RestoredBackup(b) => println!(
            "Removed from {}: {} restored from {}.",
            c.name(),
            tilde(&path),
            tilde(&b)
        ),
        Uninstalled::Removed => println!(
            "Removed mcpServers.tabelion from {}; everything else kept.",
            tilde(&path)
        ),
        Uninstalled::Deleted => println!(
            "Removed {} (it only held the Tabelion entry).",
            tilde(&path)
        ),
    }
    println!("Quit and reopen {} to apply.", c.name());
    Ok(())
}

/// `tabelion agents`
pub async fn agents(dir: &Path, a: &Args) -> Result<()> {
    a.only(&[], 1)?;
    let cfg = config(dir)?;
    if cfg.agents.is_empty() {
        println!(
            "No agents yet. Add one: tabelion agent add claude-desktop --install claude-desktop"
        );
        return Ok(());
    }
    let v = open_vault(dir).await?;
    let st = v
        .state(&space(&cfg, &v))
        .ok_or_else(|| anyhow::anyhow!("space not found"))?;
    let now = now_ms();
    let installed: Vec<(Client, String)> = Client::ALL
        .iter()
        .filter_map(|c| {
            clients::inspect(*c)
                .ok()
                .flatten()
                .and_then(|f| f.agent)
                .map(|n| (*c, n))
        })
        .collect();
    let mut rows = Vec::new();
    for e in &cfg.agents {
        let mut live: Vec<&Grant> = st
            .grants
            .values()
            .filter(|g| g.agent_id == e.agent_id && g.status == GrantStatus::Active)
            .filter(|g| g.is_live(now))
            .collect();
        live.sort_by_key(|g| g.expires_at);
        let grants = if live.is_empty() {
            "none".to_owned()
        } else {
            live.iter()
                .map(|g| {
                    format!(
                        "{} {} ({})",
                        ops_str(&g.ops),
                        labels_str(&g.labels),
                        grant_state(g, now)
                    )
                })
                .collect::<Vec<_>>()
                .join("; ")
        };
        let clients: Vec<&str> = installed
            .iter()
            .filter(|(_, n)| *n == e.name)
            .map(|(c, _)| c.name())
            .collect();
        rows.push(vec![
            e.name.clone(),
            e.created_at.map_or_else(|| "-".into(), utc),
            if clients.is_empty() {
                "-".into()
            } else {
                clients.join(", ")
            },
            grants,
        ]);
    }
    table(&["AGENT", "CREATED", "CLIENT", "LIVE GRANTS"], &rows);
    Ok(())
}

/// `tabelion grant <agent> --labels a,b [--read] [--write] [--act] [--ttl S] [--rate N] [--count N]`
pub async fn grant(dir: &Path, a: &Args) -> Result<()> {
    a.only(
        &["labels", "read", "write", "act", "ttl", "rate", "count"],
        2,
    )?;
    let name = a.need(1, "agent name (see `tabelion agents`)")?;
    let ops = Ops {
        read: a.has("read"),
        write: a.has("write"),
        act: a.has("act"),
    };
    if !(ops.read || ops.write || ops.act) {
        return Err(usage("give at least one of --read --write --act"));
    }
    let labels = a.labels()?;
    let ttl: u64 = a.num::<u64>("ttl")?.unwrap_or(30 * 86_400);
    let limits = Limits {
        rate_per_min: a.num("rate")?,
        budget: None,
        count: a.num("count")?,
    };
    let cfg = config(dir)?;
    let agent = agent_by_name(&cfg, name)?;
    let r = Owner::open(dir)
        .await?
        .call(
            json!({"op": "grant", "agent_id": agent, "labels": labels, "ops": ops,
                     "ttl_secs": ttl, "limits": limits}),
        )
        .await?;
    let id = r["grant_id"].as_str().unwrap_or("").to_owned();
    println!(
        "Grant {}: {name} may {} memories labelled {} for {}.",
        short(&id),
        ops_str(&ops),
        labels_str(&labels),
        span(i64::try_from(ttl).unwrap_or(i64::MAX))
    );
    Ok(())
}

/// `tabelion grants [--agent NAME] [--all]`
pub async fn grants(dir: &Path, a: &Args) -> Result<()> {
    a.only(&["agent", "all"], 1)?;
    let cfg = config(dir)?;
    let only = a
        .flag("agent")
        .map(|n| agent_by_name(&cfg, n))
        .transpose()?;
    let v = open_vault(dir).await?;
    let st = v
        .state(&space(&cfg, &v))
        .ok_or_else(|| anyhow::anyhow!("space not found"))?;
    let now = now_ms();
    let mut gs: Vec<&Grant> = st
        .grants
        .values()
        .filter(|g| only.is_none_or(|id| g.agent_id == id))
        .filter(|g| a.has("all") || (g.status == GrantStatus::Active && g.is_live(now)))
        .collect();
    gs.sort_by_key(|g| g.issued_at);
    if gs.is_empty() {
        println!(
            "No {}grants{}.",
            if a.has("all") { "" } else { "live " },
            if a.has("all") {
                ""
            } else {
                " (--all shows expired and revoked)"
            }
        );
        return Ok(());
    }
    let mut rows = Vec::new();
    for g in gs {
        rows.push(vec![
            short(&g.id),
            agent_name(&cfg, &g.agent_id.to_string()),
            ops_str(&g.ops),
            labels_str(&g.labels),
            grant_state(g, now),
            usage_count(&v, g).await?,
        ]);
    }
    table(&["ID", "AGENT", "OPS", "LABELS", "STATE", "CALLS"], &rows);
    Ok(())
}

/// `tabelion revoke <grant-id>`
pub async fn revoke(dir: &Path, a: &Args) -> Result<()> {
    a.only(&[], 2)?;
    let prefix = a.need(1, "grant id (see `tabelion grants`)")?;
    let cfg = config(dir)?;
    let (id, who) = {
        let v = open_vault(dir).await?;
        let st = v
            .state(&space(&cfg, &v))
            .ok_or_else(|| anyhow::anyhow!("space not found"))?;
        let active = st
            .grants
            .values()
            .filter(|g| g.status == GrantStatus::Active);
        let g = by_prefix(active, |g| g.id.to_string(), prefix, "active grant")?;
        (g.id, agent_name(&cfg, &g.agent_id.to_string()))
    };
    Owner::open(dir)
        .await?
        .call(json!({"op": "revoke", "grant_id": id}))
        .await?;
    println!(
        "Grant {} revoked; {who} loses it on its next call.",
        short(&id)
    );
    Ok(())
}

/// `tabelion requests [--all]`
pub async fn requests(dir: &Path, a: &Args) -> Result<()> {
    a.only(&["all"], 1)?;
    let cfg = config(dir)?;
    let v = open_vault(dir).await?;
    let sp = space(&cfg, &v);
    let now = now_ms();
    // Requests past their own TTL are no longer waiting (SPEC-07.2 §4).
    let p = tabelion_door::requests::pending_live(&v, &sp, now).await?;
    if p.is_empty() {
        println!("No grant requests waiting.");
    } else {
        let rows: Vec<Vec<String>> = p
            .iter()
            .map(|r| {
                vec![
                    short(&r.request_id),
                    r.agent_name.as_deref().map_or_else(|| "?".into(), clean),
                    ops_str(&r.ops),
                    labels_str(&r.labels),
                    span(i64::try_from(r.ttl_secs).unwrap_or(i64::MAX)),
                    format!("{} ago", span((now - r.at) / 1000)),
                    r.reason
                        .as_deref()
                        .map_or_else(|| "-".into(), |s| format!("\"{}\"", excerpt(s, 50))),
                ]
            })
            .collect();
        table(
            &[
                "ID",
                "AGENT",
                "OPS",
                "LABELS",
                "FOR",
                "ASKED",
                "REASON (from the agent)",
            ],
            &rows,
        );
        println!(
            "{}",
            dim("Decide: tabelion approve <id> [--ttl SECS]  ·  tabelion deny <id>")
        );
    }
    if a.has("all") {
        let d = decided(&v, &sp).await?;
        if !d.is_empty() {
            println!();
            let rows: Vec<Vec<String>> = d
                .iter()
                .take(20)
                .map(|r| {
                    vec![
                        short(&r.request.request_id),
                        r.request
                            .agent_name
                            .as_deref()
                            .map_or_else(|| "?".into(), clean),
                        if r.approved {
                            green("approved")
                        } else {
                            yellow("denied")
                        },
                        ops_str(&r.request.ops),
                        labels_str(&r.request.labels),
                        utc(r.decided_at),
                    ]
                })
                .collect();
            table(
                &["ID", "AGENT", "DECISION", "OPS", "LABELS", "DECIDED"],
                &rows,
            );
        }
    }
    Ok(())
}

/// `tabelion approve <id> [--ttl SECS] [--labels a,b]` / `tabelion deny <id>`
pub async fn decide_cmd(dir: &Path, a: &Args, approve: bool) -> Result<()> {
    a.only(
        if approve {
            &["ttl", "labels", "once"]
        } else {
            &[]
        },
        2,
    )?;
    if a.has("once") && a.has("ttl") {
        return Err(crate::args::usage(
            "--once lasts for the client's session (at most an hour); it takes no --ttl",
        ));
    }
    let prefix = a.need(1, "request id (see `tabelion requests`)")?;
    let ttl: Option<u64> = a.num("ttl")?;
    let labels = a.flag("labels").map(|_| a.labels()).transpose()?;
    let mut o = Owner::open(dir).await?;
    let p: Vec<RequestMsg> =
        serde_json::from_value(o.call(json!({"op": "pending"})).await?["requests"].take())?;
    let r = by_prefix(&p, |r| r.request_id.to_string(), prefix, "pending request")?;
    let op = if approve && a.has("once") {
        json!({"op": "decide", "request_id": r.request_id,
               "decision": {"allow_once": {"labels": labels}}})
    } else if approve {
        json!({"op": "approve", "request_id": r.request_id, "ttl_secs": ttl, "labels": labels})
    } else {
        json!({"op": "deny", "request_id": r.request_id})
    };
    let d: DecidedRequest = serde_json::from_value(o.call(op).await?)?;
    let who = clean(&r.agent);
    match d.grant_id {
        Some(g) if d.scope == tabelion_core::GrantScope::Session => println!(
            "Approved once. Grant {}: {who} may {} memories labelled {} until it disconnects (at most {}). It can retry now.",
            short(&g),
            ops_str(&d.request.ops),
            labels_str(d.labels.as_deref().unwrap_or(&d.request.labels)),
            span(i64::try_from(d.ttl_secs.unwrap_or(0)).unwrap_or(i64::MAX))
        ),
        Some(g) => println!(
            "Approved. Grant {}: {who} may {} memories labelled {} for {}. It can retry now.",
            short(&g),
            ops_str(&d.request.ops),
            labels_str(d.labels.as_deref().unwrap_or(&d.request.labels)),
            span(i64::try_from(d.ttl_secs.unwrap_or(0)).unwrap_or(i64::MAX))
        ),
        None => println!("Denied. Nothing was shared with {who}."),
    }
    Ok(())
}
