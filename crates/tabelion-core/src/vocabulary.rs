//! The canonical label vocabulary (SPEC-07.2 §2, ADR-0019): the label *names* agents may ask
//! for, published in the door's tool descriptions. It says nothing about which labels an owner
//! uses. The protected tier follows docs/PROTECTED-LABELS.md.

/// Every canonical label, general first, then the protected tier.
pub const CANONICAL: &[&str] = &[
    "work",
    "projects",
    "preferences",
    "food",
    "travel",
    "contact",
    "health",
    "mental",
    "legal",
    "finance",
    "family",
    "minor",
    "pii",
    "credentials",
];

/// The protected tier: identifiers inside these stay redacted unless `pii` is granted, and
/// the owner can't exempt them from redaction (ADR-0020).
pub const PROTECTED: &[&str] = &[
    "health",
    "mental",
    "legal",
    "finance",
    "family",
    "minor",
    "pii",
    "credentials",
];

/// Is `label` in the canonical vocabulary?
pub fn is_canonical(label: &str) -> bool {
    CANONICAL.contains(&label)
}

/// Is `label` in the protected tier?
pub fn is_protected(label: &str) -> bool {
    PROTECTED.contains(&label)
}

/// The canonical label an unknown one most likely meant (a plural, or one or two edits away),
/// for a "did you mean" hint.
pub fn suggest(label: &str) -> Option<&'static str> {
    let l = label.trim().to_lowercase();
    if let Some(c) = CANONICAL.iter().find(|c| l.strip_suffix('s') == Some(c)) {
        return Some(c);
    }
    CANONICAL
        .iter()
        .map(|c| (edit_distance(&l, c), *c))
        .filter(|(d, c)| *d <= 2 && *d < c.len() / 2 + 1)
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| c)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(ca != cb))
                .min(prev[j + 1] + 1)
                .min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vocabulary_and_suggestions() {
        assert!(PROTECTED.iter().all(|p| is_canonical(p)));
        assert!(is_canonical("contact") && !is_canonical("contacts"));
        assert_eq!(suggest("contacts"), Some("contact"));
        assert_eq!(suggest("helth"), Some("health"));
        assert_eq!(suggest("Finances"), Some("finance"));
        assert_eq!(suggest("banana"), None);
        assert_eq!(suggest("pi"), Some("pii"));
        assert_eq!(suggest("xyzzy"), None);
        assert!(is_protected("family") && !is_protected("contact"));
    }
}
