//! Extraction v2 (SPEC-05b §2–3). An [`Extractor`] turns a Claude memories file into atomic
//! facts (primary source) and, when asked, a conversation into first-person durable facts
//! (secondary, off by default). The default implementation outside the core uses a local model
//! (CLI `adapters/`); [`HeuristicExtractor`] is the zero-dependency fallback: a sentence- and
//! clause-level splitter for memories, and v1's deterministic patterns plus v2's exclusions for
//! conversations. Model output is untrusted and checked by [`grounded`].

use super::{Conversation, Role};
use crate::model::Label;

/// One extracted fact, before labelling and attribution.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fact {
    /// Self-contained text, ≤ 300 chars.
    pub text: String,
    /// 0–1.
    pub confidence: f32,
    /// Message time (conversations; 0 if unknown).
    pub ts: i64,
    /// The extractor that produced it when that is not the one asked (a model adapter that
    /// fell back to [`HeuristicExtractor`] for one chunk records `heuristic_v1` here).
    pub by: Option<String>,
    /// A whole sentence over [`MAX_FACT`] that no split could break into pieces passing the
    /// gate: kept up to [`MAX_LONG`], marked `[long]` (SPEC-08 review I).
    pub long: bool,
}

/// Extraction failure (a model adapter that could not answer). Never carries content.
#[derive(Debug, thiserror::Error)]
pub enum ExtractError {
    /// The model adapter failed.
    #[error("extractor: {0}")]
    Model(String),
}

/// Splits memories prose and conversations into facts.
pub trait Extractor {
    /// Recorded in provenance `derivation` after the source kind (`heuristic_v1`,
    /// `ollama:<model>`). `[a-z0-9_.:/-]`, short.
    fn id(&self) -> String;
    /// Atomic facts from a memories file's prose.
    fn split_memories(&self, prose: &str) -> Result<Vec<Fact>, ExtractError>;
    /// First-person durable facts from the user's messages of one conversation.
    fn conversation_facts(&self, conv: &Conversation) -> Result<Vec<Fact>, ExtractError>;
    /// What happened that the owner must see (a chunk that fell back to the heuristic), taken
    /// once; counts and causes only, never text.
    fn take_notes(&self) -> Vec<String> {
        Vec::new()
    }
}

/// Derivation of memories-file candidates.
pub fn memories_derivation(e: &dyn Extractor) -> String {
    format!("memories_v1/{}", e.id())
}

/// Derivation of conversation candidates.
pub fn conversations_derivation(e: &dyn Extractor) -> String {
    format!("conversations_v2/{}", e.id())
}

/// Longest fact kept.
pub const MAX_FACT: usize = 300;
/// Longest unsplittable sentence kept whole, marked `[long]`; longer ones are dropped and
/// listed as "too long".
pub const MAX_LONG: usize = 600;
const MIN_FACT: usize = 8;

/// Abbreviations a sentence never ends at.
const ABBREV: &[&str] = &[
    "dr", "mr", "mrs", "ms", "prof", "st", "jr", "sr", "e.g", "i.e", "etc", "vs", "approx", "inc",
    "ltd", "co", "no", "dept", "ave", "mt", "u.s", "u.k",
];

/// Split prose into sentences: at `. ! ?` followed by whitespace and an uppercase letter, a
/// digit or a quote (not after an abbreviation or an initial), and at line breaks. Markdown
/// headings, emphasis and bullets are removed; lines ending in `:` are headings.
pub fn prose_sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let mut line = raw.trim();
        // A Markdown heading or a whole bold line is a heading ("**Work context**").
        let marked = line.starts_with('#')
            || (line.starts_with("**") && line.ends_with("**") && line.len() > 4)
            || (line.starts_with('*') && line.ends_with('*') && !line.starts_with("* "));
        line = line.trim_start_matches('#').trim();
        for b in ["- ", "* ", "• ", "+ "] {
            if let Some(r) = line.strip_prefix(b) {
                line = r.trim();
            }
        }
        if let Some((n, r)) = line.split_once(". ") {
            if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
                line = r.trim();
            }
        }
        let line = line.replace("**", "").replace("__", "");
        let line = line.trim();
        if line.is_empty() || marked {
            continue;
        }
        // A short line without a sentence end is a heading ("Work context", "Top of mind:")
        // unless a word after the first is a verb ("Aitor drinks tea"). A longer list intro
        // ("…include:") stays a sentence: the gate drops it as meta and the dry-run lists it.
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.len() <= 4
            && !line.ends_with(['.', '!', '?'])
            && !words[1..].iter().any(|w| super::gate::is_finite_verb(w))
        {
            continue;
        }
        let chars: Vec<char> = line.chars().collect();
        let mut cur = String::new();
        for (i, &c) in chars.iter().enumerate() {
            cur.push(c);
            if !matches!(c, '.' | '!' | '?') {
                continue;
            }
            let next = chars.get(i + 1);
            let after = chars.get(i + 2);
            let at_end = next.is_none();
            let boundary = next.is_some_and(|n| n.is_whitespace())
                && after.is_some_and(|a| a.is_uppercase() || a.is_ascii_digit() || *a == '"');
            if !(at_end || boundary) {
                continue;
            }
            if c == '.' {
                let word: String = cur
                    .trim_end_matches('.')
                    .rsplit(|ch: char| ch.is_whitespace() || ch == '(')
                    .next()
                    .unwrap_or("")
                    .to_lowercase();
                let initial = word.chars().count() == 1 && word.chars().all(char::is_alphabetic);
                if !at_end && (ABBREV.contains(&word.as_str()) || initial) {
                    continue;
                }
            }
            out.push(std::mem::take(&mut cur));
        }
        out.push(cur);
    }
    out.into_iter()
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .collect()
}

