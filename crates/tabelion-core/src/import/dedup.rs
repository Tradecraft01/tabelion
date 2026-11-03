//! Duplicate detection (SPEC-05 §5): identical after [`normalize`] → dropped; token Jaccard
//! above [`NEAR`] → flagged `possible_duplicate` for the reviewer.

use std::collections::HashSet;

/// Jaccard threshold for a near-duplicate.
pub const NEAR: f64 = 0.8;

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

/// True if `text` is a near-duplicate (Jaccard > [`NEAR`]) of any of `others`.
pub fn is_near_duplicate<'a>(text: &str, others: impl IntoIterator<Item = &'a str>) -> bool {
    others.into_iter().any(|o| jaccard(text, o) > NEAR)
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
        assert!(is_near_duplicate(
            "I prefer green tea in the morning every day",
            ["I prefer green tea in the morning, every single day"]
        ));
        assert!(!is_near_duplicate(
            "I prefer green tea",
            ["I prefer black coffee"]
        ));
    }
}
