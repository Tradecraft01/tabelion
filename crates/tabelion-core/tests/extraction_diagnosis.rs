//! SPEC-08 §0: where each heuristic fact on the synthetic memories fixture comes from.
//! `cargo test -p tabelion-core --test extraction_diagnosis -- --ignored --nocapture`

use tabelion_core::import::extract2::{bounded, clauses, prose_sentences};

#[test]
#[ignore]
fn trace_heuristic_facts() {
    let raw = include_str!("fixtures/import/memories_shape_v1.json");
    let v: serde_json::Value = serde_json::from_str(raw).expect("json");
    let prose = v["conversations_memory"].as_str().expect("prose");
    for (si, s) in prose_sentences(prose).iter().enumerate() {
        let cs = clauses(s);
        let n = cs.len();
        for (ci, c) in cs.iter().enumerate() {
            let kept = bounded(c);
            println!(
                "{si:02}.{ci} [{}/{n}] {} | {}",
                s.chars().count(),
                if kept.is_some() { "KEEP" } else { "DROP" },
                c
            );
        }
    }
}