use super::gate::{is_finite_verb as is_verb, persons, subject};
pub use super::gate::{well_formed, Malformed};

/// Split one sentence into clauses at `;` and at `and`/`, and`/`but` that start a new verb
/// phrase, carrying the subject over ("Alex lives in Bilbao and works at Acme" → two facts),
/// and at `while`/`mientras` when both sides have their own subject. A sentence that names more
/// than one person, or whose later clause leans on an object pronoun ("…and avoids it"), is not
/// split (SPEC-08 §2 rule 5).
pub fn clauses(sentence: &str) -> Vec<String> {
    if persons(sentence).len() > 1 {
        return vec![sentence.to_owned()];
    }
    let parts = split_clauses(sentence);
    let leans_back = parts.iter().skip(1).any(|p| {
        p.split_whitespace().any(|w| {
            matches!(
                w.trim_matches(|c: char| !c.is_alphanumeric())
                    .to_lowercase()
                    .as_str(),
                "it" | "them"
            )
        })
    });
    if leans_back {
        return vec![sentence.to_owned()];
    }
    parts
}

fn split_clauses(sentence: &str) -> Vec<String> {
    let subj = subject(sentence);
    let mut parts: Vec<String> = Vec::new();
    for semi in sentence.split("; ") {
        let words: Vec<&str> = semi.split_whitespace().collect();
        let mut cur: Vec<&str> = Vec::new();
        let mut i = 0;
        while i < words.len() {
            let w = words[i];
            let joiner = matches!(w.to_lowercase().trim_end_matches(','), "and" | "but")
                || (w.ends_with(',') && words.get(i + 1).is_some_and(|n| *n == "and"));
            let next_is_verb = if w.ends_with(',') && words.get(i + 1) == Some(&"and") {
                words.get(i + 2).is_some_and(|n| is_verb(n))
            } else {
                words.get(i + 1).is_some_and(|n| is_verb(n))
            };
            let lw = w.to_lowercase();
            let lw = lw.trim_start_matches(',');
            if matches!(lw, "while" | "mientras")
                && !cur.is_empty()
                && subj.is_some()
                && subject(&words[i + 1..].join(" ")).is_some()
                && !words.get(i + 1).is_some_and(|n| is_verb(n))
            {
                if let Some(last) = cur.last_mut() {
                    *last = last.trim_end_matches(',');
                }
                parts.push(cur.join(" "));
                cur.clear();
                i += 1;
                continue;
            }
            if joiner && next_is_verb && !cur.is_empty() && subj.is_some() {
                if w.ends_with(',') {
                    cur.push(w.trim_end_matches(','));
                    i += 1; // skip "and"
                }
                parts.push(cur.join(" "));
                cur.clear();
                i += 1;
                continue;
            }
            cur.push(w);
            i += 1;
        }
        if !cur.is_empty() {
            parts.push(cur.join(" "));
        }
    }
    let first_subject = |p: &str| subject(p).is_some();
    parts
        .into_iter()
        .enumerate()
        .map(|(n, p)| {
            let p = p.trim().trim_end_matches([',', ';']).to_owned();
            match (&subj, n) {
                (Some(s), n)
                    if n > 0
                        && !first_subject(&p)
                        && p.split_whitespace().next().is_some_and(is_verb) =>
                {
                    format!("{s} {p}")
                }
                _ => p,
            }
        })
        .collect()
}

fn tidy(s: &str) -> String {
    let s = s.trim().trim_end_matches(['.', '!', ';', ',']).trim();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Content words (lowercase, ≥ 3 letters, not stop words) of `s`.
fn content_words(s: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "the", "and", "for", "with", "that", "this", "they", "their", "them", "has", "have", "who",
        "which", "are", "was", "his", "her", "she", "from", "into", "about", "user", "also", "its",
        "she's", "he's", "they're",
    ];
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '@')
        .filter(|w| w.chars().count() >= 3 && !STOP.contains(w))
        .map(str::to_owned)
        .collect()
}

/// Whether a model's `fact` is grounded in `source`: at least 70 % of its content words appear
/// in the source (so a model cannot invent facts the export does not hold).
pub fn grounded(fact: &str, source: &str) -> bool {
    let src: std::collections::HashSet<String> = content_words(source).into_iter().collect();
    let words = content_words(fact);
    if words.is_empty() {
        return false;
    }
    let hit = words.iter().filter(|w| src.contains(*w)).count();
    hit * 10 >= words.len() * 7
}

