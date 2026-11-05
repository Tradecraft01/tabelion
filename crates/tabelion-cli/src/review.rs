//! `import` and `review` (SPEC-05): an export becomes proposals; the owner accepts or rejects
//! them. Parsing and extraction run here (no plaintext leaves the device; nothing is
//! written by this process). Proposals go to the daemon, the single writer.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::json;
use tabelion_core::import::{
    self, extract, extract_memories, is_near_duplicate, normalize, Candidate, KeywordLabeler,
    Source,
};
use tabelion_core::{Label, Memory, MemoryStatus};
use tabelion_door::ImportItem;

use crate::args::{tilde, usage, Args};
use crate::client::Owner;
use crate::memories::display_source;
use crate::ui::{by_prefix, dim, excerpt, short, table, yellow};
use crate::unlock::{config, open_vault, space};

/// Candidates per daemon call.
const BATCH: usize = 500;

fn labels_str(l: &[Label]) -> String {
    if l.is_empty() {
        "-".into()
    } else {
        l.iter().map(Label::as_str).collect::<Vec<_>>().join(",")
    }
}

/// `tabelion import FILE [--from chatgpt|claude]`
pub async fn import(dir: &Path, a: &Args) -> Result<()> {
    a.only(&["from"], 2)?;
    let file = PathBuf::from(a.need(1, "the export file (.zip or conversations.json)")?);
    let from = a
        .flag("from")
        .map(|s| {
            Source::parse(s).ok_or_else(|| usage(format!("--from {s:?}: use chatgpt or claude")))
        })
        .transpose()?;
    config(dir)?;
    let mut cands: Vec<Candidate> = Vec::new();
    let (src, memories, stats) = import::read_export(&file, from, |src, c| {
        cands.extend(extract(&c, src, &KeywordLabeler));
        Ok(())
    })
    .with_context(|| format!("cannot import {}", tilde(&file)))?;
    cands.extend(extract_memories(&memories, src, &KeywordLabeler));
    // Repeats across conversations count once.
    let mut seen = std::collections::HashSet::new();
    let found = cands.len();
    cands.retain(|c| seen.insert(normalize(&c.text)));
    let repeats = found - cands.len();

    let vendor = match src {
        Source::ChatGpt => "ChatGPT",
        Source::Claude => "Claude",
    };
    println!(
        "Read a {vendor} export: {} conversations, {} of your messages{}.",
        stats.conversations,
        stats.user_messages,
        if stats.memory_entries > 0 {
            format!(", {} saved memories", stats.memory_entries)
        } else {
            String::new()
        }
    );
    if cands.is_empty() {
        println!("Nothing in it looks like a fact about you; nothing was added.");
        return Ok(());
    }
    let mut owner = Owner::open(dir).await?;
    let (mut proposed, mut known, mut rejected) = (0usize, 0usize, 0usize);
    for chunk in cands.chunks(BATCH) {
        let items: Vec<ImportItem> = chunk
            .iter()
            .map(|c| ImportItem {
                content: c.text.clone(),
                labels: c.labels.clone(),
                source: c.provenance_source(),
                origin_ref: Some(c.origin_ref()),
                ts: c.message_ts,
                confidence: c.confidence,
            })
            .collect();
        let r = owner.call(json!({"op": "import", "items": items})).await?;
        proposed += r["proposed"].as_array().map_or(0, Vec::len);
        known += r["duplicates"].as_u64().unwrap_or(0) as usize;
        rejected += r["rejected"].as_u64().unwrap_or(0) as usize;
    }
    println!(
        "{proposed} candidate memories proposed ({known} already known, {rejected} rejected before, {repeats} repeated in the export)."
    );
    println!("None of them is visible to any agent until you accept it: tabelion review");
    Ok(())
}

