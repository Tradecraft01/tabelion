//! `list`, `show`, `remember`, `forget` (SPEC-06 §1).

use std::io::IsTerminal;
use std::path::Path;

use anyhow::{bail, Result};
use tabelion_core::projection::GrantStatus;
use tabelion_core::{Label, Memory, MemoryStatus};
use tabelion_door::DoorConfig;

use crate::args::{usage, Args};
use crate::client::Owner;
use crate::ui::{by_prefix, clean, dim, excerpt, green, now_ms, short, table, utc, yellow};
use crate::unlock::{config, open_vault, space};

fn labels_str(l: &[Label]) -> String {
    if l.is_empty() {
        "-".into()
    } else {
        l.iter().map(Label::as_str).collect::<Vec<_>>().join(",")
    }
}

/// Configured agent name for an agent id string, else a short id.
pub fn agent_name(cfg: &DoorConfig, id: &str) -> String {
    cfg.agents
        .iter()
        .find(|a| a.agent_id.to_string() == id)
        .map_or_else(|| format!("agent {}", short(&id)), |a| a.name.clone())
}

/// Where a memory came from, short: `manual`, `door:cursor`, `import:chatgpt` (the import's
/// conversation id is shown by `show`, not in tables).
pub fn display_source(cfg: &DoorConfig, m: &Memory) -> String {
    let p = &m.provenance;
    if p.source == "door" {
        format!("door:{}", agent_name(cfg, &p.actor))
    } else if let Some(rest) = p.source.strip_prefix("import:") {
        // v5: `import:<vendor>` or `import:<vendor>:<part>` (SPEC-05b, always with an
        // origin_ref); a v4 string carried `:<conversation id>` instead, never shown.
        let mut it = rest.split(':');
        let vendor = it.next().unwrap_or(rest);
        match (it.next(), p.origin_ref.is_some()) {
            (Some(part), true) if part.chars().all(|c| c.is_ascii_lowercase() || c == '_') => {
                format!("import:{}:{}", clean(vendor), clean(part))
            }
            _ => format!("import:{}", clean(vendor)),
        }
    } else {
        clean(&p.source)
    }
}

fn source(cfg: &DoorConfig, m: &Memory) -> String {
    display_source(cfg, m)
}

/// `tabelion list [--labels a,b] [--pending]`
pub async fn list(dir: &Path, a: &Args) -> Result<()> {
    a.only(&["labels", "pending"], 1)?;
    let want = a.labels_opt()?;
    let cfg = config(dir)?;
    let v = open_vault(dir).await?;
    let st = v
        .state(&space(&cfg, &v))
        .ok_or_else(|| anyhow::anyhow!("space not found"))?;
    let pending = a.has("pending");
    let mut ms: Vec<&Memory> = st
        .memories
        .values()
        .filter(|m| {
            if pending {
                m.status == MemoryStatus::Proposed
                    || (m.status == MemoryStatus::Accepted && m.forget_proposed.is_some())
            } else {
                m.status == MemoryStatus::Accepted
            }
        })
        .filter(|m| want.iter().all(|l| m.labels.contains(l)))
        .collect();
    ms.sort_by_key(|m| (m.proposed_at, m.id.to_string()));
    let waiting = st
        .memories
        .values()
        .filter(|m| {
            m.status == MemoryStatus::Proposed
                || (m.status == MemoryStatus::Accepted && m.forget_proposed.is_some())
        })
        .count();
    if ms.is_empty() {
        println!(
            "{}",
            match (pending, want.is_empty()) {
                (true, _) => "Nothing is waiting for your review.",
                (false, true) =>
                    "No memories yet. Add one: tabelion remember \"Prefers green tea\" --labels food",
                (false, false) => "No memories carry all of those labels.",
            }
        );
    } else {
        let rows: Vec<Vec<String>> = ms
            .iter()
            .map(|m| {
                let mut r = vec![short(&m.id), labels_str(&m.labels), source(&cfg, m)];
                if pending {
                    r.push(if m.status == MemoryStatus::Proposed {
                        "new".into()
                    } else {
                        "forget?".into()
                    });
                }
                r.push(excerpt(m.content.as_deref().unwrap_or(""), 60));
                r
            })
            .collect();
        if pending {
            table(&["ID", "LABELS", "SOURCE", "ASKS", "TEXT"], &rows);
        } else {
            table(&["ID", "LABELS", "SOURCE", "TEXT"], &rows);
        }
    }
    if pending && !ms.is_empty() {
        println!(
            "{}",
            dim("new = an agent proposed it; forget? = an agent asked to forget it (approve with `tabelion forget <id>`).")
        );
    } else if !pending && waiting > 0 {
        println!(
            "{}",
            yellow(&format!(
                "{waiting} waiting for your review: tabelion list --pending"
            ))
        );
    }
    Ok(())
}

