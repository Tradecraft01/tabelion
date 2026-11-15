//! `tabelion import PATH --dry-run` (SPEC-08 §1): the measuring tool. Reads, extracts, labels
//! and de-duplicates exactly as a real import, then prints every candidate and a summary to the
//! owner's terminal. It proposes nothing and writes no event, no ledger entry and no KeyStore
//! record: the vault is opened with `Vault::open_reader`, and the daemon is never called.
//! Every candidate is listed under the triage group it lands in (SPEC-09 §1: locked, ready,
//! ask; skipped for exact and likely duplicates and texts rejected before) with why, then the
//! summary line `locked N, ready N, ask N, skipped N` and which veto ran. This is how every
//! later change to labelling and triage is judged. Nothing of it goes to `tracing`.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result};
use tabelion_core::import::extract2::Drops;
use tabelion_core::import::sensitivity::{group_of, group_rank, SensitiveLabeler};
use tabelion_core::import::triage::{place, Flag, Group, Placement, Suggest, Veto};
use tabelion_core::import::{
    adds_content, normalize, repairs_subject, Candidate, Labeler, Likely, LikelyIndex,
};
use tabelion_core::{MemoryId, MemoryStatus};

use crate::ui::{clean, dim, short, yellow};

/// A memory already in the space (accepted or waiting for review).
pub struct Known {
    /// Short id.
    pub id: String,
    /// Full id.
    pub memory_id: MemoryId,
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

/// What a candidate was matched with: a memory the space holds, or an earlier candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ref {
    /// As shown ("accepted 1a2b3c4d", "this import: \"…\"").
    pub name: String,
    /// Its text.
    pub text: String,
    /// The memory, when the space holds it.
    pub memory: Option<MemoryId>,
    /// The earlier candidate of this import, otherwise.
    pub cand: Option<usize>,
}

/// How a candidate relates to what the space already holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dup {
    /// Nothing like it.
    None,
    /// Same text after normalising: a real import drops it.
    Exact(Ref),
    /// Probably the same fact in other words, adding nothing: skipped silently.
    Likely(Ref),
    /// A likely duplicate that adds content (a new role, a date, a number): "update?".
    Update(Ref),
    /// The same fact with a different number or a negation: proposed, flagged, listed last.
    Conflict(Ref),
    /// The same sentence as a held memory apart from a repaired subject (He → the name):
    /// accepting it replaces that memory automatically (SPEC-09 §7b.1).
    Repairs(Ref),
}

impl Dup {
    /// What it was matched with.
    pub fn target(&self) -> Option<&Ref> {
        match self {
            Dup::None => None,
            Dup::Exact(r)
            | Dup::Likely(r)
            | Dup::Update(r)
            | Dup::Conflict(r)
            | Dup::Repairs(r) => Some(r),
        }
    }
}

/// Duplicate flags for a whole import: each candidate against `known`, then against the
/// candidates before it in this import (across sources: memories file, conversations,
/// ChatGPT). Indexed ([`LikelyIndex`]), so thousands of candidates stay fast.
pub struct Classifier {
    exact: HashMap<String, Ref>,
    known: LikelyIndex<Ref>,
    earlier: LikelyIndex<Ref>,
    n: usize,
}

impl Classifier {
    /// Index what the space already holds.
    pub fn new(known: &[Known]) -> Self {
        let mut c = Self {
            exact: HashMap::new(),
            known: LikelyIndex::new(),
            earlier: LikelyIndex::new(),
            n: 0,
        };
        for k in known {
            let r = Ref {
                name: k.name(),
                text: k.text.clone(),
                memory: Some(k.memory_id),
                cand: None,
            };
            c.exact
                .entry(normalize(&k.text))
                .or_insert_with(|| r.clone());
            c.known.push(r, &k.text);
        }
        c
    }

    /// The flag of the next candidate, which then counts as "earlier" for the ones after it.
    pub fn next(&mut self, text: &str) -> Dup {
        let head: String = text.chars().take(40).collect();
        let i = self.n;
        self.n += 1;
        let earlier = self.earlier.first_then_push(
            Ref {
                name: format!("this import: \"{}…\"", clean(&head)),
                text: text.to_owned(),
                memory: None,
                cand: Some(i),
            },
            text,
        );
        if let Some(r) = self.exact.get(&normalize(text)) {
            return Dup::Exact(r.clone());
        }
        let known = self.known.first(text);
        // A held memory whose subject this one repairs is replaced, not asked about.
        if let Some((_, r)) = &known {
            if repairs_subject(text, &r.text) {
                return Dup::Repairs(r.clone());
            }
        }
        match known.or(earlier) {
            None => Dup::None,
            Some((Likely::Duplicate, r)) if adds_content(text, &r.text) => Dup::Update(r),
            Some((Likely::Duplicate, r)) => Dup::Likely(r),
            Some((Likely::Conflict, r)) => Dup::Conflict(r),
        }
    }
}

