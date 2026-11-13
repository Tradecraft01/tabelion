//! `tabelion import` (SPEC-05, SPEC-05b): an export becomes proposals. Parsing, extraction,
//! labelling and attribution run here, on the device (a model, if any, is a local one); nothing
//! is written by this process. Proposals go to the daemon, the single writer.
//!
//! Memory sections (the v2 memories file, ChatGPT's saved memories) are the primary source;
//! conversations, in every export, are read only with `--conversations` (SPEC-05b review). Candidates are grouped by origin; groups that look like
//! another person ("possibly more than one person") are asked about on a terminal or held back
//! (`--tag REF=me|other:NAME|roleplay` decides them); only groups that are the owner's are sent.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::json;
use tabelion_core::import::attribution::{detect, Flag, Group, Tag};
use tabelion_core::import::extract2::{
    conversation_candidates_counted, memory_candidates_counted, Drops, Extractor,
};
use tabelion_core::import::sensitivity::{group_of, group_rank, SensitiveLabeler};
use tabelion_core::import::{
    self, extract, extract_memories, normalize, Candidate, Layout, Source,
};
use tabelion_door::ImportItem;

use crate::adapters::{self, Choice};
use crate::args::{tilde, usage, Args};
use crate::client::Owner;
use crate::keys::{stdin_input, Input};
use crate::ui::{clean, dim, excerpt, yellow};

/// The extractor in use, and the note to show when it fell back.
type Chosen = (Box<dyn Extractor>, Option<String>);
/// One extraction over the chosen extractor.
type ExtractFn<'a> = dyn FnMut(&dyn Extractor) -> Result<Vec<Candidate>, import::ImportError> + 'a;

/// Candidates per daemon call.
const BATCH: usize = 500;

fn parse_tags(a: &Args) -> Result<Vec<(String, Tag)>> {
    a.flag_all("tag")
        .into_iter()
        .map(|t| {
            let (r, v) = t.split_once('=').ok_or_else(|| {
                usage(format!(
                    "--tag {t:?}: use REF=me, REF=other:NAME or REF=roleplay"
                ))
            })?;
            let tag = Tag::parse(v)
                .ok_or_else(|| usage(format!("--tag {t:?}: use me, other:NAME or roleplay")))?;
            Ok((r.trim().to_owned(), tag))
        })
        .collect()
}

/// The origin a `--tag` reference names: exact, or a unique prefix of ≥ 4 characters.
fn resolve<'a>(r: &str, origins: &'a [String]) -> Result<&'a String> {
    if let Some(o) = origins.iter().find(|o| *o == r) {
        return Ok(o);
    }
    let m: Vec<&String> = origins.iter().filter(|o| o.starts_with(r)).collect();
    match m.as_slice() {
        [one] if r.len() >= 4 => Ok(one),
        [] => Err(usage(format!(
            "--tag {r}: nothing from that conversation in this import"
        ))),
        _ => Err(usage(format!(
            "--tag {r}: matches several; give more characters"
        ))),
    }
}

/// How far an import got, for the note when it fails.
#[derive(Default)]
struct Progress {
    /// Arguments were valid and reading began.
    started: bool,
    /// Proposals this import added before it stopped.
    proposed: usize,
}

/// `tabelion import PATH [--from chatgpt|claude] [--conversations] [--extractor auto|heuristic|ollama] [--tag REF=…]… [--dry-run]`
///
/// If it fails after reading began, it says what is in the review queue, so earlier
/// imports' proposals aren't mistaken for this one's (FRICTION 2026-11-10).
pub async fn import(dir: &Path, a: &Args) -> Result<()> {
    let mut p = Progress::default();
    let r = run(dir, a, &mut p).await;
    if r.is_err() && p.started {
        match waiting(dir).await {
            Ok(n) => println!("{}", failed_note(p.proposed, n)),
            Err(e) => tracing::info!(error = %e, "cannot count proposals after a failed import"),
        }
    }
    r
}