/// Keep a fact's text within bounds; `None` if too short or long.
pub fn bounded(text: &str) -> Option<String> {
    let t = tidy(text);
    let n = t.chars().count();
    (MIN_FACT..=MAX_FACT).contains(&n).then_some(t)
}

/// Transient states: true now, not durable facts (SPEC-05b §3).
const TRANSIENT: &[&str] = &[
    "uploading",
    "uploaded",
    "attaching",
    "attached",
    "pasting",
    "pasted",
    "sharing",
    "sending you",
    "sets of",
    " reps",
    "slept",
    "sleep last night",
    "last night",
    "this morning",
    "this afternoon",
    "this evening",
    "tonight",
    "today",
    "yesterday",
    "tomorrow",
    "right now",
    "at the moment",
    "currently",
    "this week",
    "just finished",
    "just got",
    "on my way",
    "in a meeting",
    "running late",
    "feeling",
    "tired",
    "hungry",
];
/// Openers and opinions, not facts.
const OPENERS: &[&str] = &[
    "my concern",
    "my question",
    "my problem",
    "my issue",
    "my point",
    "my guess",
    "my thought",
    "my idea",
    "my understanding",
    "my take",
    "my opinion",
    "my worry",
    "my request",
    "my suggestion",
    "my main",
    "my goal here",
    "my current",
    "my first",
    "my second",
    "my last",
    "my next",
    "my code",
    "my script",
    "my output",
    "my error",
    "my draft",
    "my answer",
    "i think",
    "i feel",
    "i believe",
    "i'm worried",
    "i am worried",
    "i'm not",
    "i am not",
    "i'm afraid",
];
/// A conversation whose user sets up a role-play is fiction throughout.
const ROLEPLAY: &[&str] = &[
    "pretend",
    "role-play",
    "roleplay",
    "role play",
    "in character",
    "act as",
    "you are a ",
    "you are an ",
    "you're a ",
    "let's play",
    "imagine you are",
    "imagine i am",
    "imagine i'm",
    "write as if",
    "as if you were",
    "stay in character",
];
/// A message drafting text for someone else (letters, replies, posts).
pub fn is_draft(text: &str) -> bool {
    let l = text.to_lowercase();
    let starts = ["dear ", "hi all", "hello all", "to whom", "subject:"];
    let asks = [
        "draft",
        "write a",
        "write an",
        "rewrite",
        "reply to",
        "respond to",
        "email to",
        "letter to",
        "message to",
        "cover letter",
        "translate",
        "proofread",
        "polish",
        "post for",
        "caption",
    ];
    let signs = [
        "best regards",
        "kind regards",
        "sincerely",
        "yours truly",
        "cheers,",
    ];
    starts.iter().any(|s| l.trim_start().starts_with(s))
        || signs.iter().any(|s| l.contains(s))
        || (asks.iter().any(|a| l.contains(a))
            && (l.contains('"') || l.contains(':') || l.contains('\n')))
}

/// Whether a conversation is role-play (its first user message sets one up).
pub fn is_roleplay(conv: &Conversation) -> bool {
    conv.messages
        .iter()
        .find(|m| m.role == Role::User)
        .is_some_and(|m| {
            let l = m.text.to_lowercase();
            ROLEPLAY.iter().any(|p| l.contains(p))
        })
}

/// Whether a first-person sentence is excluded by v2 (transient, opener, opinion).
pub fn excluded(sentence: &str) -> bool {
    let l = sentence.to_lowercase().replace('’', "'");
    OPENERS.iter().any(|o| l.starts_with(o)) || TRANSIENT.iter().any(|t| l.contains(t))
}

/// Byte offsets of `sep` in `s` outside parentheses and brackets.
fn top_level(s: &str, sep: &str) -> Vec<usize> {
    let mut depth = 0i32;
    let mut out = Vec::new();
    for (i, c) in s.char_indices() {
        if depth == 0 && s[i..].starts_with(sep) {
            out.push(i);
        }
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            _ => {}
        }
    }
    out
}

/// `s` cut at `at` (byte offsets), dropping `skip` bytes after each cut.
fn cut(s: &str, at: &[usize], skip: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut from = 0;
    for &i in at {
        out.push(s[from..i].trim().to_owned());
        from = i + skip;
    }
    out.push(s[from..].trim().to_owned());
    out.into_iter().filter(|p| !p.is_empty()).collect()
}

/// A list item without its leading conjunction ("and the alerting…" → "the alerting…").
fn item(x: &str) -> String {
    ["and ", "y ", "or ", "o "]
        .iter()
        .find_map(|c| x.strip_prefix(c))
        .unwrap_or(x)
        .to_owned()
}

/// `intro` followed by `items`, packed into pieces of at most [`MAX_FACT`] characters.
fn grouped(intro: &str, items: &[String], open: &str, close: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    let piece = |c: &[&str]| format!("{intro}{open}{}{close}", c.join(", "));
    for it in items {
        let it = it.as_str();
        cur.push(it);
        if cur.len() > 1 && piece(&cur).chars().count() > MAX_FACT {
            cur.pop();
            out.push(piece(&cur));
            cur = vec![it];
        }
    }
    if !cur.is_empty() {
        out.push(piece(&cur));
    }
    out
}

