//! `review` (SPEC-05, SPEC-05b): the owner accepts or rejects proposals (imports and agents'),
//! one at a time, by label group, or in bulk. Decisions go to the daemon, the single writer.

use std::collections::HashMap;
use std::io::IsTerminal;
use std::path::Path;

use anyhow::{bail, Result};
use serde_json::json;
use tabelion_core::import::sensitivity::{group_of, group_rank};
use tabelion_core::import::{Likely, LikelyIndex};
use tabelion_core::{Label, Memory, MemoryId, MemoryStatus};

use crate::args::{usage, Args};
use crate::client::Owner;
use crate::memories::display_source;
use crate::ui::{by_prefix, dim, excerpt, short, table, yellow};
use crate::unlock::{config, open_vault, space};

fn labels_str(l: &[Label]) -> String {
    if l.is_empty() {
        "-".into()
    } else {
        l.iter().map(Label::as_str).collect::<Vec<_>>().join(",")
    }
}

/// Likely-duplicate flags of the proposals waiting (SPEC-08 §5): each against accepted
/// memories, then against the proposals waiting before it (so the first of a pair is not
/// flagged). Lexical, never stored; indexed, so a large import stays fast.
pub(crate) fn likely_flags(
    accepted: &[(MemoryId, &str)],
    waiting: &[&Memory],
) -> HashMap<MemoryId, (Likely, Other)> {
    let mut known = LikelyIndex::new();
    for (id, t) in accepted {
        known.push(Other::new(*id, t), t);
    }
    let mut earlier = LikelyIndex::new();
    let mut flags = HashMap::new();
    for m in waiting {
        let Some(text) = m.content.as_deref() else {
            continue;
        };
        let before = earlier.first_then_push(Other::new(m.id, text), text);
        if let Some(f) = known.first(text).or(before) {
            flags.insert(m.id, f);
        }
    }
    flags
}

/// The memory a proposal likely duplicates or conflicts with.
#[derive(Clone, Debug)]
pub(crate) struct Other {
    /// Id.
    pub id: MemoryId,
    /// Its text.
    pub text: String,
}

impl Other {
    fn new(id: MemoryId, text: &str) -> Self {
        Self {
            id,
            text: text.to_owned(),
        }
    }
}

/// How a flag is shown.
pub(crate) fn flag_str(f: Option<(Likely, Other)>) -> String {
    match f {
        None => String::new(),
        Some((Likely::Duplicate, o)) => yellow(&format!("likely dup of {}", short(&o.id))),
        Some((Likely::Conflict, o)) => yellow(&format!("conflicts with {}", short(&o.id))),
    }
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

pub(crate) fn label_flag(a: &Args) -> Result<Option<Label>> {
    a.flag("label")
        .map(|s| Label::new(s.trim()).map_err(|_| usage(format!("invalid label {s:?}"))))
        .transpose()
}

/// `tabelion review [--label X] [--from SOURCE]`: on a terminal the interactive session
/// ([`crate::review_session`]), otherwise the list; plus `list`, `session`, `accept`, `reject`,
/// `accept-all`, `clear-rejected`, `clear-attribution`.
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
        Some("accept-all") => bulk(dir, a, true).await,
        Some("reject-all") => bulk(dir, a, false).await,
        Some("clear-rejected") => clear_rejected(dir, a).await,
        Some("clear-attribution") => clear_attribution(dir, a).await,
        Some(other) => Err(usage(format!(
            "unknown review action {other:?}: use list, session, accept, reject, accept-all, reject-all, clear-rejected or clear-attribution"
        ))),
    }
}

