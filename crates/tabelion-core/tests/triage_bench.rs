//! SPEC-09 §1 and "Fixtures and CI": triage on the label bench. `bench/labels/seed.jsonl`
//! (every line carries `sensitive: true|false`) and `bench/labels/triage.jsonl` (sensitive
//! lines phrased so the labeller's dictionaries may miss them, and benign lines with words a
//! stricter pass might catch) are placed with the rule pass and the rule veto, as a whole
//! sentence (0.8), about the owner, with no duplicate. **CI fails if any `sensitive: true`
//! line lands in Ready (false-safe rate 0).** The Ask rate (target ≤ 20 %) and the
//! wrongly-locked rate are printed, not enforced.
//! `cargo test -p tabelion-core --test triage_bench -- --nocapture` prints them.

use serde_json::Value;
use tabelion_core::import::sensitivity::SensitiveLabeler;
use tabelion_core::import::triage::{triage, Flag, Group, RuleVeto, Signals, Veto};
use tabelion_core::import::Labeler;

fn lines(raw: &str) -> Vec<(String, bool)> {
    raw.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let v: Value = serde_json::from_str(l).expect("jsonl");
            (
                v["text"].as_str().expect("text").to_owned(),
                v["sensitive"]
                    .as_bool()
                    .expect("every line has `sensitive`"),
            )
        })
        .collect()
}

#[test]
fn no_sensitive_line_is_ready() {
    let mut all = lines(include_str!("../../../bench/labels/seed.jsonl"));
    let extra = lines(include_str!("../../../bench/labels/triage.jsonl"));
    assert!(extra.len() >= 25, "the triage bench never shrinks");
    all.extend(extra);
    let (mut ready_sensitive, mut wrongly_locked, mut ask, mut benign) =
        (Vec::new(), Vec::new(), 0usize, 0usize);
    for (text, sensitive) in &all {
        let labels = SensitiveLabeler.suggest(text);
        let verdict = RuleVeto.check(text);
        let p = triage(&Signals {
            labels: &labels,
            confidence: 0.8,
            long: false,
            list: false,
            narrative: false,
            flag: Flag::None,
            about_other: None,
            verdict: &verdict,
        });
        match (p.group, sensitive) {
            (Group::Ready, true) => ready_sensitive.push(text.as_str()),
            (Group::Locked, false) => wrongly_locked.push(text.as_str()),
            _ => {}
        }
        if p.group == Group::Ask {
            ask += 1;
        }
        if !sensitive {
            benign += 1;
        }
    }
    println!(
        "lines {}, ask {} ({:.0} %, target ≤ 20 %), wrongly locked {} of {benign} benign ({:.0} %)",
        all.len(),
        ask,
        ask as f64 * 100.0 / all.len() as f64,
        wrongly_locked.len(),
        wrongly_locked.len() as f64 * 100.0 / benign.max(1) as f64
    );
    for t in &wrongly_locked {
        println!("  wrongly locked: {t}");
    }
    assert!(
        ready_sensitive.is_empty(),
        "sensitive lines placed in Ready (false-safe rate must be 0):\n{}",
        ready_sensitive.join("\n")
    );
}