/// Ways to split a sentence over [`MAX_FACT`] at its own structure, most natural first.
fn long_splits(s: &str) -> Vec<Vec<String>> {
    let mut ways = Vec::new();
    // Semicolons.
    let semi = top_level(s, "; ");
    if !semi.is_empty() {
        ways.push(cut(s, &semi, 2));
    }
    // ", and <verb>" / ", and he <verb>": the second part gets the first part's subject.
    for sep in [", and ", ", but ", ", y ", ", pero "] {
        for &i in &top_level(s, sep) {
            let rest = &s[i + sep.len()..];
            let mut w = rest.split_whitespace();
            let (a, b) = (w.next().unwrap_or(""), w.next().unwrap_or(""));
            let pron = matches!(
                a.to_lowercase().as_str(),
                "he" | "she" | "they" | "él" | "ella"
            );
            let verb = is_verb(a) || (pron && is_verb(b));
            if !verb {
                continue;
            }
            let first = s[..i].trim().to_owned();
            let second = match (pron, subject(&first)) {
                (false, Some(subj)) => format!("{subj} {rest}"),
                _ => rest.to_owned(),
            };
            ways.push(vec![first, second]);
        }
    }
    // A colon followed by a list.
    if let Some(&c) = top_level(s, ": ").first() {
        let items: Vec<String> = cut(&s[c + 2..], &top_level(&s[c + 2..], ", "), 2)
            .iter()
            .map(|x| item(x))
            .collect();
        if items.len() >= 2 {
            ways.push(grouped(&s[..=c], &items, " ", ""));
        }
    }
    // A parenthesised list: the words before it repeated with each group of items.
    if let (Some(open), Some(close)) = (s.find('('), s.find(')')) {
        if open < close && close - open >= 60 {
            let inner = &s[open + 1..close];
            let items: Vec<String> = cut(inner, &top_level(inner, ", "), 2)
                .iter()
                .map(|x| item(x))
                .collect();
            if items.len() >= 2 {
                let mut g = grouped(s[..open].trim_end(), &items, " (", ")");
                let tail = s[close + 1..].trim();
                if tail.trim_matches(|c: char| !c.is_alphanumeric()).is_empty() {
                    ways.push(g);
                } else if let Some(last) = g.last_mut() {
                    last.push(' ');
                    last.push_str(tail);
                    ways.push(g);
                }
            }
        }
    }
    // A plain list: subject and verb repeated ("His background spans A, B, C and D").
    let commas = top_level(s, ", ");
    if commas.len() >= 2 {
        let segs = cut(s, &commas, 2);
        let words: Vec<&str> = segs[0].split_whitespace().collect();
        if let Some(v) = words.iter().position(|w| is_verb(w)) {
            if v + 1 < words.len() {
                let head = words[..=v].join(" ");
                let rest: Vec<String> = segs[1..].iter().map(|x| item(x)).collect();
                let mut items = vec![words[v + 1..].join(" ")];
                items.extend(rest);
                ways.push(grouped(&format!("{head} "), &items, "", ""));
            }
        }
    }
    ways
}

/// A sentence over [`MAX_FACT`] split at its own structure into pieces that each pass the gate
/// (their opening is repaired later, with the document's context), or `None`.
pub fn split_long(s: &str) -> Option<Vec<String>> {
    fn go(s: &str, depth: usize) -> Option<Vec<String>> {
        let s = s.trim().trim_end_matches(['.', ';', ',']).trim();
        if s.chars().count() <= MAX_FACT {
            return super::gate::stands(s).then(|| vec![s.to_owned()]);
        }
        if depth > 6 {
            return None;
        }
        let n = s.chars().count();
        long_splits(s).into_iter().find_map(|parts| {
            if parts.len() < 2 || parts.iter().any(|p| p.chars().count() >= n) {
                return None;
            }
            let mut out = Vec::new();
            for p in &parts {
                out.extend(go(p, depth + 1)?);
            }
            Some(out)
        })
    }
    go(s, 0)
}

/// The zero-dependency extractor.
#[derive(Clone, Copy, Debug, Default)]
pub struct HeuristicExtractor;

impl Extractor for HeuristicExtractor {
    fn id(&self) -> String {
        "heuristic_v1".into()
    }

    fn split_memories(&self, prose: &str) -> Result<Vec<Fact>, ExtractError> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for s in prose_sentences(prose) {
            for c in clauses(&s) {
                // Nothing is dropped here: lengths are checked, and every drop recorded, in
                // `memory_candidates_counted` (SPEC-08 review I).
                let pieces: Vec<(String, bool)> = if tidy(&c).chars().count() > MAX_FACT {
                    match split_long(&c) {
                        Some(v) => v.into_iter().map(|p| (p, false)).collect(),
                        None => vec![(c.clone(), true)],
                    }
                } else {
                    vec![(c.clone(), false)]
                };
                for (text, long) in pieces {
                    let text = tidy(&text);
                    if text.is_empty() || !seen.insert(super::normalize(&text)) {
                        continue;
                    }
                    out.push(Fact {
                        text,
                        confidence: 0.7,
                        long,
                        ..Fact::default()
                    });
                }
            }
        }
        Ok(out)
    }

    fn conversation_facts(&self, conv: &Conversation) -> Result<Vec<Fact>, ExtractError> {
        if is_roleplay(conv) {
            return Ok(Vec::new());
        }
        let mut kept = conv.clone();
        kept.messages
            .retain(|m| m.role == Role::User && !is_draft(&m.text));
        Ok(
            super::extract::extract(&kept, super::Source::Claude, &NoLabels)
                .into_iter()
                .filter(|c| !excluded(&c.text))
                .map(|c| Fact {
                    text: c.text,
                    confidence: c.confidence,
                    ts: c.message_ts,
                    ..Fact::default()
                })
                .collect(),
        )
    }
}

