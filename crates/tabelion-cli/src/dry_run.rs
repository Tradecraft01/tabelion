//! `tabelion import PATH --dry-run` (SPEC-08 §1): the measuring tool. Reads, extracts, labels
//! and de-duplicates exactly as a real import, then prints every candidate and a summary to the
//! owner's terminal. It proposes nothing and writes no event, no ledger entry and no KeyStore
//! record: the vault is opened with `Vault::open_reader`, and the daemon is never called.
//! Rejection fingerprints are checked but ignored (a real import skips those texts), so the
//! owner sees the extractor's whole output. Nothing of it goes to `tracing`.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result};
use tabelion_core::import::extract2::Drops;
use tabelion_core::import::sensitivity::{group_of, group_rank, SensitiveLabeler};
use tabelion_core::import::{normalize, Candidate, Labeler, Likely, LikelyIndex};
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
    /// Probably the same fact in other words: proposed, flagged, listed last.
    Likely(String),
    /// The same fact with a different number or a negation: proposed, flagged, listed last.
    Conflict(String),
}

/// Duplicate flags for a whole import: each candidate against `known`, then against the
/// candidates before it in this import (across sources: memories file, conversations,
/// ChatGPT). Indexed ([`LikelyIndex`]), so thousands of candidates stay fast.
pub struct Classifier {
    exact: HashMap<String, String>,
    known: LikelyIndex<String>,
    earlier: LikelyIndex<String>,
}

impl Classifier {
    /// Index what the space already holds.
    pub fn new(known: &[Known]) -> Self {
        let mut c = Self {
            exact: HashMap::new(),
            known: LikelyIndex::new(),
            earlier: LikelyIndex::new(),
        };
        for k in known {
            c.exact
                .entry(normalize(&k.text))
                .or_insert_with(|| k.name());
            c.known.push(k.name(), &k.text);
        }
        c
    }

    /// The flag of the next candidate, which then counts as "earlier" for the ones after it.
    pub fn next(&mut self, text: &str) -> Dup {
        let head: String = text.chars().take(40).collect();
        let earlier = self
            .earlier
            .first_then_push(format!("this import: \"{}…\"", clean(&head)), text);
        if let Some(name) = self.exact.get(&normalize(text)) {
            return Dup::Exact(name.clone());
        }
        match self.known.first(text).or(earlier) {
            None => Dup::None,
            Some((Likely::Duplicate, who)) => Dup::Likely(who),
            Some((Likely::Conflict, who)) => Dup::Conflict(who),
        }
    }
}

/// One candidate as shown.
struct Row<'a> {
    c: &'a Candidate,
    why: Vec<String>,
    dup: Dup,
    rejected: bool,
    /// In a group a real import asks about first (possibly another person): why.
    asked: Option<&'a str>,
}

/// The whole dry-run report (pure, so it is tested without a vault).
pub fn render(
    cands: &[Candidate],
    known: &[Known],
    rejected: &[bool],
    asked: &[Option<String>],
    drops: &Drops,
    repeats: usize,
    treated_as_you: &[String],
) -> String {
    let mut out = String::new();
    let mut dups = Classifier::new(known);
    let mut rows: Vec<Row<'_>> = cands
        .iter()
        .enumerate()
        .map(|(i, c)| Row {
            c,
            why: SensitiveLabeler
                .explain(&c.text)
                .into_iter()
                .filter(|(l, _)| c.labels.contains(l))
                .map(|(l, t)| format!("{}←{}", l.as_str(), clean(&t)))
                .collect(),
            dup: dups.next(&c.text),
            rejected: rejected.get(i).copied().unwrap_or(false),
            asked: asked.get(i).and_then(|a| a.as_deref()),
        })
        .collect();
    // Review order: most sensitive group first; within a group, narrative lines last, then
    // flagged ones, then lower confidence later.
    let narrative = |r: &Row<'_>| r.c.note.as_deref() == Some("narrative");
    rows.sort_by(|a, b| {
        let ga = group_rank(&group_of(&a.c.labels));
        let gb = group_rank(&group_of(&b.c.labels));
        ga.cmp(&gb)
            .then(narrative(a).cmp(&narrative(b)))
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
            Dup::Conflict(id) => format!("  [conflicts with {id}]"),
        };
        let note =
            r.c.note
                .as_deref()
                .map(|n| format!("  [{}]", clean(n)))
                .unwrap_or_default();
        let mut rej = if r.rejected {
            "  [rejected before: ignored]".to_owned()
        } else {
            String::new()
        };
        if let Some(a) = r.asked {
            rej.push_str(&format!("  [asked about first: {}]", clean(a)));
        }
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
    let conflicts = count(|d| matches!(d, Dup::Conflict(_)));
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
        .filter(|r| !r.rejected && r.asked.is_none() && !matches!(r.dup, Dup::Exact(_)))
        .count();
    let asked_n = rows.iter().filter(|r| r.asked.is_some()).count();
    out.push_str(&format!(
        "\n{} candidates ({proposed} would be proposed).\n",
        rows.len()
    ));
    if drops.read > 0 {
        out.push_str(&format!(
            "{} sentences read, {} accounted for{}.\n",
            drops.read,
            drops.accounted,
            if drops.read > drops.accounted {
                format!(
                    "; {} not extracted (listed above)",
                    drops.read - drops.accounted
                )
            } else {
                String::new()
            }
        ));
    }
    for name in treated_as_you {
        out.push_str(&format!(
            "Treating '{}' as you (the memories file is about them; override with --tag).\n",
            clean(name)
        ));
    }
    for n in &drops.notes {
        out.push_str(&format!("{}\n", clean(n)));
    }
    if !drops.lines.is_empty() {
        // Every dropped line with its cause: the owner's terminal only, never logged.
        out.push_str(&format!("\n{}\n", yellow("dropped before review")));
        for (cause, text) in &drops.lines {
            let shown: String = text.chars().take(200).collect();
            let more = if text.chars().count() > 200 {
                "…"
            } else {
                ""
            };
            out.push_str(&format!(
                "  {}  {}{more}\n",
                dim(&format!("[{cause}]")),
                clean(&shown)
            ));
        }
    }
    let causes: Vec<String> = drops
        .counts
        .iter()
        .map(|(k, n)| format!("{n} {k}"))
        .collect();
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
        "Duplicates: {exact} exact (dropped), {likely} likely, {conflicts} conflicts; {repeats} repeated in the export.\n"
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
    if asked_n > 0 {
        out.push_str(&format!(
            "Possibly more than one person: {asked_n} candidate(s); a real import asks before proposing them.\n"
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
    asked: &[Option<String>],
    treated_as_you: &[String],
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
        render(
            cands,
            &known,
            &rejected,
            asked,
            drops,
            repeats,
            treated_as_you
        )
    );
    Ok(())
}