async fn list(dir: &Path, a: &Args, max_pos: usize) -> Result<()> {
    a.only(&["label", "from", "by-label"], max_pos)?;
    let label = label_flag(a)?;
    let cfg = config(dir)?;
    let v = open_vault(dir).await?;
    let st = v
        .state(&space(&cfg, &v))
        .ok_or_else(|| anyhow::anyhow!("space not found"))?;
    let accepted: Vec<(MemoryId, &str)> = st
        .memories
        .values()
        .filter(|m| m.status == MemoryStatus::Accepted)
        .filter_map(|m| Some((m.id, m.content.as_deref()?)))
        .collect();
    let all = pending(st);
    let mut shown: Vec<&&Memory> = all
        .iter()
        .filter(|m| matches(m, label.as_ref(), a.flag("from")))
        .collect();
    let by_label = a.has("by-label");
    let flags = likely_flags(&accepted, &all);
    let flagged = |m: &Memory| flags.contains_key(&m.id);
    if by_label {
        // Within a group: flagged ones last, then lower confidence later (SPEC-08 §5, §6).
        shown.sort_by(|a, b| {
            group_rank(&group_of(&a.labels))
                .cmp(&group_rank(&group_of(&b.labels)))
                .then(flagged(a).cmp(&flagged(b)))
                .then(b.confidence.total_cmp(&a.confidence))
        });
    }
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
            let mut row = vec![
                short(&m.id),
                labels_str(&m.labels),
                display_source(&cfg, m),
                format!("{:.1}", m.confidence),
                flag_str(flags.get(&m.id).cloned()),
                excerpt(text, 60),
            ];
            if by_label {
                row.insert(0, group_of(&m.labels));
            }
            row
        })
        .collect();
    if by_label {
        table(
            &[
                "GROUP",
                "ID",
                "SUGGESTED LABELS",
                "FROM",
                "CONF",
                "",
                "TEXT",
            ],
            &rows,
        );
    } else {
        table(
            &["ID", "SUGGESTED LABELS", "FROM", "CONF", "", "TEXT"],
            &rows,
        );
    }
    println!(
        "{}",
        dim(&format!(
            "{} waiting. likely dup / conflicts = probably the same fact as that memory (a conflict: a\n\
             different number or a negation; one of them is out of date).\n\
             On a terminal `tabelion review` goes through them one key each (a/r/l/s/q).\n\
             tabelion review accept <id> [--labels a,b] · tabelion review reject <id> · tabelion review accept-all|reject-all --label X",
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

/// `review accept-all|reject-all --label X [--from S] [--yes]`: a whole label group at once.
async fn bulk(dir: &Path, a: &Args, accept: bool) -> Result<()> {
    a.only(&["label", "from", "yes"], 2)?;
    let verb = if accept { "accept" } else { "reject" };
    let label = label_flag(a)?.ok_or_else(|| {
        usage(format!(
            "{verb}-all needs --label X ({verb}s every proposal carrying that label)"
        ))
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
                "{} {} memories at once; add --yes to confirm",
                if accept { "accepting" } else { "rejecting" },
                ids.len()
            );
        }
        eprint!(
            "{} {} proposals labelled {}? {} [y/N] ",
            if accept { "Accept" } else { "Reject" },
            ids.len(),
            label.as_str(),
            if accept {
                "Agents with a grant on it can then read them."
            } else {
                "Their text is destroyed and imports skip them."
            }
        );
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            println!("Nothing {}.", if accept { "accepted" } else { "rejected" });
            return Ok(());
        }
    }
    let mut owner = Owner::open(dir).await?;
    for id in &ids {
        owner.call(json!({"op": verb, "memory_id": id})).await?;
    }
    println!(
        "{} {} proposals labelled {}.",
        if accept { "Accepted" } else { "Rejected" },
        ids.len(),
        label.as_str()
    );
    Ok(())
}

/// `review clear-attribution`: forget whose each import source is (SPEC-05b review); the next
/// import asks again about flagged conversations.
async fn clear_attribution(dir: &Path, a: &Args) -> Result<()> {
    a.only(&["yes"], 2)?;
    if !a.has("yes") && !std::io::stdin().is_terminal() {
        bail!("the next import will ask again whose each flagged conversation is; add --yes to confirm");
    }
    let r = Owner::open(dir)
        .await?
        .call(json!({"op": "clear_attribution"}))
        .await?;
    println!(
        "Cleared {} attribution decisions; the next import asks again.",
        r["cleared"]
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