/// The note after a failed import: what this import added, and what was already waiting.
fn failed_note(proposed: usize, waiting: usize) -> String {
    let older = waiting.saturating_sub(proposed);
    let this = if proposed == 0 {
        "Nothing from this import was added.".to_owned()
    } else {
        format!("{proposed} candidates from this import were proposed before it stopped.")
    };
    match older {
        0 => this,
        n => format!(
            "{this} {n} older candidate{} still waiting from earlier imports or agents (tabelion review).",
            if n == 1 { " is" } else { "s are" }
        ),
    }
}

/// Proposals waiting for review now.
async fn waiting(dir: &Path) -> Result<usize> {
    let cfg = crate::unlock::config(dir)?;
    let v = crate::unlock::open_vault(dir).await?;
    let st = v
        .state(&crate::unlock::space(&cfg, &v))
        .context("space not found")?;
    Ok(crate::review::pending(st).len())
}

async fn run(dir: &Path, a: &Args, so_far: &mut Progress) -> Result<()> {
    a.only(
        &[
            "from",
            "conversations",
            "extractor",
            "tag",
            "verbose",
            "dry-run",
            "quick",
            "json",
        ],
        2,
    )?;
    let dry = a.has("dry-run");
    let quick = a.has("quick");
    let json_out = a.has("json");
    if json_out && !quick {
        return Err(usage("--json goes with --quick"));
    }
    if quick && dry {
        return Err(usage("--quick and --dry-run: use one"));
    }
    adapters::set_verbose(a.has("verbose"));
    let path = PathBuf::from(a.need(1, "the export (manifest.json, its folder, or a .zip)")?);
    let from = a
        .flag("from")
        .map(|s| {
            Source::parse(s).ok_or_else(|| usage(format!("--from {s:?}: use chatgpt or claude")))
        })
        .transpose()?;
    let choice = Choice::parse(a.flag("extractor").unwrap_or("auto"))?;
    let tags = parse_tags(a)?;
    let want_conv = a.has("conversations");
    crate::unlock::config(dir)?;
    so_far.started = true;

    let labeler = SensitiveLabeler;
    // The extractor is chosen on first use (a v1 export never needs one).
    let ex: RefCell<Option<Chosen>> = RefCell::new(None);
    let with_ex = |f: &mut ExtractFn<'_>| {
        let mut slot = ex.borrow_mut();
        if slot.is_none() {
            *slot = Some(
                adapters::extractor(choice)
                    .map_err(|e| import::ImportError::Extractor(format!("{e:#}")))?,
            );
        }
        let (e, _) = slot.as_ref().ok_or(import::ImportError::Unknown)?;
        f(e.as_ref())
    };
    let cands: RefCell<Vec<Candidate>> = RefCell::new(Vec::new());
    let drops: RefCell<Drops> = RefCell::new(Drops::default());
    // Each memories file's document subject, presumed the owner (SPEC-08 review D).
    let subjects: RefCell<Vec<(String, String)>> = RefCell::new(Vec::new());
    let progress = std::cell::Cell::new(0usize);
    let tty = std::io::IsTerminal::is_terminal(&std::io::stderr());
    let model_err = |e: tabelion_core::import::extract2::ExtractError| {
        import::ImportError::Extractor(e.to_string())
    };
    let read = import::read_any(
        &path,
        from,
        want_conv,
        |src, c, v2| {
            if !v2 {
                // v1 exports: the deterministic extractor, as in SPEC-05.
                cands.borrow_mut().extend(extract(&c, src, &labeler));
                return Ok(());
            }
            progress.set(progress.get() + 1);
            if tty {
                eprint!("\rExtracting facts from conversation {}…", progress.get());
            }
            let v = with_ex(&mut |e| {
                conversation_candidates_counted(&c, e, &labeler, &mut drops.borrow_mut())
                    .map_err(model_err)
            })?;
            cands.borrow_mut().extend(v);
            Ok(())
        },
        |m| {
            if let Some(n) = tabelion_core::import::gate::Doc::new(&m.prose).document_subject() {
                subjects
                    .borrow_mut()
                    .push((format!("memories/{}", m.id), n.to_owned()));
            }
            let v = with_ex(&mut |e| {
                memory_candidates_counted(&m, e, &labeler, &mut drops.borrow_mut())
                    .map_err(model_err)
            })?;
            cands.borrow_mut().extend(v);
            Ok(())
        },
    )
    .with_context(|| format!("cannot import {}", tilde(&path)))?;
    if tty && progress.get() > 0 {
        eprintln!();
    }
    let ex = ex.into_inner();
    let subjects = subjects.into_inner();
    let mut cands = cands.into_inner();
    cands.extend(extract_memories(&read.v1_memories, read.source, &labeler));
    cands.extend(import::markdown::candidates(&read.markdown, &labeler));
    // Repeats across conversations count once.
    let mut seen = std::collections::HashSet::new();
    let found = cands.len();
    cands.retain(|c| seen.insert(normalize(&c.text)));
    let repeats = found - cands.len();

    describe_read(&read, want_conv);
    if let Some((e, warning)) = &ex {
        println!("Extractor: {}.", e.id());
        if let Some(w) = warning {
            eprintln!("{} {w}", yellow("note:"));
        }
    }
    if !dry {
        // What the extractor must tell the owner (a chunk that fell back to the heuristic).
        let d = drops.borrow();
        for n in &d.notes {
            println!("{} {}", yellow("note:"), crate::ui::clean(n));
        }
        if d.read > 0 {
            // SPEC-08 review I: nothing leaves the pipeline unrecorded.
            println!(
                "{} sentences read, {} accounted for{}.",
                d.read,
                d.accounted,
                if d.read > d.accounted {
                    format!(
                        "; {} not extracted (see them with --dry-run)",
                        d.read - d.accounted
                    )
                } else {
                    String::new()
                }
            );
        }
    }
    if cands.is_empty() && !dry {
        println!("Nothing in it looks like a fact about you; nothing was added.");
        return Ok(());
    }

    // Attribution: group by origin, flag incompatible identity facts, apply the owner's tags.
    let keys = attribution_keys(&cands);
    let mut order: Vec<String> = Vec::new();
    let mut by: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, o) in keys.into_iter().enumerate() {
        if !by.contains_key(&o) {
            order.push(o.clone());
        }
        by.entry(o).or_default().push(i);
    }
    let groups: Vec<Group<'_>> = order
        .iter()
        .map(|o| Group {
            origin: o.clone(),
            is_memories: o.starts_with("memories/") && !o.contains(ABOUT_KEY),
            facts: by[o].iter().map(|&i| cands[i].text.as_str()).collect(),
        })
        .collect();
    let mut flags = detect(&groups);
    // A memories file's facts about another person with a job of their own (SPEC-08).
    for o in &order {
        if o.contains(ABOUT_KEY) && !flags.iter().any(|f| &f.origin == o) {
            // The name as written in the export (the key is folded).
            let name = by[o]
                .first()
                .and_then(|&i| cands[i].text.split_whitespace().next())
                .unwrap_or("someone")
                .trim_matches(|c: char| !c.is_alphanumeric());
            flags.push(Flag {
                origin: o.clone(),
                reasons: vec![format!("about {name}, who has a job of their own")],
            });
        }
    }
    if dry {
        // Nothing below this point runs: no attribution prompt or decision, no proposal.
        // Stored decisions are not read (that needs the daemon): every flagged group is shown
        // as asked about first.
        let mut asked: Vec<Option<String>> = vec![None; cands.len()];
        for f in &flags {
            for &i in &by[&f.origin] {
                asked[i] = Some(f.reasons.join("; "));
            }
        }
        // A --tag on the memories file overrides "treating as you".
        let treated: Vec<String> = subjects
            .iter()
            .filter(|(o, _)| {
                !tags
                    .iter()
                    .any(|(r, t)| !matches!(t, Tag::Me) && resolve(r, &order).is_ok_and(|x| x == o))
            })
            .map(|(_, n)| n.clone())
            .collect();
        let veto = adapters::veto(choice);
        return crate::dry_run::report(
            dir,
            &cands,
            &drops.into_inner(),
            repeats,
            &asked,
            &treated,
            veto.as_ref(),
        )
        .await;
    }
    // Decisions made in an earlier import (or review `t`) apply without asking again.
    let mut owner = Owner::open(dir).await?;
    let mut decided: HashMap<String, Tag> = stored_decisions(&mut owner, &order).await?;
    let remembered = decided.len();
    let mut fresh: Vec<(String, Tag)> = Vec::new();
    for (r, t) in &tags {
        let o = resolve(r, &order)?.clone();
        decided.insert(o.clone(), t.clone());
        fresh.push((o, t.clone()));
    }
    let undecided: Vec<&Flag> = flags
        .iter()
        .filter(|f| !decided.contains_key(&f.origin))
        .collect();
    if !undecided.is_empty() && crate::review_session::on_terminal() {
        let mut input = stdin_input();
        for f in &undecided {
            if let Some(t) = ask(f, &by[&f.origin], &cands, input.as_mut())? {
                decided.insert(f.origin.clone(), t.clone());
                fresh.push((f.origin.clone(), t));
            }
        }
    }
    save_decisions(&mut owner, &fresh).await?;
    let flagged: std::collections::HashSet<&str> =
        flags.iter().map(|f| f.origin.as_str()).collect();
    let (mut send, mut held, mut others, mut roleplay) =
        (Vec::new(), Vec::new(), Vec::new(), 0usize);
    for o in &order {
        match decided.get(o) {
            Some(Tag::Me) => send.extend(by[o].iter().copied()),
            Some(Tag::Other(name)) => others.push((o.clone(), name.clone(), by[o].len())),
            Some(Tag::RolePlay) => roleplay += by[o].len(),
            None if flagged.contains(o.as_str()) => held.push(o.clone()),
            None => send.extend(by[o].iter().copied()),
        }
    }

    let mut yours: Vec<String> = Vec::new();
    for (o, n) in &subjects {
        if matches!(decided.get(o), None | Some(Tag::Me)) {
            yours.push(n.clone());
        }
    }
    if quick {
        for n in &yours {
            println!(
                "Treating '{}' as you (the memories file is about them; if not: --tag ...=other:NAME).",
                crate::ui::clean(n)
            );
        }
        // SPEC-09 §7: the name becomes one of the owner's stored names.
        if !yours.is_empty() {
            crate::me::add_names(&mut owner, &yours).await?;
        }
        let names: Vec<String> = serde_json::from_value(
            owner.call(json!({"op": "owner_names_get"})).await?["names"].clone(),
        )
        .unwrap_or_default();
        let sent: Vec<Candidate> = send.iter().map(|&i| cands[i].clone()).collect();
        let veto = adapters::veto(choice);
        let out =
            crate::quick::run(dir, &mut owner, &sent, &names, veto.as_ref(), import_item).await?;
        so_far.proposed =
            out.counts.locked + out.counts.ready + out.counts.ask + out.counts.set_aside;
        summary(&flags, &held, &others, roleplay, &by, &path, want_conv);
        if json_out {
            let held_n: usize = held.iter().map(|o| by[o].len()).sum();
            // SPEC-09 §8b.4: the app asks "Whose is this?" for each, then imports again.
            let whose: Vec<serde_json::Value> = held
                .iter()
                .map(|o| {
                    json!({
                        "origin": o,
                        "reasons": flags.iter().find(|f| &f.origin == o).map(|f| f.reasons.clone()).unwrap_or_default(),
                        "facts": by[o].iter().take(5).map(|&i| cands[i].text.clone()).collect::<Vec<_>>(),
                        "count": by[o].len(),
                    })
                })
                .collect();
            println!(
                "{}",
                json!({"quick": out, "summary": crate::quick::summary(&out),
                    "held": held_n, "whose": whose, "treated_as_you": yours})
            );
            return Ok(());
        }
        println!("{}", crate::quick::summary(&out));
        if !out.ask.is_empty() {
            if crate::review_session::on_terminal() {
                let mut input = stdin_input();
                crate::quick::ask(&mut owner, &out.ask, input.as_mut()).await?;
            } else {
                println!(
                    "{} wait for you: proposed, owner only, served to no agent. tabelion review",
                    out.ask.len()
                );
            }
        }
        println!(
            "{}",
            dim("Change any of this in Context, or with tabelion list / review.")
        );
        return Ok(());
    }
    let mut proposed_labels: Vec<String> = Vec::new();
    let (mut proposed, mut known, mut rejected) = (0usize, 0usize, 0usize);
    if !send.is_empty() {
        for chunk in send.chunks(BATCH) {
            let items: Vec<ImportItem> = chunk
                .iter()
                .map(|&i| import_item(&cands[i], &cands[i].labels))
                .collect();
            let r = owner.call(json!({"op": "import", "items": items})).await?;
            proposed += r["proposed"].as_array().map_or(0, Vec::len);
            so_far.proposed = proposed;
            known += r["duplicates"].as_u64().unwrap_or(0) as usize;
            rejected += r["rejected"].as_u64().unwrap_or(0) as usize;
        }
        proposed_labels = send.iter().map(|&i| group_of(&cands[i].labels)).collect();
    }
    println!(
        "{proposed} candidate memories proposed ({known} already known, {rejected} rejected before, {repeats} repeated in the export)."
    );
    for (o, n) in &subjects {
        if matches!(decided.get(o), None | Some(Tag::Me)) {
            println!(
                "Treating '{}' as you (the memories file is about them; if not: --tag {o}=other:NAME).",
                crate::ui::clean(n)
            );
        }
    }
    // SPEC-09 §7: the name becomes one of the owner's stored names, so a door save that says
    // "Aitor …" is the owner's (`tabelion me` shows and edits them).
    if !yours.is_empty() {
        crate::me::add_names(&mut owner, &yours).await?;
    }
    summary(&flags, &held, &others, roleplay, &by, &path, want_conv);
    if remembered > 0 {
        println!(
            "{}",
            dim(&format!(
                "{remembered} source(s) decided in an earlier import were not asked about again (ask again: tabelion review clear-attribution --yes)."
            ))
        );
    }
    if proposed > 0 {
        let mut count: BTreeMap<(usize, String), usize> = BTreeMap::new();
        for g in proposed_labels {
            *count.entry(group_rank(&g)).or_default() += 1;
        }
        let sensitive: Vec<String> = count
            .iter()
            .filter(|((rank, _), _)| *rank < tabelion_core::import::sensitivity::SENSITIVE.len())
            .map(|((_, g), n)| format!("{n} {g}"))
            .collect();
        if !sensitive.is_empty() {
            println!(
                "Sensitive: {}. Review them by group: tabelion review",
                sensitive.join(", ")
            );
        }
        println!("None of them is visible to any agent until you accept it: tabelion review");
    }
    Ok(())
}

