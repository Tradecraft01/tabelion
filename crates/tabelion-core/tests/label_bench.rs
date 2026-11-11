//! SPEC-08 §7: the label bench. `bench/labels/seed.jsonl` holds synthetic labelled lines (EN
//! and ES); the rule pass is scored per label. Fails when a protected class's recall is under
//! 0.95, or when more than 10 % of benign lines (no protected label expected) get a protected
//! label. Phase 2 grows the file; it never shrinks.
//! `cargo test -p tabelion-core --test label_bench -- --nocapture` prints the table.

use std::collections::BTreeMap;

use serde_json::Value;
use tabelion_core::import::sensitivity::SensitiveLabeler;
use tabelion_core::import::Labeler;
use tabelion_core::vocabulary::{is_protected, CANONICAL, PROTECTED};

#[test]
fn rule_pass_on_the_seed_bench() {
    let raw = include_str!("../../../bench/labels/seed.jsonl");
    let lines: Vec<Value> = raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("jsonl"))
        .collect();
    assert!(
        lines.len() >= 120,
        "the bench never shrinks: {}",
        lines.len()
    );

    // (tp, fp, fn) per label
    let mut score: BTreeMap<&str, (usize, usize, usize)> = BTreeMap::new();
    let (mut benign, mut over) = (0usize, Vec::new());
    let mut misses: Vec<String> = Vec::new();
    for v in &lines {
        let text = v["text"].as_str().expect("text");
        let want: Vec<&str> = v["labels"]
            .as_array()
            .expect("labels")
            .iter()
            .map(|l| l.as_str().expect("label"))
            .collect();
        for l in &want {
            assert!(CANONICAL.contains(l), "not canonical: {l}");
        }
        let got: Vec<String> = SensitiveLabeler
            .suggest(text)
            .iter()
            .map(|l| l.as_str().to_owned())
            .collect();
        for l in CANONICAL {
            let (w, g) = (want.contains(l), got.iter().any(|x| x == l));
            let e = score.entry(l).or_default();
            match (w, g) {
                (true, true) => e.0 += 1,
                (false, true) => e.1 += 1,
                (true, false) => {
                    e.2 += 1;
                    if is_protected(l) {
                        misses.push(format!("{l}: {text}"));
                    }
                }
                _ => {}
            }
        }
        if !want.iter().any(|l| is_protected(l)) {
            benign += 1;
            if got.iter().any(|l| is_protected(l)) {
                over.push(format!("{got:?}: {text}"));
            }
        }
    }
    println!(
        "{:<12} {:>4} {:>4} {:>4}  precision recall",
        "label", "tp", "fp", "fn"
    );
    for (l, (tp, fp, fn_)) in &score {
        let p = if tp + fp == 0 {
            1.0
        } else {
            *tp as f64 / (tp + fp) as f64
        };
        let r = if tp + fn_ == 0 {
            1.0
        } else {
            *tp as f64 / (tp + fn_) as f64
        };
        println!("{l:<12} {tp:>4} {fp:>4} {fn_:>4}  {p:>9.2} {r:>6.2}");
    }
    let over_rate = over.len() as f64 / benign.max(1) as f64;
    println!(
        "benign lines: {benign}, over-labelled with a protected label: {:.2}",
        over_rate
    );

    for l in PROTECTED {
        let (tp, _, fn_) = score[l];
        assert!(tp + fn_ >= 8, "{l}: at least 8 lines, has {}", tp + fn_);
        let r = tp as f64 / (tp + fn_) as f64;
        assert!(
            r >= 0.95,
            "{l} recall {r:.2} < 0.95; missed:\n{}",
            misses.join("\n")
        );
    }
    assert!(benign >= 40, "at least 40 benign lines, has {benign}");
    assert!(
        over_rate <= 0.10,
        "benign over-labelling {over_rate:.2} > 0.10:\n{}",
        over.join("\n")
    );
}
