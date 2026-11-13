//! SPEC-04 acceptance: local door call p95 < 100 ms with 50k memories (asserted in release
//! builds: `cargo test --release -p tabelion-door --test perf_p95`). Alone in its own binary
//! so no sibling test competes for the cores. The criterion benchmark is `benches/door_calls.rs`.

#[path = "common/mod.rs"]
mod common;

use std::time::{Duration, Instant};

use common::*;
use serde_json::json;
use tabelion_core::*;

const LABELS: [&str; 8] = [
    "food", "health", "work", "family", "travel", "money", "home", "contact",
];
const WORDS: [&str; 12] = [
    "tea", "coffee", "meeting", "invoice", "flight", "doctor", "garden", "budget", "school",
    "train", "recipe", "project",
];

/// Owner-side bulk load: `n` accepted memories over 8 labels (one or two labels each).
pub async fn load(v: &mut Vault<SqliteStore>, n: usize) {
    for i in 0..n {
        let a = LABELS[i % 8];
        let labels: Vec<&str> = if i % 5 == 0 {
            vec![a, LABELS[(i / 8) % 8]]
        } else {
            vec![a]
        };
        let text = format!(
            "Note {i}: {} about {} and {} (ref {})",
            WORDS[i % 12],
            WORDS[(i / 12) % 12],
            WORDS[(i / 144) % 12],
            i * 7919 % 100_003
        );
        add(v, &text, &labels).await;
    }
}

fn p95(mut d: Vec<Duration>) -> Duration {
    d.sort();
    d[(d.len() * 95).div_ceil(100) - 1]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn p95_under_100ms_with_50k_memories() {
    let n = if cfg!(debug_assertions) {
        2_000
    } else {
        50_000
    };
    let f = fixture().await;
    let t = Instant::now();
    let reader = agent("reader");
    {
        let mut v = f.door.vault().write().await;
        load(&mut v, n).await;
        grant(
            &mut v,
            reader.agent_id().expect("id"),
            &["food", "work", "travel", "contact", "preferences"],
            ops(true, true, true),
            Limits::default(),
        )
        .await;
    }
    eprintln!("loaded {n} memories in {:?}", t.elapsed());
    f.door.precompute_packs().await;

    let calls: Vec<(&str, serde_json::Value)> = vec![
        (
            "search_context",
            json!({"query": "tea meeting", "limit": 10}),
        ),
        (
            "search_context",
            json!({"query": "invoice", "labels": ["work"], "limit": 20}),
        ),
        ("search_context", json!({"query": "", "limit": 50})),
        (
            "get_context_pack",
            json!({"task": "brief me", "max_tokens": 4000}),
        ),
        ("log_action", json!({"description": "booked a train"})),
        (
            "search_context",
            json!({"query": "doctor", "labels": ["health"]}),
        ), // denied
        (
            "remember",
            json!({"content": "I prefer aisle seats on long train trips", "labels": ["travel"], "provenance": {"derivation": "verbatim"}}),
        ),
    ];
    let mut per_tool: std::collections::BTreeMap<&str, Vec<Duration>> = Default::default();
    let mut all = Vec::new();
    for round in 0..60 {
        for (tool, a) in &calls {
            // SPEC-09 §7: every round saves a new fact (the full write-back path, not the
            // duplicate shortcut).
            let mut a = a.clone();
            if *tool == "remember" {
                a["content"] = json!(format!(
                    "I prefer aisle seats on long train trips to city {round}"
                ));
            }
            let t = Instant::now();
            let r = f.door.call(&reader, tool, args(a.clone())).await;
            let d = t.elapsed();
            if round == 0 {
                assert_eq!(
                    r.is_error,
                    *tool == "search_context" && a["labels"] == json!(["health"]),
                    "{tool}: {r:?}"
                );
            }
            per_tool.entry(tool).or_default().push(d);
            all.push(d);
        }
    }
    f.door.flush().await.expect("flush");
    for (tool, d) in &per_tool {
        eprintln!("{tool}: p95 {:?}", p95(d.clone()));
    }
    let overall = p95(all);
    eprintln!("all calls ({n} memories): p95 {overall:?}");
    if cfg!(debug_assertions) {
        eprintln!("(budget asserted in release builds)");
    } else {
        assert!(
            overall < Duration::from_millis(100),
            "p95 {overall:?} (budget 100 ms)"
        );
    }
}