/// The daemon's import item for a candidate, with `labels`.
fn import_item(c: &Candidate, labels: &[tabelion_core::Label]) -> ImportItem {
    ImportItem {
        content: c.text.clone(),
        labels: labels.to_vec(),
        source: c.provenance_source(),
        origin_ref: Some(c.origin_ref()),
        ts: c.message_ts,
        confidence: c.confidence,
        derivation: (c.derivation != extract::DERIVATION).then(|| c.derivation.clone()),
    }
}

/// Marks an attribution group of a memories file's facts about another person.
const ABOUT_KEY: &str = "#about:";

/// The attribution group of each candidate: its origin, or for a memories file's facts about
/// another named person with a job there, `memories/<id>#about:<name>` (only a grouping and
/// decision key: the proposal's `origin_ref` stays `memories/<id>`).
fn attribution_keys(cands: &[Candidate]) -> Vec<String> {
    let mut keys: Vec<String> = cands.iter().map(Candidate::origin_ref).collect();
    let mut memories: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, k) in keys.iter().enumerate() {
        if k.starts_with("memories/") {
            memories.entry(k.clone()).or_default().push(i);
        }
    }
    for (origin, idx) in memories {
        let texts: Vec<&str> = idx.iter().map(|&i| cands[i].text.as_str()).collect();
        for (&i, who) in idx
            .iter()
            .zip(tabelion_core::import::attribution::memories_others(&texts))
        {
            if let Some(w) = who {
                keys[i] = format!("{origin}{ABOUT_KEY}{w}");
            }
        }
    }
    keys
}

