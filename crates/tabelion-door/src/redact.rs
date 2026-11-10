//! Outgoing-text redaction (SPEC-04 §5): emails, phone numbers, IBANs and user-flagged strings
//! are replaced unless the grant that covers the memory includes the label `pii`.
//!
//! Per label (ADR-0020): in a memory whose labels are all in the owner's `shown_in` list
//! (default `contact`) and none protected, emails and phone numbers are served as written;
//! IBANs and flagged strings are still replaced.
//!
//! Patterns err on the side of redacting (least data exposed): any run of 9+ digits with
//! common separators counts as a phone number.

use std::sync::OnceLock;

use regex::Regex;

/// Label that, when present in a covering grant, disables redaction.
pub const PII_LABEL: &str = "pii";

/// Labels whose emails and phone numbers are shown when the owner hasn't chosen (ADR-0020).
pub const DEFAULT_SHOWN_IN: &[&str] = &["contact"];

/// Built-in rules that a `shown_in` label exempts (contact details), by tag.
const CONTACT_TAGS: &[&str] = &["[email]", "[phone]"];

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
#[derive(Clone, Debug)]
pub struct Redactor {
    flagged: Option<Regex>,
    /// Labels whose contact details are shown (never a protected label).
    shown_in: Vec<String>,
}

impl Default for Redactor {
    fn default() -> Self {
        Self::new(&[])
    }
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
        Self {
            flagged,
            shown_in: DEFAULT_SHOWN_IN.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    /// The same, with the owner's `shown_in` labels (protected ones are ignored).
    pub fn with_shown_in(mut self, labels: &[String]) -> Self {
        self.shown_in = labels
            .iter()
            .filter(|l| !tabelion_core::vocabulary::is_protected(l))
            .cloned()
            .collect();
        self
    }

    /// Labels whose contact details are shown.
    pub fn shown_in(&self) -> &[String] {
        &self.shown_in
    }

    /// Are contact details shown for a memory with these labels? All of them in `shown_in`.
    pub fn shows_contacts<'a>(&self, labels: impl IntoIterator<Item = &'a str>) -> bool {
        let mut any = false;
        for l in labels {
            any = true;
            if !self.shown_in.iter().any(|s| s == l) {
                return false;
            }
        }
        any
    }

    /// Redacted copy of `text` (every rule).
    pub fn redact(&self, text: &str) -> String {
        self.apply(text, false)
    }

    /// What an agent is served of a memory with `labels`: as written when a covering grant
    /// has `pii`; contact details kept when its labels are all `shown_in`; else redacted.
    pub fn serve<'a>(
        &self,
        text: &str,
        labels: impl IntoIterator<Item = &'a str>,
        pii: bool,
    ) -> String {
        if pii {
            return text.to_owned();
        }
        self.apply(text, self.shows_contacts(labels))
    }

    fn apply(&self, text: &str, keep_contacts: bool) -> String {
        let mut out = match &self.flagged {
            Some(re) => re.replace_all(text, "[redacted]").into_owned(),
            None => text.to_owned(),
        };
        for (re, tag) in &patterns().rules {
            if keep_contacts && CONTACT_TAGS.contains(tag) {
                continue;
            }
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

    #[test]
    fn contact_details_shown_per_label() {
        let r = Redactor::new(&["Ruiz".into()]);
        let t = "Dentist Dr. Ruiz: dr@clinic.es, +34 612 345 678, IBAN ES9121000418450200051332";
        let c = r.serve(t, ["contact"], false);
        assert!(
            c.contains("dr@clinic.es") && c.contains("+34 612 345 678"),
            "{c}"
        );
        assert!(
            c.contains("[iban]") && c.contains("[redacted]"),
            "IBAN and flagged stay hidden: {c}"
        );
        let h = r.serve(t, ["contact", "health"], false);
        assert!(
            h.contains("[email]") && h.contains("[phone]"),
            "protected keeps today's rules: {h}"
        );
        assert_eq!(r.serve(t, ["health"], true), t, "pii granted: as written");
        let none = Redactor::default().with_shown_in(&[]);
        assert!(none.serve(t, ["contact"], false).contains("[email]"));
        let prot = Redactor::default().with_shown_in(&["health".into(), "work".into()]);
        assert_eq!(
            prot.shown_in(),
            ["work"],
            "protected labels can't be exempted"
        );
        assert!(!r.shows_contacts(Vec::<&str>::new()));
    }
}
