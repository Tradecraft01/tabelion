//! Interactive review (FRICTION-LOG 2026-11-05, SPEC-05b): `tabelion review` on a terminal walks
//! the waiting proposals one key each: **a** accept, **r** reject, **l** accept with other
//! labels, **s**/space skip, **q** quit; **A**/**R** accept/reject the rest of the current
//! label group (after a `y`); **t** tags the proposal's whole conversation as me / another
//! person / role-play (the latter two reject its waiting proposals, so nothing about someone
//! else stays in the owner's space). Proposals are grouped by their most sensitive label
//! (`pii > health > finance > family > contact > other`). The data is unlocked once and one
//! owner connection carries every decision.
//!
//! A proposal that likely duplicates or conflicts with another memory gets three more keys
//! (SPEC-09 §7b.1): **o** keep the old one (the new one is rejected), **p** replace it, **b**
//! keep both (accept). Enter takes the default: replace for an update that adds information,
//! keep the old one otherwise.
//!
//! `tabelion review session` does the same off a terminal, reading keys from stdin (whitespace
//! between keys is ignored; after `l` or `t o` the next line is the labels or the name).

use std::io::{IsTerminal, Write};
use std::path::Path;

use anyhow::Result;
use serde_json::json;
use tabelion_core::import::attribution::Tag;
use tabelion_core::import::sensitivity::{group_of, group_rank};
use tabelion_core::import::{adds_content, Likely};
use tabelion_core::{Label, MemoryId, MemoryStatus};

use crate::args::{parse_labels, Args};
use crate::client::Owner;
use crate::keys::{confirm, stdin_input, Input};
use crate::memories::display_source;
use crate::ui::{clean, dim, green, short, yellow};

/// What a key means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// `a`
    Accept,
    /// `r`
    Reject,
    /// `A`: the rest of this label group.
    AcceptGroup,
    /// `R`: the rest of this label group.
    RejectGroup,
    /// `l`: accept with other labels.
    Relabel,
    /// `t`: tag the conversation.
    Tag,
    /// `s` or space.
    Skip,
    /// `q`, Ctrl-C, Ctrl-D, Esc.
    Quit,
    /// `?` or `h`.
    Help,
    /// Enter: the default action (for a likely duplicate or a conflict).
    Enter,
    /// `o`: keep the old one (reject this one).
    KeepOld,
    /// `p`: replace the old one with this one.
    Replace,
    /// `b`: keep both (accept this one).
    Both,
    /// Anything else.
    Other,
}

/// Map one input byte to a [`Key`].
pub fn key_of(b: u8) -> Key {
    match b {
        b'a' => Key::Accept,
        b'r' => Key::Reject,
        b'A' => Key::AcceptGroup,
        b'R' => Key::RejectGroup,
        b'l' | b'L' => Key::Relabel,
        b't' | b'T' => Key::Tag,
        b's' | b'S' | b' ' | b'n' | b'N' => Key::Skip,
        b'q' | b'Q' | 0x03 | 0x04 | 0x1b => Key::Quit,
        b'?' | b'h' | b'H' => Key::Help,
        b'\r' | b'\n' => Key::Enter,
        b'o' | b'O' => Key::KeepOld,
        b'p' | b'P' => Key::Replace,
        b'b' | b'B' => Key::Both,
        _ => Key::Other,
    }
}

const KEYS: &str = "a accept · r reject · l other labels · A/R the rest of this group · \
t whose is this conversation · s skip · q quit";

/// One proposal as shown.
struct Item {
    id: MemoryId,
    labels: Vec<Label>,
    group: String,
    text: String,
    from: String,
    origin: Option<String>,
    confidence: f32,
    /// Likely duplicate of, or conflict with, another memory (SPEC-08 §5).
    dup: Option<(Likely, crate::review::Other)>,
    done: bool,
}

fn labels_str(l: &[Label]) -> String {
    if l.is_empty() {
        "-".into()
    } else {
        l.iter().map(Label::as_str).collect::<Vec<_>>().join(",")
    }
}

/// Counts for the closing line.
#[derive(Default)]
struct Tally {
    accepted: usize,
    relabelled: usize,
    rejected: usize,
    skipped: usize,
}