/// Attribution decisions stored for these origins (SPEC-05b review).
async fn stored_decisions(owner: &mut Owner, origins: &[String]) -> Result<HashMap<String, Tag>> {
    let mut out = HashMap::new();
    for chunk in origins.chunks(BATCH) {
        let r = owner
            .call(json!({"op": "attribution_get", "origins": chunk}))
            .await?;
        let Some(m) = r["decisions"].as_object() else {
            continue;
        };
        for (o, d) in m {
            let tag = match d["tag"].as_str() {
                Some("me") => Tag::Me,
                Some("roleplay") => Tag::RolePlay,
                Some("other") => Tag::Other(d["name"].as_str().unwrap_or_default().to_owned()),
                _ => continue,
            };
            out.insert(o.clone(), tag);
        }
    }
    Ok(out)
}

/// The wire form of a decision.
pub(crate) fn decision_json(origin: &str, t: &Tag) -> serde_json::Value {
    match t {
        Tag::Me => json!({"origin": origin, "tag": "me"}),
        Tag::RolePlay => json!({"origin": origin, "tag": "roleplay"}),
        Tag::Other(name) => json!({"origin": origin, "tag": "other", "name": name}),
    }
}

/// Persist decisions so a re-import doesn't ask again.
pub(crate) async fn save_decisions(owner: &mut Owner, d: &[(String, Tag)]) -> Result<()> {
    for chunk in d.chunks(BATCH) {
        let v: Vec<serde_json::Value> = chunk.iter().map(|(o, t)| decision_json(o, t)).collect();
        owner
            .call(json!({"op": "attribution_set", "decisions": v}))
            .await?;
    }
    Ok(())
}

