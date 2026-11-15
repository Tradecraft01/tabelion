//! `tabelion import PATH --quick [--json]` (SPEC-09 §3, ADR-0024): quick setup. The triage
//! of the dry-run ([`crate::dry_run::plan`]) places every candidate; all of them are proposed,
//! then the owner's choice of quick setup is one ledger entry (op 27) and the Locked and Ready
//! facts are accepted with the `via-qck` marker (a fact repairing a held fact's subject
//! replaces it). Ask facts stay proposed (owner only) and are asked about one card at a time
//! on a terminal: **s** sensitive · **f** fine · **d** delete, and for an update **p** replace
//! · **b** keep both · **o** keep old; **l** decides the rest later. Summaries of past chats
//! are set aside (proposed, not asked). Fail closed: whatever is not decided stays proposed.
//!
//! `--json` (the app's wizard): nothing is asked; the last line of stdout is one JSON object
//! with the counts and every placed fact (text included: it goes to the owner's own app).

use std::io::Write as _;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::json;
use tabelion_core::import::sensitivity::{group_of, group_rank};
use tabelion_core::import::triage::{Group, Suggest, Veto};
use tabelion_core::import::Candidate;
use tabelion_core::vocabulary::{is_canonical, is_protected};
use tabelion_core::{Label, MemoryId, MemoryStatus};
use tabelion_door::ipc::{QuickAccept, QuickCounts};
use tabelion_door::ImportItem;

use crate::client::Owner;
use crate::dry_run::{plan, Dup, Known};
use crate::keys::Input;
use crate::ui::{clean, dim, green, short, yellow};

/// Candidates per daemon call.
const BATCH: usize = 500;
/// Placed facts per `quick_setup` call (the daemon's limit).
const ACCEPT_BATCH: usize = 5000;

/// A placed fact, as the wizard shows it.
#[derive(Clone, Debug, Serialize)]
pub struct Fact {
    /// The proposal.
    pub id: MemoryId,
    /// Text.
    pub text: String,
    /// Labels.
    pub labels: Vec<Label>,
    /// Why it landed here.
    pub why: Vec<String>,
    /// The default answer for an Ask card: `delete`, `replace`, or none.
    pub suggest: Option<&'static str>,
    /// `update` or `conflict`, with the memory it concerns.
    pub flag: Option<&'static str>,
    /// The memory it updates, conflicts with or replaces.
    pub other: Option<Other>,
}

/// The memory a fact updates or conflicts with.
#[derive(Clone, Debug, Serialize)]
pub struct Other {
    /// Id (`None` when it was not stored: an earlier candidate dropped by the daemon).
    pub id: Option<MemoryId>,
    /// Text.
    pub text: String,
}

/// What quick setup did.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Outcome {
    /// Counts (`locked`, `ready`, `ask`, `set_aside`, `skipped`).
    pub counts: QuickCounts,
    /// Locked as sensitive, by label group (most sensitive first).
    pub locked_by: Vec<(String, usize)>,
    /// Locked facts (accepted).
    pub locked: Vec<Fact>,
    /// Ready facts (accepted).
    pub ready: Vec<Fact>,
    /// Facts that need the owner (proposed).
    pub ask: Vec<Fact>,
    /// Summaries of past chats (proposed, not asked about).
    pub set_aside: Vec<Fact>,
    /// Held memories replaced by a fact repairing their subject.
    pub replaced: usize,
}

/// The default protected label for "Sensitive": the fact's own, else `pii`.
pub fn sensitive_default(labels: &[Label]) -> String {
    labels
        .iter()
        .find(|l| is_protected(l.as_str()))
        .map_or_else(|| "pii".into(), |l| l.as_str().to_owned())
}

/// The default general label for "Fine": the fact's own, else `preferences`.
pub fn fine_default(labels: &[Label]) -> String {
    labels
        .iter()
        .find(|l| is_canonical(l.as_str()) && !is_protected(l.as_str()))
        .map_or_else(|| "preferences".into(), |l| l.as_str().to_owned())
}

/// What the space holds, and whether each candidate was rejected before (read-only).
async fn known(dir: &Path, cands: &[Candidate]) -> Result<(Vec<Known>, Vec<bool>)> {
    crate::client::flush_if_running(dir).await?;
    let cfg = crate::unlock::config(dir)?;
    let v = crate::unlock::open_vault(dir).await?;
    let sp = crate::unlock::space(&cfg, &v);
    let st = v.state(&sp).context("space not found")?;
    let known = st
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
    Ok((known, rejected))
}

