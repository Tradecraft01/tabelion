//! Outgoing-text redaction (SPEC-04 §5): emails, phone numbers, IBANs and user-flagged strings
//! are replaced unless the grant that covers the memory includes the label `pii`.
//!
//! Patterns err on the side of redacting (least data exposed): any run of 9+ digits with
//! common separators counts as a phone number.

use std::sync::OnceLock;

use regex::Regex;

/// Label that, when present in a covering grant, disables redaction.
pub const PII_LABEL: &str = "pii";

struct Patterns {
    rules: Vec<(Regex, &'static str)>,
}

fn patterns() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| {
        let rules = [
            (
                r"(?i)[a-z0-9._%+-]+@[a-z0-9-]+(?:\.[a-z0-9-]+)*\.[a-z]{2,}",
                "[email]",
            ),
            // IBAN: country code, check digits, 11-30 alphanumerics (spaces allowed).
            (r"\b[A-Z]{2}[0-9]{2}(?:[ ]?[A-Z0-9]){11,30}\b", "[iban]"),
            // Phone: optional +, then 9-15 digits with spaces, dots, dashes or parentheses.
            (r"(?:\+|\b)[0-9](?:[ ().-]{0,2}[0-9]){8,14}\b", "[phone]"),
        ];
        Patterns {
            rules: rules
                .into_iter()
                .filter_map(|(re, tag)| Regex::new(re).ok().map(|r| (r, tag)))
                .collect(),
        }
    })
}

/// A compiled redaction pass.
#[derive(Clone, Debug, Default)]
pub struct Redactor {
    flagged: Option<Regex>,
}

impl Redactor {
    /// Built-in patterns plus `flagged` strings (case-insensitive, matched literally).
    pub fn new(flagged: &[String]) -> Self {
        let alts: Vec<String> = flagged
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(regex::escape)
            .collect();
        let flagged = if alts.is_empty() {
            None
        } else {
            Regex::new(&format!("(?i)(?:{})", alts.join("|"))).ok()
        };
        Self { flagged }
    }

    /// Redacted copy of `text`.
    pub fn redact(&self, text: &str) -> String {
        let mut out = match &self.flagged {
            Some(re) => re.replace_all(text, "[redacted]").into_owned(),
            None => text.to_owned(),
        };
        for (re, tag) in &patterns().rules {
            if re.is_match(&out) {
                out = re.replace_all(&out, *tag).into_owned();
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_patterns() {
        let r = Redactor::new(&[]);
        assert_eq!(
            r.redact("Mail ana.perez+x@example.co.uk now"),
            "Mail [email] now"
        );
        assert_eq!(r.redact("Call +34 612 345 678."), "Call [phone].");
        assert_eq!(r.redact("Call (944) 123-4567"), "Call ([phone]");
        assert_eq!(
            r.redact("IBAN ES91 2100 0418 4502 0005 1332 ok"),
            "IBAN [iban] ok"
        );
        assert_eq!(r.redact("DE89370400440532013000"), "[iban]");
        assert_eq!(
            r.redact("Prefers green tea, 2 cups"),
            "Prefers green tea, 2 cups"
        );
        assert_eq!(r.redact("Born 1990-01-02"), "Born 1990-01-02");
    }

    #[test]
    fn flagged_strings_are_literal_and_case_insensitive() {
        let r = Redactor::new(&["Project Falcon".into(), "a+b".into(), " ".into()]);
        assert_eq!(
            r.redact("about project falcon and A+B, not ab"),
            "about [redacted] and [redacted], not ab"
        );
    }
}