/// Whether bare `tabelion review` should be the session (stdin and stdout are a terminal).
pub fn on_terminal() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// `tabelion review [--label X] [--from SOURCE] [--by-label]` on a terminal, or
/// `tabelion review session`.
pub async fn session(dir: &Path, a: &Args, max_pos: usize) -> Result<()> {
    a.only(&["label", "from", "by-label"], max_pos)?;
    let label = crate::review::label_flag(a)?;
    // One unlock for the whole batch: read everything we will show now.
    let mut items: Vec<Item> = {
        let cfg = crate::unlock::config(dir)?;
        let v = crate::unlock::open_vault(dir).await?;
        let st = v
            .state(&crate::unlock::space(&cfg, &v))
            .ok_or_else(|| anyhow::anyhow!("space not found"))?;
        let accepted: Vec<(MemoryId, &str)> = st
            .memories
            .values()
            .filter(|m| m.status == MemoryStatus::Accepted)
            .filter_map(|m| Some((m.id, m.content.as_deref()?)))
            .collect();
        let waiting = crate::review::pending(st);
        let mut flags = crate::review::likely_flags(&accepted, &waiting);
        waiting
            .iter()
            .copied()
            .filter(|m| crate::review::matches(m, label.as_ref(), a.flag("from")))
            .map(|m| {
                let text = m.content.clone().unwrap_or_default();
                Item {
                    id: m.id,
                    group: group_of(&m.labels),
                    labels: m.labels.clone(),
                    dup: flags.remove(&m.id),
                    from: display_source(&cfg, m),
                    origin: m.provenance.origin_ref.clone(),
                    confidence: m.confidence,
                    text,
                    done: false,
                }
            })
            .collect()
    };
    if items.is_empty() {
        println!("Nothing waiting for review.");
        return Ok(());
    }
    // Within a group: likely duplicates and conflicts last, then lower confidence later
    // (SPEC-08 §5, §6); otherwise the waiting order.
    items.sort_by(|a, b| {
        group_rank(&a.group)
            .cmp(&group_rank(&b.group))
            .then(a.dup.is_some().cmp(&b.dup.is_some()))
            .then(b.confidence.total_cmp(&a.confidence))
    });
    let mut owner = Owner::open(dir).await?;
    let mut input = stdin_input();
    run(&mut items, &mut owner, input.as_mut()).await
}

/// A likely duplicate that adds information: the default is to replace the old one.
fn update(it: &Item) -> bool {
    matches!(&it.dup, Some((Likely::Duplicate, o)) if adds_content(&it.text, &o.text))
}

fn flush() -> Result<()> {
    std::io::stdout().flush()?;
    Ok(())
}

async fn decide(owner: &mut Owner, it: &Item, accept: bool, labels: Option<&[Label]>) -> bool {
    let op = if accept {
        json!({"op": "accept", "memory_id": it.id, "labels": labels})
    } else {
        json!({"op": "reject", "memory_id": it.id})
    };
    match owner.call(op).await {
        Ok(_) => true,
        Err(e) => {
            println!("{} {e:#}", yellow("not done:"));
            false
        }
    }
}

