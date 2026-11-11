//! SPEC-08 §2 and §7: the heuristic extractor on the synthetic memories fixture against its
//! golden file. No malformed fact, ≥ 90 % of the golden facts, every gate branch (repaired,
//! joined, unsplit, dropped) exactly as expected.

use serde_json::Value;
use tabelion_core::import::dedup::jaccard;
use tabelion_core::import::extract2::{
    memory_candidates_counted, well_formed, Drops, HeuristicExtractor,
};
use tabelion_core::import::sensitivity::SensitiveLabeler;
use tabelion_core::import::v2::MemoryFile;
use tabelion_core::import::{normalize, Candidate};

fn fixture() -> (String, Value) {
    let raw = include_str!("fixtures/import/memories_shape_v1.json");
    let v: Value = serde_json::from_str(raw).expect("fixture");
    let golden: Value = serde_json::from_str(include_str!(
        "fixtures/import/memories_shape_v1.golden.json"
    ))
    .expect("golden");
    (
        v["conversations_memory"]
            .as_str()
            .expect("prose")
            .to_owned(),
        golden,
    )
}

fn heuristic() -> (Vec<Candidate>, Drops, Value) {
    let (prose, golden) = fixture();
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
    let (cands, _, golden) = heuristic();
    for c in &cands {
        assert!(
            well_formed(&c.text, None).is_ok(),
            "malformed: {:?} {:?}",
            c.text,
            well_formed(&c.text, None)
        );
    }
    let facts = golden_facts(&golden);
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
        "{found}/{} golden facts; missed: {missed:#?}\ngot: {:#?}",
        facts.len(),
        cands.iter().map(|c| &c.text).collect::<Vec<_>>()
    );
}

#[test]
fn gate_branches_are_exact() {
    let (cands, drops, golden) = heuristic();
    let by_text = |t: &str| cands.iter().find(|c| normalize(&c.text) == normalize(t));
    for (t, _, branch) in golden_facts(&golden) {
        if branch == "as-is" {
            continue;
        }
        let c = by_text(&t).unwrap_or_else(|| panic!("{branch} fact missing: {t}"));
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
            drops.0.get(cause).copied().unwrap_or(0) > 0,
            "{cause}: {drops:?}"
        );
    }
}

/// SPEC-08 §7: labels equal to golden on ≥ 90 % of facts, and every golden protected label
/// present (protected recall 1.0 on the fixture).
#[test]
fn labels_match_golden_and_protected_recall_is_total() {
    let (cands, _, golden) = heuristic();
    let mut equal = 0;
    let mut wrong = Vec::new();
    let mut missing_protected = Vec::new();
    let facts = golden_facts(&golden);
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
        "protected label missing:\n{}",
        missing_protected.join("\n")
    );
    assert!(
        equal * 10 >= facts.len() * 9,
        "labels equal on {equal}/{}:\n{}",
        facts.len(),
        wrong.join("\n")
    );
    println!(
        "labels equal on {equal}/{}; differing:\n{}",
        facts.len(),
        wrong.join("\n")
    );
}
