//! Label suggestions (SPEC-05 §3). v1 is a keyword map; an LLM labeler is a stub behind the
//! `llm-labeler` feature. Suggestions are only suggestions: the owner decides at review.

use crate::model::Label;

/// Suggests labels for a candidate's text.
pub trait Labeler: Send + Sync {
    /// Sorted, de-duplicated suggestions (may be empty).
    fn suggest(&self, text: &str) -> Vec<Label>;

    /// Each suggested label with the term or detector that produced it (`tabelion import
    /// --dry-run`; shown on the owner's terminal only, never logged).
    fn explain(&self, text: &str) -> Vec<(Label, String)> {
        self.suggest(text)
            .into_iter()
            .map(|l| (l, "?".to_owned()))
            .collect()
    }
}

/// Keyword map over seven labels: work, family, health, finance, contact, preferences,
/// projects. Words match whole tokens; phrases match as substrings of the lowercased text.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeywordLabeler;

const MAP: &[(&str, &[&str])] = &[
    (
        "work",
        &[
            "works",
            "working",
            "employed",
            "developers",
            "engineers",
            "designers",
            "mentor",
            "mentors",
            "meetings",
            "nurse",
            "teacher",
            "lawyer",
            "consultant",
            "analyst",
            "researcher",
            "shifts",
            "work",
            "job",
            "office",
            "company",
            "employer",
            "colleague",
            "colleagues",
            "manager",
            "boss",
            "career",
            "team",
            "client",
            "clients",
            "engineer",
            "developer",
            "designer",
        ],
    ),
    (
        "family",
        &[
            "partner's",
            "daughters",
            "sons",
            "kid",
            "spouse",
            "married",
            "girlfriend",
            "boyfriend",
            "fiance",
            "fiancée",
            "wife",
            "husband",
            "partner",
            "son",
            "daughter",
            "kids",
            "children",
            "child",
            "mother",
            "father",
            "mom",
            "mum",
            "dad",
            "brother",
            "sister",
            "family",
            "baby",
            "parents",
            "grandmother",
            "grandfather",
        ],
    ),
    (
        "health",
        &[
            "penicillin",
            "medications",
            "prescription",
            "diagnosed",
            "therapy",
            "anxiety",
            "depression",
            "adhd",
            "insomnia",
            "migraine",
            "migraines",
            "marathon",
            "marathons",
            "gym",
            "fitness",
            "exercise",
            "trains",
            "training",
            "clinic",
            "hospital",
            "allergic",
            "allergy",
            "allergies",
            "doctor",
            "dentist",
            "medication",
            "diet",
            "vegetarian",
            "vegan",
            "gluten",
            "diabetes",
            "diabetic",
            "asthma",
            "health",
            "surgery",
            "therapist",
            "pregnant",
            "injury",
            "lactose",
        ],
    ),
    (
        "finance",
        &[
            "saving",
            "invests",
            "investment",
            "investments",
            "stocks",
            "insurance",
            "credit",
            "mortgage's",
            "bank",
            "salary",
            "budget",
            "mortgage",
            "rent",
            "invest",
            "investing",
            "pension",
            "tax",
            "taxes",
            "iban",
            "savings",
            "loan",
            "debt",
            "income",
        ],
    ),
    (
        "contact",
        &[
            "email", "phone", "address", "live in", "lives in", "number", "@", "postcode",
            "zip code",
        ],
    ),
    (
        "preferences",
        &[
            "prefers",
            "likes",
            "loves",
            "enjoys",
            "dislikes",
            "hates",
            "favourites",
            "favorites",
            "prefer",
            "like",
            "love",
            "favorite",
            "favourite",
            "hate",
            "dislike",
            "enjoy",
        ],
    ),
    (
        "projects",
        &[
            "preparing",
            "talk",
            "conference",
            "working on",
            "project",
            "projects",
            "building",
            "startup",
            "side project",
            "repo",
            "app",
            "prototype",
        ],
    ),
];

impl Labeler for KeywordLabeler {
    fn suggest(&self, text: &str) -> Vec<Label> {
        self.explain(text).into_iter().map(|(l, _)| l).collect()
    }

    fn explain(&self, text: &str) -> Vec<(Label, String)> {
        let lower = text.to_lowercase();
        let words: std::collections::HashSet<&str> = lower
            .split(|c: char| !c.is_alphanumeric() && c != '@')
            .filter(|w| !w.is_empty())
            .collect();
        let mut out: Vec<(Label, String)> = MAP
            .iter()
            .filter_map(|(label, keys)| {
                let k = keys.iter().find(|k| {
                    if k.contains(' ') || **k == "@" {
                        lower.contains(**k)
                    } else {
                        words.contains(**k)
                    }
                })?;
                Some((Label::new(*label).ok()?, (*k).to_owned()))
            })
            .collect();
        out.sort();
        out.dedup_by(|a, b| a.0 == b.0);
        out
    }
}

/// LLM-suggested labels (SPEC-05 §3): a stub until a curation model is wired (ARCHITECTURE
/// §4). It suggests nothing and says so in the log.
#[cfg(feature = "llm-labeler")]
#[derive(Clone, Copy, Debug, Default)]
pub struct LlmLabeler;

#[cfg(feature = "llm-labeler")]
impl Labeler for LlmLabeler {
    fn suggest(&self, _text: &str) -> Vec<Label> {
        tracing::warn!("LlmLabeler is a stub; no labels suggested");
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(t: &str) -> Vec<String> {
        KeywordLabeler
            .suggest(t)
            .iter()
            .map(|l| l.as_str().to_owned())
            .collect()
    }

    #[test]
    fn keyword_map() {
        assert_eq!(s("My dentist is Dr Ruiz"), ["health"]);
        assert_eq!(s("I prefer green tea"), ["preferences"]);
        assert_eq!(s("We live in Bilbao"), ["contact"]);
        assert_eq!(s("I work at Acme with my brother"), ["family", "work"]);
        assert_eq!(s("My email is a@b.es"), ["contact"]);
        assert!(s("The sky is blue").is_empty());
        assert!(s("I am a teamster").is_empty(), "whole words only");
        let e = KeywordLabeler.explain("My dentist is Dr Ruiz");
        assert_eq!(e.len(), 1);
        assert_eq!((e[0].0.as_str(), e[0].1.as_str()), ("health", "dentist"));
    }
}