async fn run(items: &mut [Item], owner: &mut Owner, input: &mut dyn Input) -> Result<()> {
    let n = items.len();
    let mut t = Tally::default();
    println!("{n} waiting for review, grouped by label. {}", dim(KEYS));
    let mut i = 0;
    let mut group = String::new();
    while i < n {
        if items[i].done {
            i += 1;
            continue;
        }
        if items[i].group != group {
            group = items[i].group.clone();
            let left = items.iter().filter(|x| !x.done && x.group == group).count();
            println!();
            println!("── {group}: {left} waiting ──");
        }
        let it = &items[i];
        println!();
        println!(
            "[{}/{n}] {}  {}  from {}  conf {:.1}{}",
            i + 1,
            short(&it.id),
            labels_str(&it.labels),
            it.from,
            it.confidence,
            match &it.dup {
                None => String::new(),
                Some((Likely::Duplicate, o)) if update(it) =>
                    format!("  {}", yellow(&format!("updates {}", short(&o.id)))),
                Some((Likely::Duplicate, o)) => format!(
                    "  {}",
                    yellow(&format!("likely duplicate of {}", short(&o.id)))
                ),
                Some((Likely::Conflict, o)) =>
                    format!("  {}", yellow(&format!("conflicts with {}", short(&o.id)))),
            }
        );
        println!("  {}", clean(&it.text));
        if let Some((_, o)) = &it.dup {
            println!("  {} {}", dim("before:"), clean(&o.text));
        }
        print!(
            "{} ",
            dim(match &it.dup {
                Some(_) if update(it) =>
                    "o keep old · p replace (Enter) · b keep both · [a/r/l/s/q]",
                Some(_) => "o keep old (Enter) · p replace · b keep both · [a/r/l/s/q]",
                None => "[a/r/l/A/R/t/s/q]",
            })
        );
        flush()?;
        let Some(b) = input.key()? else {
            println!();
            break;
        };
        match key_of(b) {
            k @ (Key::Accept | Key::Reject) => {
                let accept = k == Key::Accept;
                if decide(owner, &items[i], accept, None).await {
                    items[i].done = true;
                    if accept {
                        t.accepted += 1;
                        println!("{} ({})", green("accepted"), labels_str(&items[i].labels));
                    } else {
                        t.rejected += 1;
                        println!("{}", yellow("rejected (text destroyed; imports skip it)"));
                    }
                }
                i += 1;
            }
            k @ (Key::AcceptGroup | Key::RejectGroup) => {
                let accept = k == Key::AcceptGroup;
                // Accepting the rest leaves likely duplicates and conflicts waiting (their
                // default is skip); rejecting the rest includes them.
                let rest: Vec<usize> = (i..n)
                    .filter(|&j| !items[j].done && items[j].group == group)
                    .filter(|&j| !accept || items[j].dup.is_none())
                    .collect();
                print!(
                    "{} {} proposals in {group}{}? [y/N] ",
                    if accept { "Accept" } else { "Reject" },
                    rest.len(),
                    if accept {
                        " (agents granted these labels can then read them)"
                    } else {
                        " (their text is destroyed)"
                    }
                );
                flush()?;
                if !confirm(input)? {
                    println!("no");
                    continue;
                }
                println!("y");
                for j in rest {
                    if decide(owner, &items[j], accept, None).await {
                        items[j].done = true;
                        if accept {
                            t.accepted += 1;
                        } else {
                            t.rejected += 1;
                        }
                    }
                }
                println!(
                    "{} the rest of {group}",
                    if accept {
                        green("accepted")
                    } else {
                        yellow("rejected")
                    }
                );
            }
            Key::Relabel => {
                println!("l");
                print!(
                    "Labels for it (comma-separated; now {}; empty line = back): ",
                    labels_str(&items[i].labels)
                );
                flush()?;
                let Some(line) = input.line()? else {
                    break;
                };
                let labels = match parse_labels(&line) {
                    Ok(l) if !l.is_empty() => l,
                    Ok(_) => continue,
                    Err(e) => {
                        println!("{} {e:#}", yellow("not valid:"));
                        continue;
                    }
                };
                if decide(owner, &items[i], true, Some(&labels)).await {
                    items[i].done = true;
                    t.relabelled += 1;
                    println!("{} ({})", green("accepted"), labels_str(&labels));
                }
                i += 1;
            }
            Key::Tag => {
                println!("t");
                let Some(origin) = items[i].origin.clone() else {
                    println!("{}", dim("this proposal has no conversation to tag"));
                    continue;
                };
                let same: Vec<usize> = (0..n)
                    .filter(|&j| !items[j].done && items[j].origin.as_deref() == Some(&origin))
                    .collect();
                print!(
                    "Whose is conversation {} ({} waiting)? m me · o another person · p role-play · other key = back ",
                    crate::ui::excerpt(&origin, 12),
                    same.len()
                );
                flush()?;
                let (who, tag) = match input.key()? {
                    Some(b'm' | b'M') => {
                        println!("me");
                        continue;
                    }
                    Some(b'o' | b'O') => {
                        print!("o\nTheir name (optional): ");
                        flush()?;
                        let name: String =
                            input.line()?.unwrap_or_default().chars().take(64).collect();
                        let who = if name.is_empty() {
                            "another person".to_owned()
                        } else {
                            clean(&name)
                        };
                        (who, Tag::Other(name))
                    }
                    Some(b'p' | b'P') => {
                        println!("p");
                        ("a role-play".to_owned(), Tag::RolePlay)
                    }
                    _ => {
                        println!();
                        continue;
                    }
                };
                print!(
                    "Reject its {} waiting proposals so nothing about {who} stays here? [y/N] ",
                    same.len()
                );
                flush()?;
                if !confirm(input)? {
                    println!("no");
                    continue;
                }
                println!("y");
                for j in same {
                    if decide(owner, &items[j], false, None).await {
                        items[j].done = true;
                        t.rejected += 1;
                    }
                }
                // Remembered, so a re-import drops this conversation without asking.
                if let Err(e) =
                    crate::import_cmd::save_decisions(owner, &[(origin.clone(), tag)]).await
                {
                    println!("{} {e:#}", yellow("not remembered for re-imports:"));
                }
                println!(
                    "{}",
                    yellow(&format!("rejected: the conversation is {who}'s"))
                );
            }
            Key::Skip => {
                t.skipped += 1;
                println!("skipped");
                i += 1;
            }
            Key::Quit => {
                println!("q");
                break;
            }
            k @ (Key::Enter | Key::KeepOld | Key::Replace | Key::Both)
                if items[i].dup.is_some() =>
            {
                let choice = match k {
                    Key::Enter if update(&items[i]) => Key::Replace,
                    Key::Enter => Key::KeepOld,
                    k => k,
                };
                let done = match choice {
                    Key::Replace => {
                        let old = items[i].dup.as_ref().map(|(_, o)| o.id);
                        match owner
                            .call(json!({"op": "replace", "memory_id": items[i].id, "old_id": old}))
                            .await
                        {
                            Ok(_) => {
                                t.accepted += 1;
                                println!("{}", green("replaced the old one"));
                                true
                            }
                            Err(e) => {
                                println!("{} {e:#}", yellow("not done:"));
                                false
                            }
                        }
                    }
                    Key::Both => {
                        let ok = decide(owner, &items[i], true, None).await;
                        if ok {
                            t.accepted += 1;
                            println!("{}", green("kept both"));
                        }
                        ok
                    }
                    _ => {
                        let ok = decide(owner, &items[i], false, None).await;
                        if ok {
                            t.rejected += 1;
                            println!("{}", yellow("kept the old one (this one rejected)"));
                        }
                        ok
                    }
                };
                items[i].done = done;
                i += 1;
            }
            Key::Help | Key::Other | Key::Enter | Key::KeepOld | Key::Replace | Key::Both => {
                println!("{}", dim(KEYS))
            }
        }
    }
    let left = items.iter().filter(|x| !x.done).count();
    println!();
    println!(
        "Accepted {}, relabelled {}, rejected {}, skipped {}; {left} still waiting.",
        t.accepted, t.relabelled, t.rejected, t.skipped
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_map_to_actions_and_ctrl_c_quits() {
        assert_eq!(key_of(b'a'), Key::Accept);
        assert_eq!(key_of(b'A'), Key::AcceptGroup);
        assert_eq!(key_of(b'r'), Key::Reject);
        assert_eq!(key_of(b'R'), Key::RejectGroup);
        assert_eq!(key_of(b'l'), Key::Relabel);
        assert_eq!(key_of(b't'), Key::Tag);
        assert_eq!(key_of(b' '), Key::Skip);
        assert_eq!(key_of(b's'), Key::Skip);
        for q in [b'q', 0x03, 0x04, 0x1b] {
            assert_eq!(key_of(q), Key::Quit, "{q:#x}");
        }
        assert_eq!(key_of(b'?'), Key::Help);
        assert_eq!(key_of(b'x'), Key::Other);
        assert_eq!(
            key_of(b'\r'),
            Key::Enter,
            "Enter: skip for a likely duplicate"
        );
    }

    #[test]
    fn a_stream_skips_whitespace_between_keys_and_reads_label_lines() {
        let mut s = crate::keys::Stream {
            r: std::io::Cursor::new(&b" a\n r l\nfood, health\n\nq"[..]),
        };
        assert_eq!(s.key().expect("k"), Some(b'a'));
        assert_eq!(s.key().expect("k"), Some(b'r'));
        assert_eq!(s.key().expect("k"), Some(b'l'));
        assert_eq!(s.line().expect("l").as_deref(), Some("food, health"));
        assert_eq!(s.key().expect("k"), Some(b'q'));
        assert_eq!(s.key().expect("k"), None);
    }
}