fn describe_read(read: &import::ReadAll, want_conv: bool) {
    match &read.layout {
        Layout::Markdown(n) => {
            let files: std::collections::BTreeSet<&str> =
                read.markdown.iter().map(|f| f.path.as_str()).collect();
            println!(
                "Read a Claude memory export (Markdown): {} files, {n} facts.",
                files.len()
            );
        }
        Layout::V1 => {
            let vendor = match read.source {
                Source::ChatGpt => "ChatGPT",
                Source::Claude => "Claude",
            };
            let st = &read.stats;
            let mut parts = Vec::new();
            if want_conv {
                parts.push(format!(
                    "{} conversations, {} of your messages",
                    st.conversations, st.user_messages
                ));
            }
            if st.memory_entries > 0 {
                parts.push(format!("{} saved memories", st.memory_entries));
            } else if !want_conv {
                parts.push("no saved memories".into());
            }
            println!("Read a {vendor} export: {}.", parts.join(", "));
            if !want_conv {
                println!(
                    "{}",
                    dim("Conversations were not read (secondary source; add --conversations).")
                );
            }
        }
        Layout::V2(st) => {
            println!(
                "Read a Claude export: {} parts ({} opened, {} not read{}), {} memories file{}{}.",
                st.parts,
                st.opened,
                st.parts - st.opened - st.missing,
                if st.missing > 0 {
                    format!(", {} listed but missing", st.missing)
                } else {
                    String::new()
                },
                st.memory_files,
                if st.memory_files == 1 { "" } else { "s" },
                if want_conv {
                    format!(
                        ", {} conversations, {} of your messages",
                        st.conversations, st.user_messages
                    )
                } else {
                    String::new()
                }
            );
            if !want_conv {
                println!(
                    "{}",
                    dim("Conversations were not read (secondary source; add --conversations).")
                );
            }
            if !st.unexpected.is_empty() {
                let names: Vec<String> = st.unexpected.iter().map(|n| clean(n)).collect();
                eprintln!(
                    "{} unexpected part name(s): {}. Opened anyway, reading only memories{}{}. If something is missing, please report these names.",
                    yellow("warning:"),
                    names.join(", "),
                    if want_conv { " and conversations" } else { "" },
                    if st.unreadable > 0 {
                        format!("; {} could not be opened as a zip and were skipped", st.unreadable)
                    } else {
                        String::new()
                    }
                );
            }
        }
    }
}

