//! Extraction v1 (`derivation: extract_v1`): deterministic, no model. From **user** messages
//! only, sentences that state a fact about the user in the first person:
//!
//! | pattern (sentence start, case-insensitive) | confidence |
//! |---|---|
//! | `I prefer …` | 0.7 |
//! | `I live in …` / `we live in …` | 0.7 |
//! | `I work at|for|as …` | 0.7 |
//! | `my … is|are …` (verb within the first 6 words) | 0.6 |
//! | `I am …` / `I'm …` (not intentions or feelings, e.g. "I'm trying", "I am not sure") | 0.5 |
//! | ChatGPT memory section entry | 0.8 |
//!
//! Questions, sentences with hedges (`maybe`, `might`, `probably`, `if`) and code blocks are
//! skipped or lowered: hedges −0.2, over 160 characters −0.2; confidence is clamped to
//! 0.3–0.8. Text is kept as written (whitespace collapsed), at most 300 characters.

use super::labeler::Labeler;
use super::{Conversation, Role, Source};
use crate::model::Label;

/// A candidate memory, before review.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    /// The sentence.
    pub text: String,
    /// Suggested labels.
    pub labels: Vec<Label>,
    /// Export it came from.
    pub source: Source,
    /// Conversation id (`memory` for the memory section).
    pub conversation_id: String,
    /// Message time (unix ms; 0 if unknown).
    pub message_ts: i64,
    /// 0.3–0.8 (v2: 0–1).
    pub confidence: f32,
    /// Part of the export, when not conversations (`memories`, SPEC-05b): provenance source
    /// `import:<vendor>:<part>`.
    pub part: Option<String>,
    /// Provenance `derivation` (`extract_v1`, `memories_v1/<extractor>`, …).
    pub derivation: String,
    /// What the gate did to the text (`subject repaired: <name>`, `joined with the previous
    /// sentence`), shown by `import --dry-run`. Not stored.
    pub note: Option<String>,
}

impl Candidate {
    /// Provenance `source`: `import:<vendor>`, or `import:<vendor>:<part>` (SPEC-05b; always
    /// with an `origin_ref`, so never confused with the v4 joined form, ADR-0013).
    pub fn provenance_source(&self) -> String {
        match &self.part {
            Some(p) => format!("import:{}:{p}", self.source.tag()),
            None => format!("import:{}", self.source.tag()),
        }
    }

    /// Provenance `origin_ref`: the conversation id (`memory` for the memory section).
    pub fn origin_ref(&self) -> String {
        self.conversation_id.clone()
    }
}

/// Derivation tag recorded in provenance.
pub const DERIVATION: &str = "extract_v1";
/// Provenance `actor` of imported memories.
pub const ACTOR: &str = "owner-import";

const MAX_LEN: usize = 300;
const MIN_LEN: usize = 8;

/// After "I am" / "I'm": intentions, feelings and conversation filler, not facts.
const NOT_FACTS: &[&str] = &[
    "going",
    "trying",
    "looking",
    "wondering",
    "not sure",
    "thinking",
    "asking",
    "sorry",
    "glad",
    "happy to",
    "here",
    "just",
    "curious",
    "confused",
    "getting",
    "having",
    "writing",
    "reading",
    "planning",
    "about to",
    "currently trying",
    "stuck",
    "unable",
    "able to",
    "interested in learning",
    "a bit",
    "so ",
    "really",
    "still",
    "now",
    "also",
    "fine",
    "ok",
    "okay",
    "sure",
];
const HEDGES: &[&str] = &[
    "maybe", "might", "probably", "perhaps", "if ", "i think", "i guess",
];

/// Split a message into sentences: on `. ! ?` followed by whitespace or the end, and on line
/// breaks. Fenced code blocks are dropped.
fn sentences(text: &str) -> Vec<String> {
    let mut prose = String::new();
    let mut in_code = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if !in_code {
            prose.push_str(line);
            prose.push('\n');
        }
    }
    let chars: Vec<char> = prose.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c == '\n' {
            out.push(std::mem::take(&mut cur));
            continue;
        }
        cur.push(c);
        let end =
            matches!(c, '.' | '!' | '?') && chars.get(i + 1).is_none_or(|n| n.is_whitespace());
        if end {
            out.push(std::mem::take(&mut cur));
        }
    }
    out.push(cur);
    out.into_iter()
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .collect()
}