pub(crate) fn pending(st: &tabelion_core::SpaceState) -> Vec<&Memory> {
    let mut v: Vec<&Memory> = st
        .memories
        .values()
        .filter(|m| m.status == MemoryStatus::Proposed)
        .collect();
    v.sort_by_key(|m| (m.proposed_at, m.id.to_string()));
    v
}

pub(crate) fn matches(m: &Memory, label: Option<&Label>, from: Option<&str>) -> bool {
    label.is_none_or(|l| m.labels.contains(l))
        && from.is_none_or(|f| {
            let s = &m.provenance.source;
            s == f || s.starts_with(&format!("{f}:")) || s.starts_with(&format!("import:{f}"))
        })
}

fn label_flag(a: &Args) -> Result<Option<Label>> {
    a.flag("label")
        .map(|s| Label::new(s.trim()).map_err(|_| usage(format!("invalid label {s:?}"))))
        .transpose()
}

/// `tabelion review [--label X] [--from SOURCE]`: on a terminal the interactive session
/// ([`crate::review_session`]), otherwise the list; plus `list`, `session`, `accept`, `reject`,
/// `accept-all`, `clear-rejected`.
pub async fn review(dir: &Path, a: &Args) -> Result<()> {
    match a.arg(1) {
        None if crate::review_session::on_terminal() => {
            crate::review_session::session(dir, a, 1).await
        }
        None => list(dir, a, 1).await,
        Some("list") => list(dir, a, 2).await,
        Some("session") => crate::review_session::session(dir, a, 2).await,
        Some("accept") => accept(dir, a).await,
        Some("reject") => reject(dir, a).await,
        Some("accept-all") => accept_all(dir, a).await,
        Some("clear-rejected") => clear_rejected(dir, a).await,
        Some(other) => Err(usage(format!(
            "unknown review action {other:?}: use list, session, accept, reject, accept-all or clear-rejected"
        ))),
    }
}

async fn list(dir: &Path, a: &Args, max_pos: usize) -> Result<()> {
    a.only(&["label", "from"], max_pos)?;
    let label = label_flag(a)?;
    let cfg = config(dir)?;
    let v = open_vault(dir).await?;
    let st = v
        .state(&space(&cfg, &v))
        .ok_or_else(|| anyhow::anyhow!("space not found"))?;
    let accepted: Vec<&str> = st
        .memories
        .values()
        .filter(|m| m.status == MemoryStatus::Accepted)
        .filter_map(|m| m.content.as_deref())
        .collect();
    let all = pending(st);
    let shown: Vec<&&Memory> = all
        .iter()
        .filter(|m| matches(m, label.as_ref(), a.flag("from")))
        .collect();
    if shown.is_empty() {
        println!(
            "Nothing waiting for review{}.",
            if all.is_empty() {
                ""
            } else {
                " with that filter"
            }
        );
        return Ok(());
    }
    let rows: Vec<Vec<String>> = shown
        .iter()
        .map(|m| {
            let text = m.content.as_deref().unwrap_or("");
            vec![
                short(&m.id),
                labels_str(&m.labels),
                display_source(&cfg, m),
                format!("{:.1}", m.confidence),
                if is_near_duplicate(text, accepted.iter().copied()) {
                    yellow("dup?")
                } else {
                    String::new()
                },
                excerpt(text, 60),
            ]
        })
        .collect();
    table(
        &["ID", "SUGGESTED LABELS", "FROM", "CONF", "", "TEXT"],
        &rows,
    );
    println!(
        "{}",
        dim(&format!(
            "{} waiting. dup? = close to something you already accepted.\n\
             On a terminal `tabelion review` goes through them one key each (a/r/l/s/q).\n\
             tabelion review accept <id> [--labels a,b] · tabelion review reject <id> · tabelion review accept-all --label X",
            shown.len()
        ))
    );
    Ok(())
}