fn summary(
    flags: &[Flag],
    held: &[String],
    others: &[(String, String, usize)],
    roleplay: usize,
    by: &BTreeMap<String, Vec<usize>>,
    path: &Path,
    want_conv: bool,
) {
    if !held.is_empty() {
        println!(
            "{} {} group(s) held back ({} candidates): possibly more than one person.",
            yellow("Not imported:"),
            held.len(),
            held.iter().map(|o| by[o].len()).sum::<usize>()
        );
        for o in held {
            let why = flags
                .iter()
                .find(|f| &f.origin == o)
                .map(|f| f.reasons.join("; "))
                .unwrap_or_default();
            println!("  {}  {}", excerpt(o, 40), clean(&why));
        }
        println!(
            "  Decide, then import again: tabelion import {}{} --tag {}=me|other:NAME|roleplay",
            tilde(path),
            if want_conv { " --conversations" } else { "" },
            if held[0].contains(ABOUT_KEY) {
                clean(&held[0])
            } else {
                excerpt(&held[0], 12).trim_end_matches('…').to_owned()
            }
        );
    }
    if !others.is_empty() || roleplay > 0 {
        // One entry per name (a person's conversation and their facts in the memories file).
        let mut merged: Vec<(String, String, usize)> = Vec::new();
        for (o, name, n) in others {
            match merged.iter_mut().find(|(_, m, _)| m == name) {
                Some(e) => e.2 += n,
                None => merged.push((o.clone(), name.clone(), *n)),
            }
        }
        let mut parts: Vec<String> = merged
            .iter()
            .map(|(_, name, n)| {
                format!(
                    "{n} about {}",
                    if name.is_empty() {
                        "another person".to_owned()
                    } else {
                        clean(name)
                    }
                )
            })
            .collect();
        if roleplay > 0 {
            parts.push(format!("{roleplay} from role-play"));
        }
        println!("Not yours, so not imported: {}.", parts.join(", "));
    }
}

