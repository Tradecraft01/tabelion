//! Duplicate detection (SPEC-05 §5, SPEC-08 §5). Identical after [`normalize`] → dropped.
//! Otherwise [`likely_duplicate`]: a lexical check (content words, stop words EN/ES removed,
//! accents and plurals folded, containment ≥ 0.75), so it is called "likely duplicate", never
//! "semantic". Two facts that differ in a number or a negation are a **conflict**, not a
//! duplicate ("has two children" / "has three children"). Likely duplicates and conflicts are
//! proposed, flagged with the other memory's id, listed last in their review group.
//!
//! Many facts are checked through a [`LikelyIndex`]: content word → facts, so a fact is compared
//! only with the facts sharing ≥ 2 content words with it (the same rule [`likely_duplicate`]
//! applies), not with every fact (SPEC-08 review: 5,000 candidates in well under 2 s).

use std::collections::{BTreeSet, HashMap, HashSet};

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

/// Content words two facts must share to be compared at all.
pub const MIN_SHARED: usize = 2;

/// Whether `a` and `b` are probably the same fact (or the same fact in conflict). Both need
/// ≥ 3 content words (numbers count), ≥ [`MIN_SHARED`] content words in common, and
/// containment `|A∩B| / min(|A|,|B|)` ≥ [`CONTAINMENT`].
pub fn likely_duplicate(a: &str, b: &str) -> Option<Likely> {
    likely(&words(a), &words(b))
}

fn likely(x: &Words, y: &Words) -> Option<Likely> {
    likely_sharing(x, y, x.content.intersection(&y.content).count())
}

/// [`likely`], given `common = |A∩B|` (the index already counted it).
fn likely_sharing(x: &Words, y: &Words, common: usize) -> Option<Likely> {
    if x.content.len() + x.numbers.len() < 3 || y.content.len() + y.numbers.len() < 3 {
        return None;
    }
    let small = x.content.len().min(y.content.len());
    if common < MIN_SHARED || (common as f64) < CONTAINMENT * small as f64 {
        return None;
    }
    // A conflict needs a value on both sides that the other lacks ("two children" / "three
    // children"); a value present in one fact and absent from the other ("joined in 2021" /
    // "joined in 2021 after five years") is a likely duplicate (SPEC-08 review M).
    let numbers_differ = !x.numbers.is_subset(&y.numbers) && !y.numbers.is_subset(&x.numbers);
    if numbers_differ || x.negated != y.negated {
        Some(Likely::Conflict)
    } else {
        Some(Likely::Duplicate)
    }
}

/// Does `new` add content words or numbers that `old` lacks (a new role, a date, a value)?
/// A likely duplicate that adds nothing is skipped silently; one that adds something is asked
/// about as an update (SPEC-09 §1, owner's decision of 2026-11-13).
pub fn adds_content(new: &str, old: &str) -> bool {
    let (n, o) = (words(new), words(old));
    !n.content.is_subset(&o.content) || !n.numbers.is_subset(&o.numbers)
}

/// Subject pronouns a repaired fact replaces with the owner's name (EN, ES).
const REPAIRED: &[&str] = &[
    "he", "she", "they", "his", "her", "their", "him", "them", "él", "ella", "su", "sus",
];