async fn find(dir: &Path, prefix: &str) -> Result<(tabelion_core::MemoryId, Vec<Label>)> {
    let cfg = config(dir)?;
    let v = open_vault(dir).await?;
    let st = v
        .state(&space(&cfg, &v))
        .ok_or_else(|| anyhow::anyhow!("space not found"))?;
    let all = pending(st);
    let m = by_prefix(
        all.iter().copied(),
        |m| m.id.to_string(),
        prefix,
        "proposed memory",
    )?;
    Ok((m.id, m.labels.clone()))
}

async fn accept(dir: &Path, a: &Args) -> Result<()> {
    a.only(&["labels"], 3)?;
    let prefix = a.need(2, "the id of a proposed memory (see `tabelion review`)")?;
    let labels = a.flag("labels").map(|_| a.labels()).transpose()?;
    let (id, proposed) = find(dir, prefix).await?;
    let final_labels = labels.clone().unwrap_or(proposed);
    let r = Owner::open(dir)
        .await?
        .call(json!({"op": "accept", "memory_id": id, "labels": labels}))
        .await?;
    let new = r["memory_id"].as_str().unwrap_or_default().to_owned();
    println!("Accepted {} ({}).", short(&new), labels_str(&final_labels));
    if final_labels.is_empty() {
        println!(
            "{}",
            yellow("It has no labels, so no agent will ever see it. Accept with --labels to change that.")
        );
    }
    Ok(())
}

async fn reject(dir: &Path, a: &Args) -> Result<()> {
    a.only(&[], 3)?;
    let prefix = a.need(2, "the id of a proposed memory (see `tabelion review`)")?;
    let (id, _) = find(dir, prefix).await?;
    Owner::open(dir)
        .await?
        .call(json!({"op": "reject", "memory_id": id}))
        .await?;
    println!(
        "Rejected {}; its text is destroyed, and future imports skip it (undo: tabelion review clear-rejected).",
        short(&id)
    );
    Ok(())
}

async fn accept_all(dir: &Path, a: &Args) -> Result<()> {
    a.only(&["label", "from", "yes"], 2)?;
    let label = label_flag(a)?.ok_or_else(|| {
        usage("accept-all needs --label X (accepts every proposal carrying that label)")
    })?;
    let ids: Vec<tabelion_core::MemoryId> = {
        let cfg = config(dir)?;
        let v = open_vault(dir).await?;
        let st = v
            .state(&space(&cfg, &v))
            .ok_or_else(|| anyhow::anyhow!("space not found"))?;
        pending(st)
            .into_iter()
            .filter(|m| matches(m, Some(&label), a.flag("from")))
            .map(|m| m.id)
            .collect()
    };
    if ids.is_empty() {
        println!("No proposals carry the label {}.", label.as_str());
        return Ok(());
    }
    if !a.has("yes") {
        if !std::io::stdin().is_terminal() {
            bail!(
                "accepting {} memories at once; add --yes to confirm",
                ids.len()
            );
        }
        eprint!(
            "Accept {} proposals labelled {}? Agents with a grant on it can then read them. [y/N] ",
            ids.len(),
            label.as_str()
        );
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            println!("Nothing accepted.");
            return Ok(());
        }
    }
    let mut owner = Owner::open(dir).await?;
    for id in &ids {
        owner.call(json!({"op": "accept", "memory_id": id})).await?;
    }
    println!(
        "Accepted {} proposals labelled {}.",
        ids.len(),
        label.as_str()
    );
    Ok(())
}

async fn clear_rejected(dir: &Path, a: &Args) -> Result<()> {
    a.only(&["yes"], 2)?;
    if !a.has("yes") && !std::io::stdin().is_terminal() {
        bail!("this lets future imports propose every rejected text again; add --yes to confirm");
    }
    let r = Owner::open(dir)
        .await?
        .call(json!({"op": "clear_rejected"}))
        .await?;
    println!(
        "Cleared {} rejection fingerprints; future imports may propose those texts again.",
        r["cleared"]
    );
    Ok(())
}
