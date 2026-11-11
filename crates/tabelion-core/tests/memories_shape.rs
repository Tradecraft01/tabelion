//! SPEC-08 §2 and §7: the heuristic extractor on the synthetic memories fixtures against their
//! golden files. No malformed fact, ≥ 90 % of the golden facts, every gate branch (repaired,
//! joined, unsplit, narrative, dropped) exactly as expected. `memories_shape_v2` has the shape
//! of a real export (SPEC-08 review G): one named subject, then paragraphs under bold headings
//! opening with He/His, long parenthetical lists, proper names holding dictionary words,
//! trading with tickers, a lone heading and a one-line paragraph.

use serde_json::Value;
use tabelion_core::import::dedup::jaccard;
use tabelion_core::import::extract2::{
    memory_candidates_counted, well_formed, Drops, HeuristicExtractor,
};
use tabelion_core::import::sensitivity::SensitiveLabeler;
use tabelion_core::import::v2::MemoryFile;
use tabelion_core::import::{normalize, Candidate};

const FIXTURES: [(&str, &str, &str); 2] = [
    (
        "v1",
        include_str!("fixtures/import/memories_shape_v1.json"),
        include_str!("fixtures/import/memories_shape_v1.golden.json"),
    ),
    (
        "v2",
        include_str!("fixtures/import/memories_shape_v2.json"),
        include_str!("fixtures/import/memories_shape_v2.golden.json"),
    ),
];

fn fixture(raw: &str, golden: &str) -> (String, Value) {
    let v: Value = serde_json::from_str(raw).expect("fixture");
    let golden: Value = serde_json::from_str(golden).expect("golden");
    (
        v["conversations_memory"]
            .as_str()
            .expect("prose")
            .to_owned(),
        golden,
    )
}

/// Each fixture's candidates, drops and golden.
fn all() -> Vec<(&'static str, Vec<Candidate>, Drops, Value)> {
    FIXTURES
        .iter()
        .map(|(name, raw, golden)| {
            let (c, d, g) = heuristic(raw, golden);
            (*name, c, d, g)
        })
        .collect()
}

fn heuristic(raw: &str, golden: &str) -> (Vec<Candidate>, Drops, Value) {
    let (prose, golden) = fixture(raw, golden);
    let file = MemoryFile {
        id: "shape".into(),
        prose,
    };
    let mut drops = Drops::default();
    let c = memory_candidates_counted(&file, &HeuristicExtractor, &SensitiveLabeler, &mut drops)
        .expect("extract");
    (c, drops, golden)
}

fn golden_facts(g: &Value) -> Vec<(String, Vec<String>, String)> {
    g["facts"]
        .as_array()
        .expect("facts")
        .iter()
        .map(|f| {
            (
                f["text"].as_str().expect("t").to_owned(),
                f["labels"]
                    .as_array()
                    .expect("l")
                    .iter()
                    .map(|l| l.as_str().expect("l").to_owned())
                    .collect(),
                f["branch"].as_str().expect("b").to_owned(),
            )
        })
        .collect()
}

#[test]
fn no_malformed_fact_and_90_percent_of_golden() {
    for (name, cands, _, golden) in all() {
        no_malformed(name, &cands, &golden);
    }
}

fn no_malformed(name: &str, cands: &[Candidate], golden: &Value) {
    for c in cands {
        // SPEC-08 review B: never a possessive or bare pronoun, never a lowercase letter.
        let first = c
            .text
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_lowercase();
        assert!(
            !["he", "she", "his", "her", "their", "its", "su", "sus", "they"]
                .contains(&first.as_str()),
            "{name}: opens with a pronoun: {}",
            c.text
        );
        assert!(
            !c.text.starts_with(char::is_lowercase),
            "{name}: lowercase: {}",
            c.text
        );
        if c.note.as_deref() == Some("narrative") {
            continue;
        }
        assert!(
            well_formed(&c.text, None).is_ok(),
            "malformed: {:?} {:?}",
            c.text,
            well_formed(&c.text, None)
        );
    }
    let facts = golden_facts(golden);
    let missed: Vec<&str> = facts
        .iter()
        .filter(|(t, _, _)| {
            let n = normalize(t);
            !cands
                .iter()
                .any(|c| normalize(&c.text) == n || jaccard(&c.text, t) >= 0.8)
        })
        .map(|(t, _, _)| t.as_str())
        .collect();
    let found = facts.len() - missed.len();
    assert!(
        found * 10 >= facts.len() * 9,
        "{name}: {found}/{} golden facts; missed: {missed:#?}\ngot: {:#?}",
        facts.len(),
        cands.iter().map(|c| &c.text).collect::<Vec<_>>()
    );
}