/// Ask about one flagged group on the terminal: m me · o another person · p role-play · d later.
fn ask(f: &Flag, idx: &[usize], cands: &[Candidate], input: &mut dyn Input) -> Result<Option<Tag>> {
    println!();
    println!(
        "{} {} ({} candidates): {}",
        yellow("Possibly more than one person:"),
        excerpt(&f.origin, 40),
        idx.len(),
        clean(&f.reasons.join("; "))
    );
    for &i in idx.iter().take(5) {
        println!("  · {}", excerpt(&cands[i].text, 100));
    }
    if idx.len() > 5 {
        println!("  · … and {} more", idx.len() - 5);
    }
    loop {
        print!(
            "{} ",
            dim("Whose is it? m me · o another person · p role-play · d decide later")
        );
        std::io::stdout().flush()?;
        match input.key()? {
            Some(b'm' | b'M') => {
                println!("me");
                return Ok(Some(Tag::Me));
            }
            Some(b'o' | b'O') => {
                print!("o\nTheir name (optional): ");
                std::io::stdout().flush()?;
                let name = input.line()?.unwrap_or_default();
                return Ok(Some(Tag::Other(name.chars().take(64).collect())));
            }
            Some(b'p' | b'P') => {
                println!("role-play");
                return Ok(Some(Tag::RolePlay));
            }
            Some(b'd' | b'D' | b'q' | 0x03 | 0x04 | 0x1b) | None => {
                println!("later");
                return Ok(None);
            }
            _ => println!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_note_separates_this_import_from_older_ones() {
        assert_eq!(failed_note(0, 0), "Nothing from this import was added.");
        assert_eq!(
            failed_note(0, 20),
            "Nothing from this import was added. 20 older candidates are still waiting from earlier imports or agents (tabelion review)."
        );
        assert!(failed_note(3, 4).starts_with("3 candidates from this import were proposed"));
        assert!(failed_note(3, 4).contains("1 older candidate is still waiting"));
    }
}
