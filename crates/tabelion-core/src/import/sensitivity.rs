//! Sensitivity (SPEC-05b §5): candidates are auto-labelled `health`, `finance`, `family`,
//! `contact` (the keyword map) and `pii` (identifiers: emails, phone numbers, IBANs, ID and
//! passport numbers, dates of birth, street addresses). A memory is served only when *all* its
//! labels are granted (ADR-0009), so a `pii` memory needs a grant that includes `pii`.
//! Review groups proposals by their most sensitive label.

use super::labeler::{KeywordLabeler, Labeler};
use crate::model::Label;

/// Most sensitive first: the order review groups by.
pub const SENSITIVE: [&str; 5] = ["pii", "health", "finance", "family", "contact"];

/// The review group of a memory with `labels`: its most sensitive label, else its first
/// label, else `unlabelled`.
pub fn group_of(labels: &[Label]) -> String {
    SENSITIVE
        .iter()
        .find(|s| labels.iter().any(|l| l.as_str() == **s))
        .map(|s| (*s).to_owned())
        .or_else(|| labels.first().map(|l| l.as_str().to_owned()))
        .unwrap_or_else(|| "unlabelled".into())
}

/// Sort key for a group name: sensitive groups first, in [`SENSITIVE`] order.
pub fn group_rank(group: &str) -> (usize, String) {
    (
        SENSITIVE
            .iter()
            .position(|s| *s == group)
            .unwrap_or(SENSITIVE.len()),
        group.to_owned(),
    )
}

fn digits(s: &str) -> usize {
    s.chars().filter(char::is_ascii_digit).count()
}

/// Whether `text` carries a personal identifier.
pub fn has_pii(text: &str) -> bool {
    pii_detector(text).is_some()
}

/// The detector that finds a personal identifier in `text` (`email`, `phone`, `iban`,
/// `id-word`, `street-number`), if any.
pub fn pii_detector(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    // Email: local@domain.tld
    let email = text.split_whitespace().any(|w| {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '@' && c != '.');
        match w.split_once('@') {
            Some((a, d)) => {
                !a.is_empty() && d.contains('.') && !d.starts_with('.') && !d.ends_with('.')
            }
            None => false,
        }
    });
    // Phone: a run of digits, spaces, dashes, dots, parentheses and a leading + with ≥ 9 digits.
    let phone = {
        let mut best = 0;
        let mut run = String::new();
        for c in text.chars().chain(std::iter::once('x')) {
            if c.is_ascii_digit() || matches!(c, ' ' | '-' | '.' | '(' | ')' | '+') {
                run.push(c);
            } else {
                best = best.max(digits(&run));
                run.clear();
            }
        }
        best >= 9
    };
    // IBAN: two letters, two digits, then ≥ 10 alphanumerics (spaces allowed).
    let iban = {
        let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        let b = compact.as_bytes();
        (0..b.len().saturating_sub(14)).any(|i| {
            b[i].is_ascii_uppercase()
                && b[i + 1].is_ascii_uppercase()
                && b[i + 2].is_ascii_digit()
                && b[i + 3].is_ascii_digit()
                && b[i + 4..]
                    .iter()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .count()
                    >= 10
                && (i == 0 || !b[i - 1].is_ascii_alphanumeric())
        })
    };
    const ID_WORDS: &[&str] = &[
        "passport",
        "dni",
        "nie ",
        "nif",
        "ssn",
        "social security",
        "national id",
        "id number",
        "id card",
        "driver's licence",
        "driver's license",
        "driving licence",
        "tax id",
        "date of birth",
        "born on",
        "birthday is",
        "was born",
        "address is",
        "home address",
        "lives at ",
        "live at ",
    ];
    let id = ID_WORDS.iter().any(|w| lower.contains(w));
    // Street address: a number next to a street word.
    const STREET: &[&str] = &[
        "street", "st.", "avenue", "ave", "road", "rd.", "lane", "calle", "kalea", "avenida",
        "plaza", "strasse", "straße", "rue",
    ];
    let words: Vec<&str> = lower.split_whitespace().collect();
    let num = |s: &str| {
        let s = s.trim_matches(',');
        !s.is_empty() && s.len() <= 5 && s.chars().all(|c| c.is_ascii_digit())
    };
    let street = |s: &str| STREET.contains(&s.trim_matches(','));
    // A house number up to four words before a street word, or two after it.
    let address = (0..words.len()).any(|j| {
        street(words[j])
            && (j.saturating_sub(4)..(j + 3).min(words.len())).any(|k| k != j && num(words[k]))
    }) || lower.contains("postcode")
        || lower.contains("zip code")
        || lower.contains("postal code");
    [
        (email, "email"),
        (iban, "iban"),
        (phone, "phone"),
        (id, "id-word"),
        (address, "street-number"),
    ]
    .into_iter()
    .find_map(|(hit, name)| hit.then_some(name))
}

/// The import labeler: [`KeywordLabeler`] plus `pii` (SPEC-05b §5).
#[derive(Clone, Copy, Debug, Default)]
pub struct SensitiveLabeler;

impl Labeler for SensitiveLabeler {
    fn suggest(&self, text: &str) -> Vec<Label> {
        self.explain(text).into_iter().map(|(l, _)| l).collect()
    }

    fn explain(&self, text: &str) -> Vec<(Label, String)> {
        let mut v = KeywordLabeler.explain(text);
        if let Some(d) = pii_detector(text) {
            if let Ok(l) = Label::new("pii") {
                v.push((l, d.to_owned()));
            }
        }
        v.sort();
        v.dedup_by(|a, b| a.0 == b.0);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(t: &str) -> Vec<String> {
        SensitiveLabeler
            .suggest(t)
            .iter()
            .map(|l| l.as_str().to_owned())
            .collect()
    }

    #[test]
    fn identifiers_are_pii() {
        for t in [
            "My email is alex.doe@example.com",
            "Call me on +34 600 123 456",
            "My IBAN is ES91 2100 0418 4502 0005 1332",
            "My passport number is X1234567",
            "I was born on 3 March 1990",
            "I live at 12 Gran Via street",
            "Alex's address is Calle Mayor 5",
        ] {
            assert!(has_pii(t), "{t}");
        }
        for t in [
            "I prefer green tea",
            "I run 10 km on Tuesdays",
            "Alex is 34",
            "The meeting is at 10.30",
            "Version 2.0.1 shipped in 2024",
        ] {
            assert!(!has_pii(t), "{t}");
        }
        assert_eq!(s("My email is a@b.es"), ["contact", "pii"]);
        assert_eq!(s("My dentist is Dr Ruiz"), ["health"]);
    }

    #[test]
    fn groups_by_most_sensitive_label() {
        let l = |v: &[&str]| {
            v.iter()
                .map(|x| Label::new(*x).expect("l"))
                .collect::<Vec<_>>()
        };
        assert_eq!(group_of(&l(&["contact", "pii"])), "pii");
        assert_eq!(group_of(&l(&["family", "health"])), "health");
        assert_eq!(group_of(&l(&["preferences", "work"])), "preferences");
        assert_eq!(group_of(&[]), "unlabelled");
        assert!(group_rank("pii") < group_rank("contact"));
        assert!(group_rank("contact") < group_rank("aaa"));
    }
}
