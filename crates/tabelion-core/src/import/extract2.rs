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
        if line.is_empty() || line.ends_with(':') {
            continue;
        }
        // A short line without a verb-ish ending is a heading ("Work context").
        if line.split_whitespace().count() <= 4 && !line.ends_with(['.', '!', '?']) {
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
                let Some(text) = bounded(&c) else { continue };
                if !seen.insert(super::normalize(&text)) {
                    continue;
                }
                out.push(Fact {
                    text,
                    confidence: 0.7,
                    ..Fact::default()
                });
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
                    by: None,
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
    for f in facts? {
        let Some(text) = bounded(&f.text) else {
            drops.add("length", &f.text);
            continue;
        };
        if !grounded(&text, &file.prose) {
            drops.add("ungrounded", &text);
            continue;
        }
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
    for (f, a) in kept {
        let n = super::normalize(a.text());
        if !seen.insert(n.clone()) {
            continue;
        }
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
    Ok(out)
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