fn candidate(
    f: Fact,
    part: Option<&str>,
    origin: String,
    derivation: &str,
    labeler: &dyn super::Labeler,
) -> super::Candidate {
    // Labels come only from the rule pass (SPEC-08 §4); an extractor proposes none.
    let mut labels = labeler.suggest(&f.text);
    // A fact from a fallback chunk records the extractor that really produced it.
    let derivation = match (&f.by, derivation.rsplit_once('/')) {
        (Some(by), Some((kind, _))) => format!("{kind}/{by}"),
        _ => derivation.to_owned(),
    };
    labels.sort();
    labels.dedup();
    super::Candidate {
        labels,
        text: f.text,
        source: super::Source::Claude,
        conversation_id: origin,
        message_ts: f.ts,
        confidence: f.confidence.clamp(0.0, 1.0),
        part: part.map(str::to_owned),
        derivation,
        note: None,
    }
}

/// Facts an extractor produced that never became candidates: counted by cause (`length`,
/// `ungrounded`, `transient`, and, from SPEC-08 §2, the malformed causes), each line with its
/// cause for the dry-run (owner's terminal only, never logged), and the extractor's notes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Drops {
    /// Per cause, how many.
    pub counts: std::collections::BTreeMap<&'static str, usize>,
    /// Every dropped line, in order, with its cause.
    pub lines: Vec<(&'static str, String)>,
    /// What the extractor reported ([`Extractor::take_notes`]).
    pub notes: Vec<String>,
    /// Sentences of memories prose read.
    pub read: usize,
    /// Of those, how many are accounted for (a candidate, inside one, a repeat, or a listed
    /// drop) before any is listed "not extracted".
    pub accounted: usize,
}

impl Drops {
    /// Count one dropped line.
    pub fn add(&mut self, cause: &'static str, text: &str) {
        *self.counts.entry(cause).or_default() += 1;
        self.lines.push((cause, text.to_owned()));
    }

    /// All drops.
    pub fn total(&self) -> usize {
        self.counts.values().sum()
    }
}

/// Candidates from a memories file (SPEC-05b §2): `import:claude:memories`,
/// `origin_ref: memories/<id>`. Model facts that are not grounded in the prose are dropped.
pub fn memory_candidates(
    file: &super::v2::MemoryFile,
    ex: &dyn Extractor,
    labeler: &dyn super::Labeler,
) -> Result<Vec<super::Candidate>, ExtractError> {
    memory_candidates_counted(file, ex, labeler, &mut Drops::default())
}

