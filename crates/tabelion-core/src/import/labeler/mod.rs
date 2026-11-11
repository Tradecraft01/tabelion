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

pub mod en;
pub mod es;

/// The dictionary pass (SPEC-08 §4): the EN and ES tables ([`en`], [`es`]) over the folded
/// text, each label's negative phrases removed first. Value and cue detectors (`pii`,
/// `contact`, `minor`, PIN codes, ambiguous health words) are in
/// [`super::sensitivity::SensitiveLabeler`], the labeler imports use.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeywordLabeler;

/// Lowercase, accents folded, punctuation as spaces, padded with a space on each side, so a
/// term matches as `" term "`.
pub fn padded(text: &str) -> String {
    let f: String = super::gate::fold(text)
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    format!(" {} ", f.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// The first term of `label` in `text` (already [`padded`]), after its negative phrases.
pub fn term(text: &str, label: &str) -> Option<&'static str> {
    let mut t = text.to_owned();
    for (l, neg) in en::NEGATIVES.iter().chain(es::NEGATIVES) {
        if *l == label {
            for n in *neg {
                t = t.replace(&format!(" {n} "), " | ");
            }
        }
    }
    en::TERMS
        .iter()
        .chain(es::TERMS)
        .filter(|(l, _)| *l == label)
        .flat_map(|(_, terms)| terms.iter())
        .find(|k| t.contains(&format!(" {k} ")))
        .copied()
}

/// Labels the dictionaries can give, in table order.
pub fn dictionary_labels() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = Vec::new();
    for (l, _) in en::TERMS.iter().chain(es::TERMS) {
        if !v.contains(l) {
            v.push(l);
        }
    }
    v
}

impl Labeler for KeywordLabeler {
    fn suggest(&self, text: &str) -> Vec<Label> {
        self.explain(text).into_iter().map(|(l, _)| l).collect()
    }

    fn explain(&self, text: &str) -> Vec<(Label, String)> {
        let t = padded(text);
        let mut out: Vec<(Label, String)> = dictionary_labels()
            .into_iter()
            .filter_map(|l| Some((Label::new(l).ok()?, term(&t, l)?.to_owned())))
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
        assert_eq!(s("I prefer green tea"), ["food", "preferences"]);
        assert_eq!(s("I work at Acme with my brother"), ["family", "work"]);
        assert!(
            s("We live in Bilbao").is_empty(),
            "contact is a detector, not a word"
        );
        assert!(
            s("My email is a@b.es").is_empty(),
            "contact needs a value: a detector"
        );
        assert!(s("The sky is blue").is_empty());
        assert!(s("I am a teamster").is_empty(), "whole words only");
        assert_eq!(
            s("Va a terapia con una psicóloga"),
            ["mental"],
            "ES, accents folded"
        );
        assert!(s("The screen looks like a ticket").is_empty());
        assert_eq!(s("Keeps it in her password manager"), ["credentials"]);
        assert!(s("Rooms in partner studios").is_empty());
        let e = KeywordLabeler.explain("My dentist is Dr Ruiz");
        assert_eq!(e.len(), 1);
        assert_eq!((e[0].0.as_str(), e[0].1.as_str()), ("health", "dentist"));
    }

    #[test]
    fn tables_use_the_canonical_vocabulary_only() {
        for l in dictionary_labels() {
            assert!(crate::vocabulary::is_canonical(l), "{l}");
        }
        for (l, terms) in en::TERMS.iter().chain(es::TERMS) {
            for t in *terms {
                assert_eq!(padded(t).trim(), *t, "{l}: {t:?} must be folded and plain");
            }
        }
    }
}