/// Is `new` the same sentence as `old` apart from a repaired subject ("He works at …" →
/// "Aitor works at …", "His sister …" → "Aitor's sister …")? Accepting it then supersedes the
/// old one automatically (SPEC-09 §7b.1).
pub fn repairs_subject(new: &str, old: &str) -> bool {
    let n: Vec<String> = normalize(new).split(' ').map(str::to_owned).collect();
    let o: Vec<String> = normalize(old).split(' ').map(str::to_owned).collect();
    let Some((first, rest)) = o.split_first() else {
        return false;
    };
    if !REPAIRED.contains(&first.as_str()) || rest.is_empty() || n.len() <= rest.len() {
        return false;
    }
    let (head, tail) = n.split_at(n.len() - rest.len());
    tail == rest
        && (1..=4).contains(&head.len())
        && !head.iter().any(|w| REPAIRED.contains(&w.as_str()))
        && new.trim().chars().next().is_some_and(char::is_uppercase)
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

/// Facts indexed by content word, for checking many facts against many ([`likely_duplicate`]
/// on each pair sharing ≥ [`MIN_SHARED`] content words, in insertion order).
pub struct LikelyIndex<I> {
    facts: Vec<(I, Words)>,
    by_word: HashMap<String, Vec<u32>>,
}

impl<I: Clone> Default for LikelyIndex<I> {
    fn default() -> Self {
        Self {
            facts: Vec::new(),
            by_word: HashMap::new(),
        }
    }
}

impl<I: Clone> LikelyIndex<I> {
    /// An empty index.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a fact under `id`.
    pub fn push(&mut self, id: I, text: &str) {
        self.insert(id, words(text));
    }

    /// [`first`](Self::first), then [`push`](Self::push) the same text (one tokenisation):
    /// a batch checked against the facts before it.
    pub fn first_then_push(&mut self, id: I, text: &str) -> Option<(Likely, I)> {
        let w = words(text);
        let hit = self.first_words(&w);
        self.insert(id, w);
        hit
    }

    fn insert(&mut self, id: I, w: Words) {
        let n = self.facts.len() as u32;
        for c in &w.content {
            self.by_word.entry(c.clone()).or_default().push(n);
        }
        self.facts.push((id, w));
    }

    /// The first fact (in insertion order) that `text` likely duplicates or conflicts with:
    /// the same answer as [`first_likely`] over the facts in order.
    pub fn first(&self, text: &str) -> Option<(Likely, I)> {
        self.first_words(&words(text))
    }

    fn first_words(&self, w: &Words) -> Option<(Likely, I)> {
        // Dense counters (a hash map per query costs more than the comparisons it saves).
        // shared[i] = |A∩B| for fact i: each content word is listed once per fact.
        let mut shared = vec![0u32; self.facts.len()];
        let mut near: Vec<u32> = Vec::new();
        for c in &w.content {
            for &i in self.by_word.get(c).into_iter().flatten() {
                let n = &mut shared[i as usize];
                *n += 1;
                if *n as usize == MIN_SHARED {
                    near.push(i);
                }
            }
        }
        near.sort_unstable();
        near.into_iter().find_map(|i| {
            let (id, f) = &self.facts[i as usize];
            likely_sharing(w, f, shared[i as usize] as usize).map(|l| (l, id.clone()))
        })
    }

    /// Number of facts indexed.
    pub fn len(&self) -> usize {
        self.facts.len()
    }

    /// No fact indexed yet.
    pub fn is_empty(&self) -> bool {
        self.facts.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repaired_subject_is_the_same_fact() {
        assert!(repairs_subject(
            "Aitor works as a designer at Hiru Labs",
            "He works as a designer at Hiru Labs"
        ));
        assert!(repairs_subject(
            "Aitor's sister lives in Bilbao",
            "His sister lives in Bilbao"
        ));
        assert!(
            !repairs_subject(
                "Aitor Pascual prefers aisle seats",
                "They prefer aisle seats"
            ),
            "the verb changed too"
        );
        assert!(!repairs_subject(
            "Aitor works as a designer at Hiru Labs in Bilbao",
            "He works as a designer at Hiru Labs"
        ));
        assert!(!repairs_subject(
            "He works at Hiru Labs",
            "He works at Hiru Labs"
        ));
        assert!(!repairs_subject(
            "Laura works at Hiru",
            "Aitor works at Hiru"
        ));
        assert!(!repairs_subject("aitor works at Hiru", "He works at Hiru"));
    }

    #[test]
    fn adds_content_tells_an_update_from_a_repeat() {
        let old = "Aitor Zubia is a senior data engineer at Txalaparta Analytics in Donostia";
        assert!(adds_content(
            "Aitor was promoted to Lead Data Engineer in 2024",
            old
        ));
        let old = "Aitor joined the company in 2021 after five years at a consultancy in Bilbao";
        assert!(!adds_content("Aitor joined the company in 2021", old));
        assert!(
            adds_content("Aitor joined the company in 2022", old),
            "a number"
        );
    }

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
        assert_eq!(
            l(
                "Aitor joined Txalaparta Analytics in 2021",
                "Aitor joined Txalaparta Analytics in 2021 after five years at a consultancy"
            ),
            Some(Duplicate),
            "a value in one and not the other is no conflict"
        );
        assert_eq!(
            l(
                "Aitor joined Txalaparta in 2021",
                "Aitor joined Txalaparta in 2022"
            ),
            Some(Conflict)
        );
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

    /// A synthetic import: `n` facts about a few people, some reworded, some with another number.
    fn synthetic(n: usize) -> Vec<String> {
        let who = ["Nora", "Mikel", "Ane", "Unai", "Iker", "Sam"];
        let verb = [
            "likes", "visits", "plays", "reads", "cooks", "buys", "fixes", "paints",
        ];
        let what = [
            "tea", "museums", "chess", "novels", "pintxos", "bikes", "boats", "walls", "jazz",
            "maps", "trains", "gardens", "cheese", "poems", "clocks", "kites",
        ];
        let when = [
            "on Mondays",
            "every weekend",
            "in summer",
            "at night",
            "with friends",
        ];
        (0..n)
            .map(|i| {
                let (a, b, c, d) = (i % 6, (i / 6) % 8, (i / 48) % 16, (i / 768) % 5);
                match i % 10 {
                    0 => format!(
                        "{} {} {} {} times a week",
                        who[a],
                        verb[b],
                        what[c],
                        i % 4 + 1
                    ),
                    1 => format!("{} never {} {} {}", who[a], verb[b], what[c], when[d]),
                    _ => format!("{} {} {} {} with kit{i}", who[a], verb[b], what[c], when[d]),
                }
            })
            .collect()
    }

    #[test]
    fn the_index_gives_the_pairwise_answer() {
        let facts = synthetic(400);
        let mut idx = LikelyIndex::new();
        let mut flagged = 0;
        for (i, f) in facts.iter().enumerate() {
            let want = first_likely(
                f,
                facts[..i].iter().enumerate().map(|(j, t)| (j, t.as_str())),
            );
            let got = idx.first(f);
            assert_eq!(got, want, "{f}");
            flagged += usize::from(got.is_some());
            idx.push(i, f);
        }
        assert!(
            flagged > 0,
            "the synthetic set has duplicates and conflicts"
        );
        assert_eq!(idx.len(), 400);
    }

    #[test]
    fn five_thousand_candidates_deduplicate_in_under_two_seconds() {
        let facts = synthetic(5_000);
        let t = std::time::Instant::now();
        let mut idx = LikelyIndex::new();
        let mut flagged = 0;
        for (i, f) in facts.iter().enumerate() {
            flagged += usize::from(idx.first_then_push(i, f).is_some());
        }
        let took = t.elapsed();
        println!("5,000 candidates: {took:?}, {flagged} flagged");
        assert!(flagged > 0);
        assert!(took.as_secs_f64() < 2.0, "5,000 candidates took {took:?}");
    }

    #[test]
    fn one_shared_word_is_never_a_duplicate() {
        assert_eq!(
            likely_duplicate("Nora 2 3", "Nora 2 3"),
            None,
            "one content word"
        );
    }
}