/// Where one candidate lands in a real import (SPEC-09 §1), shared by the dry-run, `--quick`
/// and the app's wizard.
#[derive(Clone, Debug)]
pub struct Planned {
    /// How it relates to what is held.
    pub dup: Dup,
    /// Rejected by the owner before: skipped.
    pub rejected: bool,
    /// Its group, labels and why; `None`: skipped.
    pub placed: Option<Placement>,
    /// The memory it replaces when accepted (a repaired subject).
    pub supersedes: Option<MemoryId>,
}

/// Plan an import: duplicates, then the triage of each candidate.
pub fn plan(
    cands: &[Candidate],
    known: &[Known],
    rejected: &[bool],
    asked: &[Option<String>],
    treated_as_you: &[String],
    veto: &dyn Veto,
) -> Vec<Planned> {
    let mut dups = Classifier::new(known);
    cands
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let dup = dups.next(&c.text);
            let rejected = rejected.get(i).copied().unwrap_or(false);
            let asked = asked.get(i).and_then(|a| a.as_deref());
            let skip = rejected || matches!(dup, Dup::Exact(_) | Dup::Likely(_));
            let flag = match dup {
                Dup::Conflict(_) => Flag::Conflict,
                Dup::Update(_) => Flag::Update,
                _ => Flag::None,
            };
            let placed = place(c, skip, flag, asked, veto, treated_as_you);
            let supersedes = match &dup {
                Dup::Repairs(r) if placed.is_some() => r.memory,
                _ => None,
            };
            Planned {
                dup,
                rejected,
                placed,
                supersedes,
            }
        })
        .collect()
}

/// One candidate as shown.
struct Row<'a> {
    c: &'a Candidate,
    why: Vec<String>,
    dup: Dup,
    rejected: bool,
    /// In a group a real import asks about first (possibly another person): why.
    asked: Option<&'a str>,
    /// Where it lands (SPEC-09 §1); `None`: skipped (duplicate or rejected before).
    placed: Option<Placement>,
}

/// Skipped, Locked, Ready or Ask: the section a row is listed under.
fn section(r: &Row<'_>) -> (usize, &'static str) {
    match &r.placed {
        Some(p) => match p.group {
            Group::Locked => (0, "locked"),
            Group::Ready => (1, "ready"),
            Group::Ask => (2, "ask"),
            Group::SetAside => (3, "set aside"),
        },
        None => (4, "skipped"),
    }
}

