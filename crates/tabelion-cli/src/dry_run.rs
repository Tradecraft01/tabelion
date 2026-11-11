//! `tabelion import PATH --dry-run` (SPEC-08 §1): the measuring tool. Reads, extracts, labels
//! and de-duplicates exactly as a real import, then prints every candidate and a summary to the
//! owner's terminal. It proposes nothing and writes no event, no ledger entry and no KeyStore
//! record: the vault is opened with `Vault::open_reader`, and the daemon is never called.
//! Rejection fingerprints are checked but ignored (a real import skips those texts), so the
//! owner sees the extractor's whole output. Nothing of it goes to `tracing`.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use tabelion_core::import::attribution::Flag;
use tabelion_core::import::extract2::Drops;
use tabelion_core::import::sensitivity::{group_of, group_rank, SensitiveLabeler};
use tabelion_core::import::{is_near_duplicate, normalize, Candidate, Labeler};
use tabelion_core::MemoryStatus;

use crate::ui::{clean, dim, short, yellow};

/// A memory already in the space (accepted or waiting for review).
pub struct Known {
    /// Short id.
    pub id: String,
    /// Text.
    pub text: String,
    /// Accepted (else a pending proposal).
    pub accepted: bool,
}

impl Known {
    /// `accepted <id>` or `proposal <id>`.
    fn name(&self) -> String {
        format!(
            "{} {}",
            if self.accepted {
                "accepted"
            } else {
                "proposal"
            },
            self.id
        )
    }
}

/// How a candidate relates to what the space already holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dup {
    /// Nothing like it.
    None,
    /// Same text after normalising: a real import drops it.
    Exact(String),
    /// Probably the same fact in other words: proposed, flagged.
    Likely(String),
}

/// The duplicate flag of `text` against `known`.
pub fn classify(text: &str, known: &[Known]) -> Dup {
    let n = normalize(text);
    if let Some(k) = known.iter().find(|k| normalize(&k.text) == n) {
        return Dup::Exact(k.name());
    }
    known
        .iter()
        .find(|k| is_near_duplicate(text, [k.text.as_str()]))
        .map_or(Dup::None, |k| Dup::Likely(k.name()))
}

/// One candidate as shown.
struct Row<'a> {
    c: &'a Candidate,
    why: Vec<String>,
    dup: Dup,
    rejected: bool,
}