/// Run quick setup on `cands` (the candidates that are the owner's). `names`: the owner's
/// names (a fact whose subject is another person is asked about).
pub async fn run(
    dir: &Path,
    owner: &mut Owner,
    cands: &[Candidate],
    names: &[String],
    veto: &dyn Veto,
    item: impl Fn(&Candidate, &[Label]) -> ImportItem,
) -> Result<Outcome> {
    let (known, rejected) = known(dir, cands).await?;
    let planned = plan(cands, &known, &rejected, &[], names, veto);
    // Propose everything placed, with the triage's labels.
    let placed: Vec<usize> = (0..cands.len())
        .filter(|&i| planned[i].placed.is_some())
        .collect();
    let mut ids: Vec<Option<MemoryId>> = vec![None; cands.len()];
    for chunk in placed.chunks(BATCH) {
        let items: Vec<ImportItem> = chunk
            .iter()
            .map(|&i| {
                let p = planned[i].placed.as_ref().map(|p| p.labels.clone());
                item(&cands[i], &p.unwrap_or_default())
            })
            .collect();
        let r = owner.call(json!({"op": "import", "items": items})).await?;
        let got: Vec<Option<MemoryId>> =
            serde_json::from_value(r["item_ids"].clone()).context("import ids")?;
        for (&i, id) in chunk.iter().zip(got) {
            ids[i] = id;
        }
    }
    let mut out = Outcome::default();
    let mut accept = Vec::new();
    for (i, p) in planned.iter().enumerate() {
        let (Some(pl), Some(id)) = (&p.placed, ids[i]) else {
            out.counts.skipped += 1;
            continue;
        };
        let other = p.dup.target().map(|r| Other {
            id: r.memory.or_else(|| r.cand.and_then(|j| ids[j])),
            text: r.text.clone(),
        });
        let flag = match p.dup {
            Dup::Update(_) => Some("update"),
            Dup::Conflict(_) => Some("conflict"),
            _ => None,
        };
        let f = Fact {
            id,
            text: cands[i].text.clone(),
            labels: pl.labels.clone(),
            why: pl.why.clone(),
            suggest: match pl.suggest {
                Suggest::Delete => Some("delete"),
                Suggest::Replace => Some("replace"),
                Suggest::None => None,
            },
            flag,
            other: other.filter(|_| flag.is_some() || p.supersedes.is_some()),
        };
        match pl.group {
            Group::Locked | Group::Ready => {
                accept.push(QuickAccept {
                    memory_id: id,
                    supersedes: p.supersedes,
                });
                out.replaced += usize::from(p.supersedes.is_some());
                if pl.group == Group::Locked {
                    out.counts.locked += 1;
                    out.locked.push(f);
                } else {
                    out.counts.ready += 1;
                    out.ready.push(f);
                }
            }
            Group::Ask => {
                out.counts.ask += 1;
                out.ask.push(f);
            }
            Group::SetAside => {
                out.counts.set_aside += 1;
                out.set_aside.push(f);
            }
        }
    }
    let mut by: std::collections::BTreeMap<(usize, String), usize> = Default::default();
    for f in &out.locked {
        *by.entry(group_rank(&group_of(&f.labels))).or_default() += 1;
    }
    out.locked_by = by.into_iter().map(|((_, g), n)| (g, n)).collect();
    // The owner's choice of quick setup, then Tabelion's placements (ADR-0024).
    let mut first = true;
    for chunk in accept.chunks(ACCEPT_BATCH.max(1)) {
        owner
            .call(json!({"op": "quick_setup", "accept": chunk,
                "counts": if first { out.counts } else { QuickCounts::default() }}))
            .await?;
        first = false;
    }
    if accept.is_empty() {
        owner
            .call(json!({"op": "quick_setup", "accept": [], "counts": out.counts}))
            .await?;
    }
    Ok(out)
}

/// The wizard's summary line ("Found N facts. X locked as sensitive (…). Y ready to use. Z
/// need you.").
pub fn summary(o: &Outcome) -> String {
    let c = &o.counts;
    let found = c.locked + c.ready + c.ask + c.set_aside;
    let by: Vec<String> = o
        .locked_by
        .iter()
        .map(|(g, n)| format!("{g} {n}"))
        .collect();
    let mut s = format!(
        "Found {found} facts. {} locked as sensitive{}. {} ready to use. {} need you.",
        c.locked,
        if by.is_empty() {
            String::new()
        } else {
            format!(" ({})", by.join(", "))
        },
        c.ready,
        c.ask
    );
    if c.set_aside > 0 {
        s.push_str(&format!(
            " {} {} of past chats set aside.",
            c.set_aside,
            if c.set_aside == 1 {
                "summary"
            } else {
                "summaries"
            }
        ));
    }
    if c.skipped > 0 {
        s.push_str(&format!(" {} skipped as duplicates.", c.skipped));
    }
    if o.replaced > 0 {
        s.push_str(&format!(" {} replaced an older wording.", o.replaced));
    }
    s
}

fn flush() -> Result<()> {
    std::io::stdout().flush()?;
    Ok(())
}