/// `tabelion show <id>`
pub async fn show(dir: &Path, a: &Args) -> Result<()> {
    a.only(&[], 2)?;
    let prefix = a.need(1, "memory id (see `tabelion list`)")?;
    let cfg = config(dir)?;
    let v = open_vault(dir).await?;
    let st = v
        .state(&space(&cfg, &v))
        .ok_or_else(|| anyhow::anyhow!("space not found"))?;
    let m = by_prefix(st.memories.values(), |m| m.id.to_string(), prefix, "memory")?;
    let status = match (m.status, m.forget_proposed.is_some()) {
        (MemoryStatus::Accepted, false) => green("accepted"),
        (MemoryStatus::Accepted, true) => yellow("accepted, forget requested"),
        (MemoryStatus::Proposed, _) => yellow("proposed (waiting for review)"),
        (MemoryStatus::Forgotten, _) => dim("forgotten"),
        (MemoryStatus::Rejected, _) => dim("rejected at review"),
    };
    let p = &m.provenance;
    let kv = |k: &str, v: String| println!("{:<11} {v}", dim(k));
    kv("id", m.id.to_string());
    kv("status", status);
    kv("type", format!("{:?}", m.memory_type).to_lowercase());
    kv("labels", labels_str(&m.labels));
    kv(
        "text",
        m.content
            .as_deref()
            .map_or_else(|| dim("(destroyed)"), clean),
    );
    // A memories file has no per-fact time (ts 0): no date rather than 1970 (SPEC-09 §7b).
    let when = if p.ts > 0 {
        format!(" · {}", utc(p.ts))
    } else {
        String::new()
    };
    kv(
        "source",
        format!(
            "{} · derivation {}{when}",
            source(&cfg, m),
            clean(&p.derivation),
        ),
    );
    if let Some(r) = &p.origin_ref {
        kv("origin", clean(r));
    }
    if let Some(old) = &p.supersedes {
        kv(
            "replaces",
            format!("{} (accepted with other labels)", short(old)),
        );
    }
    if m.forget_reason == Some(tabelion_core::ForgetReason::Relabel) {
        kv("note", "replaced by a copy with other labels".into());
    }
    kv("confidence", format!("{:.2}", m.confidence));
    kv("added", utc(m.proposed_at));
    if let Some(t) = m.accepted_at {
        kv("accepted", utc(t));
    }
    if let Some(t) = m.forgotten_at {
        kv("forgotten", utc(t));
    }
    if m.status == MemoryStatus::Accepted {
        // Which live grants expose it (ADR-0009: all of its labels must be granted).
        let now = now_ms();
        let mut seen: Vec<String> = st
            .grants
            .values()
            .filter(|g| g.status == GrantStatus::Active && g.is_live(now))
            .filter(|g| !m.labels.is_empty() && m.labels.iter().all(|l| g.labels.contains(l)))
            .filter(|g| g.ops.read)
            .map(|g| {
                format!(
                    "{} (grant {})",
                    agent_name(&cfg, &g.agent_id.to_string()),
                    short(&g.id)
                )
            })
            .collect();
        seen.sort();
        kv(
            "readable by",
            if seen.is_empty() {
                "no agent".into()
            } else {
                seen.join(", ")
            },
        );
    }
    if let Some(f) = &m.forget_proposed {
        kv(
            "forget",
            format!(
                "requested by {} at {} — approve: tabelion forget {}",
                agent_name(&cfg, &f.by.to_string()),
                utc(f.at),
                short(&m.id)
            ),
        );
    }
    Ok(())
}

/// `tabelion remember <text> --labels a,b`
pub async fn remember(dir: &Path, a: &Args) -> Result<()> {
    a.only(&["labels"], 2)?;
    let text = a.need(1, "the text to remember, in quotes")?.to_owned();
    if text.trim().is_empty() {
        return Err(usage("the text is empty"));
    }
    let labels = a.labels()?;
    config(dir)?;
    let r = Owner::open(dir)
        .await?
        .call(serde_json::json!({"op": "remember", "content": text, "labels": labels}))
        .await?;
    let id = r["memory_id"].as_str().unwrap_or("").to_owned();
    println!("Memory {} added ({}).", short(&id), labels_str(&labels));
    Ok(())
}

/// `tabelion forget <id> [--yes]`: the owner forgets (crypto-shreds) a memory. Also approves
/// an agent's forget request.
pub async fn forget(dir: &Path, a: &Args) -> Result<()> {
    a.only(&["yes"], 2)?;
    let prefix = a.need(1, "memory id (see `tabelion list`)")?;
    let cfg = config(dir)?;
    let (id, preview) = {
        let v = open_vault(dir).await?;
        let st = v
            .state(&space(&cfg, &v))
            .ok_or_else(|| anyhow::anyhow!("space not found"))?;
        let live = st.memories.values().filter(|m| !m.status.is_gone());
        let m = by_prefix(live, |m| m.id.to_string(), prefix, "memory")?;
        (m.id, excerpt(m.content.as_deref().unwrap_or(""), 60))
    };
    if !a.has("yes") {
        if !std::io::stdin().is_terminal() {
            bail!("forgetting cannot be undone; add --yes to confirm");
        }
        eprint!(
            "Forget {} \"{preview}\"? This cannot be undone. [y/N] ",
            short(&id)
        );
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            println!("Kept.");
            return Ok(());
        }
    }
    Owner::open(dir)
        .await?
        .call(serde_json::json!({"op": "forget", "memory_id": id}))
        .await?;
    println!(
        "Forgotten {}: its key is destroyed, so no agent and no export can read it again.",
        short(&id)
    );
    Ok(())
}
