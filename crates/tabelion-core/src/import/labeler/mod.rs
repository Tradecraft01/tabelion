//! Label suggestions (SPEC-05 §3). v1 is a keyword map; an LLM labeler is a stub behind the
//! `llm-labeler` feature. Suggestions are only suggestions: the owner decides at review.

use crate::model::Label;
use std::collections::HashMap;
use std::sync::OnceLock;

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

/// Whether `phrase` occurs in `padded` (a [`padded`] text) as whole words. No allocation:
/// the dictionaries are matched hundreds of times per fact.
pub fn has_phrase(padded: &str, phrase: &str) -> bool {
    let b = padded.as_bytes();
    padded.match_indices(phrase).any(|(i, _)| {
        let end = i + phrase.len();
        i > 0 && b[i - 1] == b' ' && b.get(end) == Some(&b' ')
    })
}

/// Words that may sit inside a proper name ("Museo del Prado", "Bank of America").
const NAME_PARTICLES: &[&str] = &[
    "de", "del", "la", "las", "los", "el", "of", "the", "y", "i", "da", "do", "di", "du", "van",
    "von", "le",
];

/// `text` with every capitalised multi-word proper name that is not at a sentence start
/// blanked out, so dictionary words inside it never match ("visited the Sagrada Família" gives
/// no `family`; SPEC-08 review C). All-caps tokens (tickers, acronyms) are not name words.
pub fn mask_proper_names(text: &str) -> String {
    let toks: Vec<&str> = text.split_whitespace().collect();
    let core = |w: &str| w.trim_matches(|c: char| !c.is_alphanumeric()).to_owned();
    let cap = |w: &str| {
        let c = core(w);
        let mut ch = c.chars();
        ch.next().is_some_and(char::is_uppercase)
            && c.chars().count() >= 2
            && c.chars().any(char::is_lowercase)
    };
    let ends = |w: &str| w.ends_with([',', ';', ':', '.', '!', '?', ')']);
    let mut masked = vec![false; toks.len()];
    let mut i = 0;
    while i < toks.len() {
        if !cap(toks[i]) {
            i += 1;
            continue;
        }
        let start = i;
        let opener = start == 0
            || toks[start - 1].ends_with(['.', '!', '?', ':'])
            || matches!(toks[start - 1], "-" | "*" | "•");
        let (mut j, mut caps) = (i, 0);
        let mut end = i;
        while j < toks.len() {
            if cap(toks[j]) {
                caps += 1;
                end = j;
                if ends(toks[j]) {
                    break;
                }
                j += 1;
            } else if NAME_PARTICLES.contains(&super::gate::fold(&core(toks[j])).as_str())
                && !ends(toks[j])
            {
                // One or more particles, then a capitalised word ("Museo de la Familia").
                let mut k = j;
                while k < toks.len()
                    && NAME_PARTICLES.contains(&super::gate::fold(&core(toks[k])).as_str())
                    && !ends(toks[k])
                {
                    k += 1;
                }
                if !toks.get(k).is_some_and(|n| cap(n)) {
                    break;
                }
                j = k;
            } else {
                break;
            }
        }
        if caps >= 2 && !opener {
            for m in masked.iter_mut().take(end + 1).skip(start) {
                *m = true;
            }
        }
        i = end + 1;
    }
    toks.iter()
        .zip(&masked)
        .map(|(t, m)| if *m { "|" } else { t })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The first term of `label` in `text` (already [`padded`]), after its negative phrases.
/// The reference reading of the tables; [`KeywordLabeler`] gets the same answer through an index.
pub fn term(text: &str, label: &str) -> Option<&'static str> {
    let mut t = std::borrow::Cow::Borrowed(text);
    for (l, neg) in en::NEGATIVES.iter().chain(es::NEGATIVES) {
        if *l == label {
            for n in *neg {
                if has_phrase(&t, n) {
                    t = std::borrow::Cow::Owned(t.replace(&format!(" {n} "), " | "));
                }
            }
        }
    }
    en::TERMS
        .iter()
        .chain(es::TERMS)
        .filter(|(l, _)| *l == label)
        .flat_map(|(_, terms)| terms.iter())
        .find(|k| has_phrase(&t, k))
        .copied()
}

/// One dictionary term: its label, its place in table order and the term.
type Entry = (&'static str, usize, &'static str);