/// Confidence of `sentence` as a first-person fact, or `None`.
fn score(sentence: &str) -> Option<f32> {
    let n = sentence.chars().count();
    if !(MIN_LEN..=MAX_LEN).contains(&n) || sentence.ends_with('?') {
        return None;
    }
    let l = sentence.to_lowercase().replace('’', "'");
    const STRONG: &[&str] = &[
        "i prefer ",
        "i live in ",
        "we live in ",
        "i work at ",
        "i work for ",
        "i work as ",
    ];
    let base = if STRONG.iter().any(|p| l.starts_with(p)) {
        0.7
    } else if l.starts_with("my ")
        && l.split_whitespace()
            .take(6)
            .skip(1)
            .any(|w| w == "is" || w == "are")
    {
        0.6
    } else {
        let rest = l.strip_prefix("i am ").or_else(|| l.strip_prefix("i'm "))?;
        if NOT_FACTS.iter().any(|p| rest.starts_with(p)) {
            return None;
        }
        0.5
    };
    let mut c: f32 = base;
    if HEDGES.iter().any(|h| l.contains(h)) {
        c -= 0.2;
    }
    if n > 160 {
        c -= 0.2;
    }
    Some(c.clamp(0.3, 0.8))
}

fn tidy(s: &str) -> String {
    s.trim_end_matches(['.', '!']).trim().to_owned()
}

/// Candidates from one conversation's user messages, in order, without repeats within it.
pub fn extract(conv: &Conversation, source: Source, labeler: &dyn Labeler) -> Vec<Candidate> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for m in conv.messages.iter().filter(|m| m.role == Role::User) {
        for s in sentences(&m.text) {
            let Some(confidence) = score(&s) else {
                continue;
            };
            let text = tidy(&s);
            if !seen.insert(super::normalize(&text)) {
                continue;
            }
            out.push(Candidate {
                labels: labeler.suggest(&text),
                text,
                source,
                conversation_id: if conv.id.is_empty() {
                    "unknown".into()
                } else {
                    conv.id.clone()
                },
                message_ts: m.ts,
                confidence,
                part: None,
                derivation: DERIVATION.into(),
                note: None,
            });
        }
    }
    out
}

/// Candidates from an export's memory section (explicit memories, confidence 0.8).
pub fn extract_memories(
    entries: &[String],
    source: Source,
    labeler: &dyn Labeler,
) -> Vec<Candidate> {
    entries
        .iter()
        .map(|e| e.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|e| (MIN_LEN..=MAX_LEN).contains(&e.chars().count()))
        .map(|text| Candidate {
            labels: labeler.suggest(&text),
            text: tidy(&text),
            source,
            conversation_id: "memory".into(),
            message_ts: 0,
            confidence: 0.8,
            part: None,
            derivation: DERIVATION.into(),
            note: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::{KeywordLabeler, Message};
    use super::*;

    fn conv(texts: &[(Role, &str)]) -> Conversation {
        Conversation {
            id: "c".into(),
            title: String::new(),
            ts: 0,
            messages: texts
                .iter()
                .map(|(r, t)| Message {
                    role: *r,
                    text: (*t).into(),
                    ts: 7,
                })
                .collect(),
        }
    }

    #[test]
    fn patterns_roles_and_exclusions() {
        let c = conv(&[
            (Role::User, "Hi! I prefer green tea in the morning. Can you help me? I'm trying to cook.\nMy dentist is Dr Ruiz.\n```\nI am code\n```\nWe live in Bilbao"),
            (Role::Assistant, "I am an assistant. My name is Claude."),
            (Role::User, "I work at Acme Corp! I am vegetarian. I am not sure about this. Maybe I prefer coffee. I prefer coffee if it is strong. My dentist is Dr Ruiz."),
        ]);
        let got = extract(&c, Source::Claude, &KeywordLabeler);
        let texts: Vec<&str> = got.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "I prefer green tea in the morning",
                "My dentist is Dr Ruiz",
                "We live in Bilbao",
                "I work at Acme Corp",
                "I am vegetarian",
                "I prefer coffee if it is strong"
            ],
            "user only, anchored patterns, no questions/intentions/code, no repeats"
        );
        let conf: Vec<f32> = got.iter().map(|c| c.confidence).collect();
        assert_eq!(conf, [0.7, 0.6, 0.7, 0.7, 0.5, 0.5]);
        assert!(got
            .iter()
            .all(|c| (0.3..=0.8).contains(&c.confidence) && c.message_ts == 7));
        assert_eq!(got[0].provenance_source(), "import:claude");
        assert_eq!(got[0].origin_ref(), "c");
        assert!(got[1].labels.iter().any(|l| l.as_str() == "health"));
    }
}