/// [`memory_candidates`], counting what was dropped and why (`tabelion import --dry-run`).
pub fn memory_candidates_counted(
    file: &super::v2::MemoryFile,
    ex: &dyn Extractor,
    labeler: &dyn super::Labeler,
    drops: &mut Drops,
) -> Result<Vec<super::Candidate>, ExtractError> {
    let d = memories_derivation(ex);
    let doc = super::gate::Doc::new(&file.prose);
    let mut kept: Vec<(Fact, super::gate::Admitted)> = Vec::new();
    let facts = ex.split_memories(&file.prose);
    drops.notes.extend(ex.take_notes());
    let first_drop = drops.lines.len();
    let prose_words: std::collections::HashSet<String> = file
        .prose
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(super::gate::fold)
        .collect();
    for f in facts? {
        let n = tidy(&f.text).chars().count();
        let text = if n > MAX_FACT {
            if f.long && n <= MAX_LONG {
                tidy(&f.text)
            } else {
                drops.add("too long", &f.text);
                continue;
            }
        } else if let Some(t) = bounded(&f.text) {
            t
        } else {
            drops.add("too short", &f.text);
            continue;
        };
        if !grounded(&text, &file.prose) {
            drops.add("ungrounded", &text);
            continue;
        }
        // A model may put a person the file never names ("John Doe follows…"): never kept.
        if invented_name(&text, &prose_words) {
            drops.add("name not in the text", &text);
            continue;
        }
        // A heading a model glued on ("Career: resumed gym training…") is not part of a fact.
        let text = strip_label(&text);
        match doc.admit(&text) {
            Ok(a) => kept.push((f, a)),
            Err(m) => drops.add(m.cause(), &text),
        }
    }
    // A fact inside a sentence that was kept whole (or joined) is not proposed twice.
    let wholes: Vec<String> = kept
        .iter()
        .filter(|(_, a)| {
            matches!(
                a,
                super::gate::Admitted::Unsplit(_) | super::gate::Admitted::Joined(_)
            )
        })
        .map(|(_, a)| super::normalize(a.text()))
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut repeats: Vec<String> = Vec::new();
    for (f, a) in kept {
        let n = super::normalize(a.text());
        if !seen.insert(n.clone()) {
            repeats.push(a.text().to_owned());
            continue;
        }
        // Over MAX_FACT after the gate (an unsplit or narrative sentence, a long one): kept up
        // to MAX_LONG and marked, else dropped and listed (SPEC-08 review I).
        let len = a.text().chars().count();
        if len > MAX_LONG {
            drops.add("too long", a.text());
            continue;
        }
        let long = len > MAX_FACT;
        if matches!(a, super::gate::Admitted::AsIs(_))
            && wholes.iter().any(|w| w != &n && w.contains(&n))
        {
            drops.add("inside a kept sentence", a.text());
            continue;
        }
        let (confidence, note) = match &a {
            super::gate::Admitted::Repaired(_, who) => {
                (0.6, Some(format!("subject repaired: {who}")))
            }
            super::gate::Admitted::Joined(_) => {
                (0.7, Some("joined with the previous sentence".to_owned()))
            }
            super::gate::Admitted::Unsplit(_) => (0.8, None),
            // SPEC-08 review F: kept, marked, lowest confidence, listed last.
            super::gate::Admitted::Narrative(_) => (0.4, Some("narrative".to_owned())),
            super::gate::Admitted::AsIs(t) => (doc.as_is_confidence(t), None),
        };
        let (confidence, note) = match (long, &a) {
            (false, _) | (true, super::gate::Admitted::Narrative(_)) => (confidence, note),
            (true, _) => (
                0.5,
                Some(note.map_or_else(|| "long".to_owned(), |n| format!("long; {n}"))),
            ),
        };
        let mut c = candidate(
            Fact {
                text: a.text().to_owned(),
                confidence,
                ..f
            },
            Some("memories"),
            format!("memories/{}", file.id),
            &d,
            labeler,
        );
        c.note = note;
        out.push(c);
    }
    account(&doc, &out, drops, first_drop, &repeats);
    Ok(out)
}

/// Does `text` name a person none of whose words appear in the prose?
fn invented_name(text: &str, prose_words: &std::collections::HashSet<String>) -> bool {
    persons(text).iter().any(|p| {
        p.split(' ')
            .all(|w| !prose_words.contains(w.trim_end_matches("'s")))
    })
}

/// `text` without a leading one-to-three-word label ending in a colon ("Career: …").
fn strip_label(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    match words.iter().take(3).position(|w| w.ends_with(':')) {
        Some(i) if i + 1 < words.len() => words[i + 1..].join(" "),
        _ => text.to_owned(),
    }
}

/// Every sentence of the prose must be a candidate, inside one, a repeat, or a listed drop;
/// any other is listed "not extracted" (an extractor that skipped it). Nothing leaves the
/// pipeline unrecorded (SPEC-08 review I).
fn account(
    doc: &super::gate::Doc,
    out: &[super::Candidate],
    drops: &mut Drops,
    first_drop: usize,
    repeats: &[String],
) {
    let sentences: Vec<&String> = doc.paragraphs().iter().flatten().collect();
    let mut hit = vec![false; sentences.len()];
    let dropped: Vec<String> = drops.lines[first_drop..]
        .iter()
        .map(|(_, t)| t.clone())
        .collect();
    for t in out
        .iter()
        .map(|c| c.text.as_str())
        .chain(dropped.iter().map(String::as_str))
        .chain(repeats.iter().map(String::as_str))
    {
        if let Some(k) = doc.sentence_index(t) {
            hit[k] = true;
        }
    }
    let texts: Vec<String> = out.iter().map(|c| super::normalize(&c.text)).collect();
    // A sentence a repaired or reworded fact came from: ≥ 70 % of its content words in it.
    let held: Vec<std::collections::HashSet<String>> = out
        .iter()
        .map(|c| c.text.as_str())
        .chain(dropped.iter().map(String::as_str))
        .chain(repeats.iter().map(String::as_str))
        .map(|t| super::gate::content_keys(t).into_iter().collect())
        .collect();
    let covered = |s: &str| {
        let w = super::gate::content_keys(s);
        !w.is_empty()
            && held
                .iter()
                .any(|h| w.iter().filter(|x| h.contains(*x)).count() * 10 >= w.len() * 7)
    };
    drops.read += sentences.len();
    for (k, s) in sentences.iter().enumerate() {
        let n = super::normalize(s);
        if hit[k] || texts.iter().any(|c| c.contains(&n)) || covered(s) {
            drops.accounted += 1;
        } else {
            drops.add("not extracted", s);
        }
    }
}

/// Candidates from a conversation (SPEC-05b §3, only with `--conversations`):
/// `import:claude`, `origin_ref: <conversation id>`.
pub fn conversation_candidates(
    conv: &Conversation,
    ex: &dyn Extractor,
    labeler: &dyn super::Labeler,
) -> Result<Vec<super::Candidate>, ExtractError> {
    conversation_candidates_counted(conv, ex, labeler, &mut Drops::default())
}