#[test]
fn gate_branches_are_exact() {
    for (name, cands, drops, golden) in all() {
        branches(name, &cands, &drops, &golden);
    }
}

fn branches(name: &str, cands: &[Candidate], drops: &Drops, golden: &Value) {
    // SPEC-08 review I: every sentence read is accounted for; the heuristic skips none.
    assert_eq!(drops.read, drops.accounted, "{name}: {:#?}", drops.lines);
    assert!(drops.read > 0);
    assert!(
        !drops.lines.iter().any(|(c, _)| *c == "not extracted"),
        "{name}: {:#?}",
        drops.lines
    );
    let by_text = |t: &str| cands.iter().find(|c| normalize(&c.text) == normalize(t));
    for (t, _, branch) in golden_facts(golden) {
        if branch == "as-is" {
            continue;
        }
        let c = by_text(&t).unwrap_or_else(|| panic!("{name}: {branch} fact missing: {t}"));
        match branch.as_str() {
            "repaired" => {
                assert!((c.confidence - 0.6).abs() < 1e-6, "{t}");
                assert!(
                    c.note
                        .as_deref()
                        .is_some_and(|n| n.starts_with("subject repaired: ")),
                    "{t}: {:?}",
                    c.note
                );
            }
            "joined" => {
                assert!((c.confidence - 0.7).abs() < 1e-6, "{t}");
                assert_eq!(
                    c.note.as_deref(),
                    Some("joined with the previous sentence"),
                    "{t}"
                );
            }
            "unsplit" => assert!(c.note.is_none(), "{t}"),
            "long" => {
                assert!((c.confidence - 0.5).abs() < 1e-6, "{t}");
                assert!(
                    c.note.as_deref().is_some_and(|n| n.starts_with("long")),
                    "{t}"
                );
            }
            "narrative" => {
                assert!((c.confidence - 0.4).abs() < 1e-6, "{t}");
                assert_eq!(c.note.as_deref(), Some("narrative"), "{t}");
            }
            other => panic!("unknown branch {other}"),
        }
    }
    // The Ane/Unai sentence is never split into a false "Ane attends the nursery".
    assert!(!cands
        .iter()
        .any(|c| c.text.starts_with("Her daughter Ane attends")));
    for d in golden["dropped"].as_array().expect("dropped") {
        let t = d["text"].as_str().expect("t");
        let cause = d["cause"].as_str().expect("c");
        assert!(
            !cands
                .iter()
                .any(|c| normalize(&c.text).contains(&normalize(t))),
            "should be dropped ({cause}): {t}"
        );
        assert!(
            drops.lines.iter().any(|(c, l)| *c == cause && l == t),
            "{name}: {cause}: listed with its text"
        );
    }
}

/// SPEC-08 §7: labels equal to golden on ≥ 90 % of facts, and every golden protected label
/// present (protected recall 1.0 on the fixture).
#[test]
fn labels_match_golden_and_protected_recall_is_total() {
    for (name, cands, _, golden) in all() {
        labels(name, &cands, &golden);
    }
}

fn labels(name: &str, cands: &[Candidate], golden: &Value) {
    let mut equal = 0;
    let mut wrong = Vec::new();
    let mut missing_protected = Vec::new();
    let facts = golden_facts(golden);
    for (t, want, _) in &facts {
        let Some(c) = cands.iter().find(|c| normalize(&c.text) == normalize(t)) else {
            continue;
        };
        let got: Vec<String> = c.labels.iter().map(|l| l.as_str().to_owned()).collect();
        let mut w = want.clone();
        w.sort();
        if got == w {
            equal += 1;
        } else {
            wrong.push(format!("{t}\n    want {w:?} got {got:?}"));
        }
        for l in want {
            if tabelion_core::vocabulary::is_protected(l) && !got.contains(l) {
                missing_protected.push(format!("{l}: {t}"));
            }
        }
    }
    assert!(
        missing_protected.is_empty(),
        "{name}: protected label missing:\n{}",
        missing_protected.join("\n")
    );
    assert!(
        equal * 10 >= facts.len() * 9,
        "{name}: labels equal on {equal}/{}:\n{}",
        facts.len(),
        wrong.join("\n")
    );
    println!(
        "labels equal on {equal}/{}; differing:\n{}",
        facts.len(),
        wrong.join("\n")
    );
}