/// Ask a label on the terminal, `default` on an empty line.
fn label(input: &mut dyn Input, prompt: &str, default: &str) -> Result<Option<Vec<Label>>> {
    print!("{prompt} [{default}]: ");
    flush()?;
    let Some(line) = input.line()? else {
        return Ok(None);
    };
    let line = if line.trim().is_empty() {
        default.to_owned()
    } else {
        line
    };
    match crate::args::parse_labels(&line) {
        Ok(l) if !l.is_empty() => Ok(Some(l)),
        _ => {
            println!("{}", yellow("not a label; left for later"));
            Ok(None)
        }
    }
}

/// The Ask cards on a terminal, one at a time. Returns how many were decided.
pub async fn ask(owner: &mut Owner, facts: &[Fact], input: &mut dyn Input) -> Result<usize> {
    let mut decided = 0;
    for (n, f) in facts.iter().enumerate() {
        println!();
        println!(
            "[{}/{}] {}  {}",
            n + 1,
            facts.len(),
            clean(&f.text),
            dim(&format!("({})", clean(&f.why.join("; "))))
        );
        if let Some(o) = &f.other {
            println!("  {} {}", dim("before:"), clean(&o.text));
        }
        let update = f.flag.is_some() && f.other.as_ref().is_some_and(|o| o.id.is_some());
        let def = match f.suggest {
            Some("delete") => 'd',
            Some("replace") if update => 'p',
            _ if update => 'o',
            _ => 'l',
        };
        print!(
            "{} ",
            dim(&format!(
                "s sensitive · f fine · d delete{} · l decide the rest later{}",
                if update {
                    " · p replace · b keep both · o keep old"
                } else {
                    ""
                },
                match def {
                    'd' => " (Enter: delete)",
                    'p' => " (Enter: replace)",
                    'o' => " (Enter: keep old)",
                    _ => "",
                }
            ))
        );
        flush()?;
        let Some(k) = input.key()? else {
            println!();
            break;
        };
        let k = match k {
            b'\r' | b'\n' => def as u8,
            k => k.to_ascii_lowercase(),
        };
        let op = match k {
            b's' => {
                println!("sensitive");
                let Some(l) = label(
                    input,
                    "Which protected label",
                    &sensitive_default(&f.labels),
                )?
                else {
                    continue;
                };
                if !l.iter().any(|x| is_protected(x.as_str())) {
                    println!("{}", yellow("that label isn't protected; left for later"));
                    continue;
                }
                json!({"op": "accept", "memory_id": f.id, "labels": l})
            }
            b'f' => {
                println!("fine");
                let Some(l) = label(input, "Label", &fine_default(&f.labels))? else {
                    continue;
                };
                json!({"op": "accept", "memory_id": f.id, "labels": l})
            }
            b'd' | b'o' => {
                println!("{}", if k == b'd' { "delete" } else { "keep old" });
                json!({"op": "reject", "memory_id": f.id})
            }
            b'p' if update => {
                println!("replace");
                json!({"op": "replace", "memory_id": f.id,
                    "old_id": f.other.as_ref().and_then(|o| o.id)})
            }
            b'b' if update => {
                println!("keep both");
                json!({"op": "accept", "memory_id": f.id})
            }
            b'l' | b'q' | 0x03 | 0x04 | 0x1b => {
                println!("later");
                break;
            }
            _ => {
                println!("{}", dim("left for later"));
                continue;
            }
        };
        match owner.call(op).await {
            Ok(_) => decided += 1,
            Err(e) => println!("{} {e:#}", yellow("not done:")),
        }
    }
    let left = facts.len() - decided;
    if left > 0 {
        println!(
            "{left} left for later: proposed, owner only, served to no agent. tabelion review"
        );
    } else if decided > 0 {
        println!("{}", green("All done."));
    }
    Ok(decided)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(xs: &[&str]) -> Vec<Label> {
        xs.iter().map(|x| Label::new(*x).expect("label")).collect()
    }

    #[test]
    fn defaults_for_the_two_answers() {
        assert_eq!(sensitive_default(&l(&["food", "health"])), "health");
        assert_eq!(sensitive_default(&l(&["food"])), "pii");
        assert_eq!(fine_default(&l(&["health", "travel"])), "travel");
        assert_eq!(fine_default(&l(&[])), "preferences");
    }

    #[test]
    fn the_summary_reads_like_the_wizard() {
        let o = Outcome {
            counts: QuickCounts {
                locked: 3,
                ready: 9,
                ask: 2,
                set_aside: 4,
                skipped: 1,
            },
            locked_by: vec![("health".into(), 2), ("finance".into(), 1)],
            ..Outcome::default()
        };
        assert_eq!(
            summary(&o),
            "Found 18 facts. 3 locked as sensitive (health 2, finance 1). 9 ready to use. \
2 need you. 4 summaries of past chats set aside. 1 skipped as duplicates."
        );
    }
}