/// [`conversation_candidates`], counting what was dropped and why.
pub fn conversation_candidates_counted(
    conv: &Conversation,
    ex: &dyn Extractor,
    labeler: &dyn super::Labeler,
    drops: &mut Drops,
) -> Result<Vec<super::Candidate>, ExtractError> {
    let d = conversations_derivation(ex);
    let user: String = conv
        .messages
        .iter()
        .filter(|m| m.role == Role::User)
        .map(|m| m.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let origin = if conv.id.is_empty() {
        "unknown".to_owned()
    } else {
        conv.id.clone()
    };
    Ok(ex
        .conversation_facts(conv)?
        .into_iter()
        .filter_map(|f| {
            let Some(text) = bounded(&f.text) else {
                drops.add("length", &f.text);
                return None;
            };
            if !grounded(&text, &user) {
                drops.add("ungrounded", &text);
                return None;
            }
            if excluded(&text) {
                drops.add("transient", &text);
                return None;
            }
            match well_formed(&text, None) {
                // SPEC-08 §6: conversation facts keep their v1 score, capped at 0.6.
                Ok(text) => Some(Fact {
                    text,
                    confidence: f.confidence.min(0.6),
                    ..f
                }),
                Err(m) => {
                    drops.add(m.cause(), &text);
                    None
                }
            }
        })
        .map(|f| candidate(f, None, origin.clone(), &d, labeler))
        .collect())
}

struct NoLabels;
impl super::Labeler for NoLabels {
    fn suggest(&self, _: &str) -> Vec<Label> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::super::Message;
    use super::*;

    fn run(prose: &str, ex: &dyn Extractor) -> (Vec<super::super::Candidate>, Drops) {
        let mut d = Drops::default();
        let file = super::super::v2::MemoryFile {
            id: "t".into(),
            prose: prose.into(),
        };
        let c = memory_candidates_counted(&file, ex, &crate::import::KeywordLabeler, &mut d)
            .expect("extract");
        (c, d)
    }

    /// SPEC-08 review I: a sentence over MAX_FACT is split at its structure; else kept whole
    /// up to MAX_LONG, marked; else listed "too long". Nothing is lost silently.
    #[test]
    fn long_sentences_are_split_kept_or_listed() {
        let s = "Aitor owns three areas at Txalaparta Analytics: the nightly ingestion jobs that load bank and card data from twelve partner institutions, \
                 the dbt models that turn those loads into the finance team's monthly reporting tables, and the alerting that pages the on-call engineer \
                 when a load arrives late or incomplete; he also runs the quarterly capacity review with the platform group and writes the post-incident \
                 notes whenever something breaks in production over a weekend";
        assert!(s.chars().count() > 400);
        let parts = split_long(s).expect("split");
        assert!(parts.len() >= 3, "{parts:#?}");
        assert!(
            parts.iter().all(|p| p.chars().count() <= MAX_FACT),
            "{parts:#?}"
        );
        assert!(
            parts
                .iter()
                .any(|p| p
                    .starts_with("Aitor owns three areas at Txalaparta Analytics: the alerting"))
        );
        // No structure to split at: kept whole, marked, 0.5.
        let blob = format!(
            "Aitor keeps {} in a blue notebook on the kitchen shelf.",
            "small notes about the house and the garden "
                .repeat(9)
                .trim()
        );
        assert!((MAX_FACT..MAX_LONG).contains(&blob.chars().count()));
        let (c, d) = run(&blob, &HeuristicExtractor);
        assert_eq!(c.len(), 1, "{d:?}");
        assert_eq!(c[0].note.as_deref(), Some("long"));
        assert!((c[0].confidence - 0.5).abs() < 1e-6);
        assert_eq!((d.read, d.accounted), (1, 1));
        // Over MAX_LONG and unsplittable: listed with its cause.
        let huge = format!(
            "Aitor keeps {} in a blue notebook.",
            "small notes about the house and the garden "
                .repeat(16)
                .trim()
        );
        assert!(huge.chars().count() > MAX_LONG);
        let (c, d) = run(&huge, &HeuristicExtractor);
        assert!(c.is_empty());
        assert_eq!(d.lines.len(), 1);
        assert_eq!(d.lines[0].0, "too long");
        assert_eq!((d.read, d.accounted), (1, 1));
    }

    /// A model's invented name never becomes a fact; a glued heading label is stripped.
    #[test]
    fn invented_names_and_heading_labels() {
        struct Canned;
        impl Extractor for Canned {
            fn id(&self) -> String {
                "canned".into()
            }
            fn split_memories(&self, _: &str) -> Result<Vec<Fact>, ExtractError> {
                Ok([
                    "John Doe follows the markets closely every week",
                    "Career: Alex runs half marathons every spring",
                ]
                .into_iter()
                .map(|t| Fact {
                    text: t.into(),
                    confidence: 0.8,
                    ..Fact::default()
                })
                .collect())
            }
            fn conversation_facts(&self, _: &Conversation) -> Result<Vec<Fact>, ExtractError> {
                Ok(Vec::new())
            }
        }
        let prose = "**Career**\n\nAlex follows the markets closely every week. Alex runs half marathons every spring.";
        let (c, d) = run(prose, &Canned);
        assert_eq!(
            c.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            ["Alex runs half marathons every spring"]
        );
        assert_eq!(d.lines[0].0, "name not in the text");
        assert_eq!((d.read, d.accounted), (2, 2), "{:?}", d.lines);
    }

    /// SPEC-08 review I: every sentence is a candidate, inside one, a repeat or a listed drop,
    /// for any extractor: one that skips sentences gets them listed "not extracted".
    #[test]
    fn every_sentence_is_accounted_for_whatever_the_extractor() {
        struct FirstOnly;
        impl Extractor for FirstOnly {
            fn id(&self) -> String {
                "first_only".into()
            }
            fn split_memories(&self, prose: &str) -> Result<Vec<Fact>, ExtractError> {
                Ok(prose_sentences(prose)
                    .into_iter()
                    .take(1)
                    .map(|text| Fact {
                        text,
                        confidence: 0.8,
                        ..Fact::default()
                    })
                    .collect())
            }
            fn conversation_facts(&self, _: &Conversation) -> Result<Vec<Fact>, ExtractError> {
                Ok(Vec::new())
            }
        }
        let prose =
            "Alex lives in Bilbao. Alex runs half marathons.\n\nAlex is allergic to penicillin.";
        let (c, d) = run(prose, &FirstOnly);
        assert_eq!(c.len(), 1);
        assert_eq!(d.read, 3);
        assert_eq!(d.accounted, 1);
        let missing: Vec<&str> = d
            .lines
            .iter()
            .filter(|(c, _)| *c == "not extracted")
            .map(|(_, t)| t.as_str())
            .collect();
        assert_eq!(
            missing,
            [
                "Alex runs half marathons.",
                "Alex is allergic to penicillin."
            ]
        );
        let (_, d) = run(prose, &HeuristicExtractor);
        assert_eq!((d.read, d.accounted), (3, 3));
    }

    #[test]
    fn prose_splits_into_atomic_facts() {
        let prose = "**Work context**\n\nAlex is a software engineer at Acme Robotics in Bilbao and leads the perception team. \
            Alex's dentist is Dr. Ruiz at Clínica Sonrisa.\n\n- Prefers Rust for backend services; writes Python for data tooling.\n\
            Top of mind:\nAlex lives with their partner Jordan, and runs half marathons.";
        let facts: Vec<String> = HeuristicExtractor
            .split_memories(prose)
            .expect("split")
            .into_iter()
            .map(|f| f.text)
            .collect();
        assert_eq!(
            facts,
            [
                "Alex is a software engineer at Acme Robotics in Bilbao",
                "Alex leads the perception team",
                "Alex's dentist is Dr. Ruiz at Clínica Sonrisa",
                "Prefers Rust for backend services",
                "writes Python for data tooling",
                // Two people named: not split (SPEC-08 §2 rule 5).
                "Alex lives with their partner Jordan, and runs half marathons",
            ]
        );
    }

    fn conv(msgs: &[&str]) -> Conversation {
        Conversation {
            id: "c".into(),
            title: String::new(),
            ts: 0,
            messages: msgs
                .iter()
                .map(|t| Message {
                    role: Role::User,
                    text: (*t).into(),
                    ts: 1,
                })
                .collect(),
        }
    }

    #[test]
    fn conversations_keep_durable_first_person_facts_only() {
        let c = conv(&[
            "I'm uploading the file now. I did 4 sets of squats today. I slept 5 hours last night.",
            "My concern is the latency. I prefer dark mode in every editor. I work at Acme Robotics.",
            "Write a reply to my landlord: \"Dear Mr Smith, I am a tenant who pays on time. My rent is 900 euros.\"",
        ]);
        let got: Vec<String> = HeuristicExtractor
            .conversation_facts(&c)
            .expect("x")
            .into_iter()
            .map(|f| f.text)
            .collect();
        assert_eq!(
            got,
            [
                "I prefer dark mode in every editor",
                "I work at Acme Robotics"
            ]
        );
        let rp = conv(&["Pretend you are a pirate captain. I am a ship's cook from Lisbon."]);
        assert!(HeuristicExtractor
            .conversation_facts(&rp)
            .expect("x")
            .is_empty());
    }

    #[test]
    fn conversation_confidence_is_capped() {
        let c = conv(&["I work at Acme Robotics as a robotics engineer."]);
        let got = conversation_candidates(&c, &HeuristicExtractor, &NoLabels).expect("c");
        assert!(
            !got.is_empty() && got.iter().all(|c| c.confidence <= 0.6),
            "{got:?}"
        );
    }

    #[test]
    fn grounding_rejects_invented_facts() {
        let src = "Alex is a software engineer at Acme Robotics and lives in Bilbao.";
        assert!(grounded(
            "Alex is a software engineer at Acme Robotics",
            src
        ));
        assert!(grounded("Alex lives in Bilbao", src));
        assert!(!grounded("Alex has two cats named Pixel and Byte", src));
        assert!(!grounded("", src));
    }
}