/// The whole dry-run report (pure, so it is tested without a vault).
#[allow(clippy::too_many_arguments)]
pub fn render(
    cands: &[Candidate],
    known: &[Known],
    rejected: &[bool],
    asked: &[Option<String>],
    drops: &Drops,
    repeats: usize,
    treated_as_you: &[String],
    veto: &dyn Veto,
) -> String {
    let mut out = String::new();
    let planned = plan(cands, known, rejected, asked, treated_as_you, veto);
    let mut rows: Vec<Row<'_>> = cands
        .iter()
        .zip(planned)
        .enumerate()
        .map(|(i, (c, p))| {
            let Planned {
                dup,
                rejected,
                placed,
                ..
            } = p;
            let asked = asked.get(i).and_then(|a| a.as_deref());
            let explained = SensitiveLabeler.explain(&c.text);
            let mut why: Vec<String> = explained
                .iter()
                .filter(|(l, _)| c.labels.contains(l))
                .map(|(l, t)| format!("{}←{}", l.as_str(), clean(t)))
                .collect();
            // Labels the rule pass did not give: hints from where the fact came from (a
            // Markdown export's folder or title).
            for l in &c.labels {
                if !explained.iter().any(|(x, _)| x == l) {
                    why.push(format!("{}←hint", l.as_str()));
                }
            }
            Row {
                c,
                why,
                dup,
                rejected,
                asked,
                placed,
            }
        })
        .collect();
    // Triage group first; within it, most sensitive label group first, narrative lines last,
    // then flagged ones, then lower confidence later.
    let narrative = |r: &Row<'_>| r.c.note.as_deref() == Some("narrative");
    let labels_of = |r: &Row<'_>| {
        r.placed
            .as_ref()
            .map_or_else(|| r.c.labels.clone(), |p| p.labels.clone())
    };
    rows.sort_by(|a, b| {
        section(a)
            .cmp(&section(b))
            .then(group_rank(&group_of(&labels_of(a))).cmp(&group_rank(&group_of(&labels_of(b)))))
            .then(narrative(a).cmp(&narrative(b)))
            .then((a.dup != Dup::None).cmp(&(b.dup != Dup::None)))
            .then(b.c.confidence.total_cmp(&a.c.confidence))
    });
    let mut current = None;
    for r in &rows {
        let (n, name) = section(r);
        if current != Some(n) {
            let count = rows.iter().filter(|x| section(x).0 == n).count();
            out.push_str(&format!("\n{}\n", yellow(&format!("{name} ({count})"))));
            current = Some(n);
        }
        let flag = match &r.dup {
            Dup::None => String::new(),
            Dup::Exact(r) => format!("  [duplicate of {}: dropped]", r.name),
            Dup::Likely(r) => format!("  [likely duplicate of {}, adds nothing]", r.name),
            Dup::Update(r) => format!("  [updates {}]", r.name),
            Dup::Conflict(r) => format!("  [conflicts with {}]", r.name),
            Dup::Repairs(r) => format!("  [repairs the subject of {}: replaces it]", r.name),
        };
        let note =
            r.c.note
                .as_deref()
                .map(|n| format!("  [{}]", clean(n)))
                .unwrap_or_default();
        let mut rej = if r.rejected {
            "  [rejected before: skipped]".to_owned()
        } else {
            String::new()
        };
        if let Some(a) = r.asked {
            rej.push_str(&format!("  [asked about first: {}]", clean(a)));
        }
        let mut why = r.why.clone();
        let mut here = String::new();
        if let Some(p) = &r.placed {
            // A label the veto added is shown with its cause.
            for l in &p.labels {
                if !r.c.labels.contains(l) {
                    why.push(format!("{}←veto", l.as_str()));
                }
            }
            here = format!(
                "  → {}{}",
                clean(&p.why.join("; ")),
                match p.suggest {
                    Suggest::Delete => " (default: delete)",
                    Suggest::Replace => " (default: replace; or keep both, keep old)",
                    Suggest::None => "",
                }
            );
        }
        out.push_str(&format!(
            "  {:.1}  {}\n       {}{}{}{}{}\n",
            r.c.confidence,
            clean(&r.c.text),
            dim(&if why.is_empty() {
                "no label (owner only)".to_owned()
            } else {
                why.join("  ")
            }),
            note,
            flag,
            rej,
            dim(&here)
        ));
    }

    let count = |f: fn(&Dup) -> bool| rows.iter().filter(|r| f(&r.dup)).count();
    let exact = count(|d| matches!(d, Dup::Exact(_)));
    let likely = count(|d| matches!(d, Dup::Likely(_)));
    let updates = count(|d| matches!(d, Dup::Update(_)));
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

    let in_group = |g: Group| {
        rows.iter()
            .filter(|r| r.placed.as_ref().is_some_and(|p| p.group == g))
            .count()
    };
    let (locked, ready, ask, aside) = (
        in_group(Group::Locked),
        in_group(Group::Ready),
        in_group(Group::Ask),
        in_group(Group::SetAside),
    );
    let skipped = rows.iter().filter(|r| r.placed.is_none()).count();
    let asked_n = rows.iter().filter(|r| r.asked.is_some()).count();
    out.push_str(&format!("\n{} candidates.\n", rows.len()));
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
        "Duplicates: {exact} exact (dropped), {likely} likely adding nothing (skipped), {updates} updates, {conflicts} conflicts; {repeats} repeated in the export.\n"
    ));
    out.push_str(&format!("Rejected before: {rej} (skipped).\n"));
    out.push_str(&format!(
        "Labels: {}.\n",
        labels
            .iter()
            .map(|(l, n)| format!("{l} {n}"))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    let mut locked_by: BTreeMap<(usize, String), usize> = BTreeMap::new();
    for p in rows.iter().filter_map(|r| r.placed.as_ref()) {
        if p.group == Group::Locked {
            let g = group_of(&p.labels);
            *locked_by.entry(group_rank(&g)).or_default() += 1;
        }
    }
    if !locked_by.is_empty() {
        out.push_str(&format!(
            "Locked as sensitive: {}.\n",
            locked_by
                .iter()
                .map(|((_, g), n)| format!("{g} {n}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    // Questions are Ask facts; set-aside summaries are not questions (owner's decision).
    let placed = locked + ready + ask;
    out.push_str(&format!(
        "Veto: {}. Ask rate: {} % of {placed} non-duplicate facts, summaries set aside not counted (target ≤ 20 %).\n",
        clean(&veto.name()),
        (ask * 100).checked_div(placed).unwrap_or(0)
    ));
    out.push_str(&format!(
        "locked {locked}, ready {ready}, ask {ask}, set aside {aside}, skipped {skipped}\n"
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

/// The owner's corrections (SPEC-09 §6), as `doctor` and the dry-run print them.
pub fn corrections_line(c: &tabelion_door::corrections::Counts) -> String {
    format!(
        "corrections: {} placed as ready then marked sensitive (target 0), {} asked about and marked sensitive, {} marked not sensitive",
        c.ready_to_sensitive, c.ask_to_sensitive, c.not_sensitive
    )
}

/// Load what the space holds (read-only), check rejections, print the report.
pub async fn report(
    dir: &Path,
    cands: &[Candidate],
    drops: &Drops,
    repeats: usize,
    asked: &[Option<String>],
    treated_as_you: &[String],
    veto: &dyn Veto,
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
                memory_id: m.id,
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
            treated_as_you,
            veto
        )
    );
    if let Ok(c) = tabelion_door::corrections::load(&v, &sp).await {
        println!("{}", dim(&corrections_line(&c)));
    }
    Ok(())
}
