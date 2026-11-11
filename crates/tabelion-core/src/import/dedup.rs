//! Duplicate detection (SPEC-05 §5, SPEC-08 §5). Identical after [`normalize`] → dropped.
//! Otherwise [`likely_duplicate`]: a lexical check (content words, stop words EN/ES removed,
//! accents and plurals folded, containment ≥ 0.75), so it is called "likely duplicate", never
//! "semantic". Two facts that differ in a number or a negation are a **conflict**, not a
//! duplicate ("has two children" / "has three children"). Likely duplicates and conflicts are
//! proposed, flagged with the other memory's id, listed last in their review group.

use std::collections::{BTreeSet, HashSet};

/// Lowercase, punctuation removed, whitespace collapsed.
pub fn normalize(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn tokens(text: &str) -> HashSet<String> {
    normalize(text)
        .split(' ')
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Token-set Jaccard similarity in `[0, 1]` (two empty texts: 1).
pub fn jaccard(a: &str, b: &str) -> f64 {
    let (a, b) = (tokens(a), tokens(b));
    let union = a.union(&b).count();
    if union == 0 {
        return 1.0;
    }
    a.intersection(&b).count() as f64 / union as f64
}

/// How a fact relates to another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Likely {
    /// Probably the same fact in other words.
    Duplicate,
    /// The same fact with a different number or a negation: one of them is out of date.
    Conflict,
}

/// Containment threshold.
pub const CONTAINMENT: f64 = 0.75;

const STOP: &[&str] = &[
    // EN
    "the", "a", "an", "and", "or", "but", "of", "to", "in", "on", "at", "for", "with", "from", "by",
    "as", "is", "are", "was", "were", "be", "been", "has", "have", "had", "do", "does", "did",
    "that", "this", "which", "who", "it", "its", "he", "she", "they", "his", "her", "their",
    "them", "him", "i", "my", "me", "we", "our", "you", "your", "also", "very", "so", "user", "s",
    "about", "into", "than", "then", // ES
    "el", "la", "los", "las", "un", "una", "unos", "unas", "y", "e", "o", "u", "de", "del", "en",
    "con", "por", "para", "que", "es", "son", "esta", "estan", "su", "sus", "mi", "mis", "se",
    "le", "les", "lo", "al", "como", "muy", "tambien", "ha", "han",
];
const NEGATION: &[&str] = &[
    "not", "no", "never", "don't", "doesn't", "isn't", "aren't", "wasn't", "didn't", "won't",
    "can't", "cannot", "nunca", "ni", "jamas", "nor", "dont", "doesnt", "isnt", "didnt", "wont",
    "cant",
];
const NUMBER_WORDS: &[(&str, &str)] = &[
    ("one", "1"),
    ("two", "2"),
    ("three", "3"),
    ("four", "4"),
    ("five", "5"),
    ("six", "6"),
    ("seven", "7"),
    ("eight", "8"),
    ("nine", "9"),
    ("ten", "10"),
    ("uno", "1"),
    ("una", "1"),
    ("dos", "2"),
    ("tres", "3"),
    ("cuatro", "4"),
    ("cinco", "5"),
    ("seis", "6"),
    ("siete", "7"),
    ("ocho", "8"),
    ("nueve", "9"),
    ("diez", "10"),
];

/// Content words, numbers and negation of a fact.
struct Words {
    content: BTreeSet<String>,
    numbers: BTreeSet<String>,
    negated: bool,
}

fn plural_fold(w: &str) -> String {
    let n = w.chars().count();
    if n > 4 && w.ends_with("ies") {
        format!("{}y", &w[..w.len() - 3])
    } else if n > 4 && w.ends_with("es") && !w.ends_with("ses") {
        w[..w.len() - 2].to_owned()
    } else if n > 3 && w.ends_with('s') && !w.ends_with("ss") {
        w[..w.len() - 1].to_owned()
    } else {
        w.to_owned()
    }
}

fn words(text: &str) -> Words {
    let folded = super::gate::fold(text);
    let mut w = Words {
        content: BTreeSet::new(),
        numbers: BTreeSet::new(),
        negated: false,
    };
    for raw in folded.split(|c: char| !c.is_alphanumeric() && c != '\'') {
        let t = raw.trim_matches('\'');
        if t.is_empty() {
            continue;
        }
        if NEGATION.contains(&t) || t.ends_with("n't") {
            w.negated = true;
            continue;
        }
        if let Some((_, d)) = NUMBER_WORDS.iter().find(|(k, _)| *k == t) {
            w.numbers.insert((*d).to_owned());
            continue;
        }
        if t.chars().all(|c| c.is_ascii_digit()) {
            w.numbers.insert(t.trim_start_matches('0').to_owned());
            continue;
        }
        if STOP.contains(&t) {
            continue;
        }
        w.content.insert(plural_fold(t));
    }
    w
}

/// Whether `a` and `b` are probably the same fact (or the same fact in conflict). Both need
/// ≥ 3 content words (numbers count); containment `|A∩B| / min(|A|,|B|)` ≥ [`CONTAINMENT`].
pub fn likely_duplicate(a: &str, b: &str) -> Option<Likely> {
    let (x, y) = (words(a), words(b));
    if x.content.len() + x.numbers.len() < 3 || y.content.len() + y.numbers.len() < 3 {
        return None;
    }
    let small = x.content.len().min(y.content.len());
    if small == 0 {
        return None;
    }
    let common = x.content.intersection(&y.content).count();
    if (common as f64) < CONTAINMENT * small as f64 {
        return None;
    }
    let numbers_differ = !x.numbers.is_empty() && !y.numbers.is_empty() && x.numbers != y.numbers;
    if numbers_differ || x.negated != y.negated {
        Some(Likely::Conflict)
    } else {
        Some(Likely::Duplicate)
    }
}

/// True if `text` is a likely duplicate (or conflict) of any of `others`.
pub fn is_likely_duplicate<'a>(text: &str, others: impl IntoIterator<Item = &'a str>) -> bool {
    others
        .into_iter()
        .any(|o| likely_duplicate(text, o).is_some())
}