/// Every term indexed by its first word, so a fact costs one lookup per word instead of one
/// substring search per term (SPEC-08 review: the fuzz test went from 9 s to 80 s).
fn index() -> &'static HashMap<&'static str, Vec<Entry>> {
    static I: OnceLock<HashMap<&'static str, Vec<Entry>>> = OnceLock::new();
    I.get_or_init(|| {
        let mut m: HashMap<&'static str, Vec<Entry>> = HashMap::new();
        let all = en::TERMS.iter().chain(es::TERMS);
        for (order, (l, k)) in all
            .flat_map(|(l, ts)| ts.iter().map(move |k| (*l, *k)))
            .enumerate()
        {
            let first = k.split(' ').next().unwrap_or(k);
            m.entry(first).or_default().push((l, order, k));
        }
        m
    })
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
        // Proper names are masked for the protected labels only (SPEC-08 review K): "the
        // Sagrada Família" gives no `family`, but "Territory Manager" still gives `work`.
        let (plain, masked) = (padded(text), padded(&mask_proper_names(text)));
        let for_label = |l: &str| {
            if crate::vocabulary::is_protected(l) {
                masked.as_str()
            } else {
                plain.as_str()
            }
        };
        // A label with a negative phrase in this text takes the reference path.
        let negated: Vec<&str> = en::NEGATIVES
            .iter()
            .chain(es::NEGATIVES)
            .filter(|(l, neg)| neg.iter().any(|n| has_phrase(for_label(l), n)))
            .map(|(l, _)| *l)
            .collect();
        let mut best: HashMap<&str, (usize, &str)> = HashMap::new();
        for w in plain.split(' ').filter(|w| !w.is_empty()) {
            for &(l, order, k) in index().get(w).into_iter().flatten() {
                let t = for_label(l);
                let found = if k.contains(' ') || t != plain {
                    has_phrase(t, k)
                } else {
                    true
                };
                if negated.contains(&l) || !found {
                    continue;
                }
                let e = best.entry(l).or_insert((order, k));
                if order < e.0 {
                    *e = (order, k);
                }
            }
        }
        let mut out: Vec<(Label, String)> = best
            .into_iter()
            .map(|(l, (_, k))| (l, k))
            .chain(
                negated
                    .iter()
                    .filter_map(|l| Some((*l, term(for_label(l), l)?))),
            )
            .filter_map(|(l, k)| Some((Label::new(l).ok()?, k.to_owned())))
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
    fn the_index_gives_the_reference_answer() {
        let bench = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../bench/labels/seed.jsonl"
        ))
        .expect("bench");
        let mut lines: Vec<String> = bench
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter_map(|v| v["text"].as_str().map(str::to_owned))
            .collect();
        lines.extend(
            [
                "Keeps it in her password manager",
                "Rooms in partner studios",
                "x",
            ]
            .map(str::to_owned),
        );
        assert!(lines.len() > 100);
        for text in &lines {
            let (plain, masked) = (padded(text), padded(&mask_proper_names(text)));
            let mut want: Vec<(Label, String)> = dictionary_labels()
                .into_iter()
                .filter_map(|l| {
                    let t = if crate::vocabulary::is_protected(l) {
                        &masked
                    } else {
                        &plain
                    };
                    Some((Label::new(l).ok()?, term(t, l)?.to_owned()))
                })
                .collect();
            want.sort();
            assert_eq!(KeywordLabeler.explain(text), want, "{text}");
        }
    }

    #[test]
    fn proper_names_never_give_a_dictionary_label() {
        assert_eq!(
            mask_proper_names("Iker loved the Sagrada Família in Barcelona."),
            "Iker loved the | | in Barcelona."
        );
        assert_eq!(
            mask_proper_names("They walked to the Museo del Prado, then ate."),
            "They walked to the | | | then ate."
        );
        assert_eq!(
            mask_proper_names("Sagrada Família is his favourite building"),
            "Sagrada Família is his favourite building",
            "a sentence start is left alone"
        );
        assert_eq!(
            mask_proper_names("He holds AAPL MSFT"),
            "He holds AAPL MSFT"
        );
        let s = |t: &str| -> Vec<String> {
            KeywordLabeler
                .suggest(t)
                .into_iter()
                .map(|l| l.as_str().to_owned())
                .collect()
        };
        assert!(!s("Iker loved the Sagrada Família in Barcelona").contains(&"family".into()));
        assert!(s("His family visited the Sagrada Família").contains(&"family".into()));
        // General labels still match inside a name (SPEC-08 review K).
        assert!(s("He was promoted to Territory Manager in 2024").contains(&"work".into()));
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