/// The whole dry-run report (pure, so it is tested without a vault).
pub fn render(
    cands: &[Candidate],
    known: &[Known],
    rejected: &[bool],
    drops: &Drops,
    repeats: usize,
    flags: &[Flag],
) -> String {
    let mut out = String::new();
    let mut rows: Vec<Row<'_>> = cands
        .iter()
        .zip(rejected.iter().copied().chain(std::iter::repeat(false)))
        .map(|(c, rejected)| {
            let mut why: Vec<String> = SensitiveLabeler
                .explain(&c.text)
                .into_iter()
                .filter(|(l, _)| c.labels.contains(l))
                .map(|(l, t)| format!("{}←{}", l.as_str(), clean(&t)))
                .collect();
            for l in &c.labels {
                if !why
                    .iter()
                    .any(|w| w.starts_with(&format!("{}←", l.as_str())))
                {
                    why.push(format!("{}←model", l.as_str()));
                }
            }
            Row {
                c,
                why,
                dup: classify(&c.text, known),
                rejected,
            }
        })
        .collect();
    // Review order: most sensitive group first; within a group, flagged ones last, then lower
    // confidence later.
    rows.sort_by(|a, b| {
        let ga = group_rank(&group_of(&a.c.labels));
        let gb = group_rank(&group_of(&b.c.labels));
        ga.cmp(&gb)
            .then((a.dup != Dup::None).cmp(&(b.dup != Dup::None)))
            .then(b.c.confidence.total_cmp(&a.c.confidence))
    });
    let mut group = String::new();
    for r in &rows {
        let g = group_of(&r.c.labels);
        if g != group {
            out.push_str(&format!("\n{}\n", yellow(&g)));
            group = g;
        }
        let flag = match &r.dup {
            Dup::None => String::new(),
            Dup::Exact(id) => format!("  [duplicate of {id}: dropped]"),
            Dup::Likely(id) => format!("  [likely duplicate of {id}]"),
        };
        let note =
            r.c.note
                .as_deref()
                .map(|n| format!("  [{}]", clean(n)))
                .unwrap_or_default();
        let rej = if r.rejected {
            "  [rejected before: ignored]"
        } else {
            ""
        };
        out.push_str(&format!(
            "  {:.1}  {}\n       {}{}{}{}\n",
            r.c.confidence,
            clean(&r.c.text),
            dim(&if r.why.is_empty() {
                "no label (owner only)".to_owned()
            } else {
                r.why.join("  ")
            }),
            note,
            flag,
            rej
        ));
    }

    let count = |f: fn(&Dup) -> bool| rows.iter().filter(|r| f(&r.dup)).count();
    let exact = count(|d| matches!(d, Dup::Exact(_)));
    let likely = count(|d| matches!(d, Dup::Likely(_)));
    let rej = rows.iter().filter(|r| r.rejected).count();
    let mut labels: BTreeMap<String, usize> = BTreeMap::new();
    for r in &rows {
        if r.c.labels.is_empty() {
            *labels.entry("unlabelled".into()).or_default() += 1;
        }
        for l in &r.c.labels {
            *labels.entry(l.as_str().to_owned()).or_default() += 1;
        }
    }
    let mut labels: Vec<(String, usize)> = labels.into_iter().collect();
    labels.sort_by_key(|(l, _)| group_rank(l));

    let proposed = rows
        .iter()
        .filter(|r| !r.rejected && !matches!(r.dup, Dup::Exact(_)))
        .count();
    out.push_str(&format!(
        "\n{} candidates ({proposed} would be proposed).\n",
        rows.len()
    ));
    let causes: Vec<String> = drops.0.iter().map(|(k, n)| format!("{n} {k}")).collect();
    out.push_str(&format!(
        "Dropped before review: {}{}.\n",
        drops.total(),
        if causes.is_empty() {
            String::new()
        } else {
            format!(" ({})", causes.join(", "))
        }
    ));
    out.push_str(&format!(
        "Duplicates: {exact} exact (dropped), {likely} likely; {repeats} repeated in the export.\n"
    ));
    out.push_str(&format!(
        "Rejected before: {rej} (ignored in a dry run; a real import skips them).\n"
    ));
    out.push_str(&format!(
        "Labels: {}.\n",
        labels
            .iter()
            .map(|(l, n)| format!("{l} {n}"))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    if !flags.is_empty() {
        out.push_str(&format!(
            "Possibly more than one person: {} source(s); a real import asks before proposing them.\n",
            flags.len()
        ));
    }
    out.push_str(&format!(
        "{}\n",
        dim("Dry run: nothing was proposed; no event and no ledger entry were written.")
    ));
    out
}

/// Load what the space holds (read-only), check rejections, print the report.
pub async fn report(
    dir: &Path,
    cands: &[Candidate],
    drops: &Drops,
    repeats: usize,
    flags: &[Flag],
) -> Result<()> {
    let cfg = crate::unlock::config(dir)?;
    let v = crate::unlock::open_vault(dir).await?;
    let sp = crate::unlock::space(&cfg, &v);
    let st = v.state(&sp).context("space not found")?;
    let known: Vec<Known> = st
        .memories
        .values()
        .filter(|m| !m.status.is_gone())
        .filter_map(|m| {
            Some(Known {
                id: short(&m.id),
                text: m.content.clone()?,
                accepted: m.status == MemoryStatus::Accepted,
            })
        })
        .collect();
    let mut rejected = Vec::with_capacity(cands.len());
    for c in cands {
        rejected.push(v.is_rejected(&sp, &c.text).await?);
    }
    print!(
        "{}",
        render(cands, &known, &rejected, drops, repeats, flags)
    );
    Ok(())
}