/// The first of `others` (`(id, text)`) that `text` likely duplicates or conflicts with.
pub fn first_likely<'a, I: Clone + 'a>(
    text: &str,
    others: impl IntoIterator<Item = (I, &'a str)>,
) -> Option<(Likely, I)> {
    others
        .into_iter()
        .find_map(|(id, o)| likely_duplicate(text, o).map(|l| (l, id)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_jaccard() {
        assert_eq!(normalize("  I prefer   GREEN tea! "), "i prefer green tea");
        assert_eq!(
            normalize("I prefer green tea"),
            normalize("i prefer green-tea.")
        );
        assert!((jaccard("a b c d", "a b c d") - 1.0).abs() < 1e-9);
        assert!((jaccard("a b", "c d")).abs() < 1e-9);
    }

    #[test]
    fn likely_duplicates_and_conflicts() {
        use Likely::*;
        let l = likely_duplicate;
        assert_eq!(
            l(
                "Nora goes to the gym three times a week",
                "Nora goes to the gym three times every week"
            ),
            Some(Duplicate)
        );
        assert_eq!(
            l(
                "Alex prefers Rust for backend services",
                "Alex prefers Rust for backend work and services"
            ),
            Some(Duplicate),
            "containment, not Jaccard"
        );
        assert_eq!(
            l(
                "Nora va a terapia por la ansiedad",
                "Nora va a terápia por ansiedad"
            ),
            Some(Duplicate),
            "accents folded"
        );
        assert_eq!(
            l("Nora has two children", "Nora has three children"),
            Some(Conflict)
        );
        assert_eq!(
            l("Nora has 2 children", "Nora has two children"),
            Some(Duplicate),
            "digits and number words are the same number"
        );
        assert_eq!(l("Alex eats meat", "Alex doesn't eat meat"), Some(Conflict));
        assert_eq!(l("I prefer green tea", "I prefer black coffee"), None);
        assert_eq!(l("Nora loves pintxos", "Nora"), None, "≥ 3 words each");
        assert_eq!(
            first_likely(
                "Nora has three children",
                [("a", "Nora lives in Getxo"), ("b", "Nora has two children")]
            ),
            Some((Conflict, "b"))
        );
    }
}
