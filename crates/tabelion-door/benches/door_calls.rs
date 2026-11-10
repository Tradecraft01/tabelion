//! Door hot path with 50k memories (SPEC-04 acceptance; CLAUDE.md: benchmark when touching the
//! door hot path). `cargo bench -p tabelion-door`. The p95 assertion lives in
//! `tests/perf_p95.rs` (criterion reports means and percentiles of samples, not a gate).

#[path = "../tests/common/mod.rs"]
mod common;

use std::time::Duration;

use common::*;
use criterion::{criterion_group, criterion_main, Criterion};
use serde_json::json;
use tabelion_core::*;

const LABELS: [&str; 4] = ["food", "work", "travel", "contact"];

fn bench(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("runtime");
    let n: usize = std::env::var("TABELION_BENCH_MEMORIES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(50_000);
    let (f, reader) = rt.block_on(async {
        let f = fixture().await;
        let reader = agent("reader");
        {
            let mut v = f.door.vault().write().await;
            for i in 0..n {
                add(
                    &mut v,
                    &format!("Note {i}: tea, invoice or train {}", i % 97),
                    &[LABELS[i % 4]],
                )
                .await;
            }
            grant(
                &mut v,
                reader.agent_id().expect("id"),
                &["food", "work"],
                ops(true, false, true),
                Limits::default(),
            )
            .await;
        }
        f.door.precompute_packs().await;
        (f, reader)
    });
    let mut g = c.benchmark_group(format!("door_{n}_memories"));
    g.measurement_time(Duration::from_secs(5)).sample_size(50);
    for (name, tool, a) in [
        (
            "search_text",
            "search_context",
            json!({"query": "invoice train", "limit": 10}),
        ),
        (
            "search_label",
            "search_context",
            json!({"query": "tea", "labels": ["work"], "limit": 20}),
        ),
        (
            "context_pack",
            "get_context_pack",
            json!({"task": "brief", "max_tokens": 4000}),
        ),
        (
            "log_action",
            "log_action",
            json!({"description": "did a thing"}),
        ),
        (
            "denied",
            "search_context",
            json!({"query": "x", "labels": ["travel"]}),
        ),
    ] {
        g.bench_function(name, |b| {
            b.to_async(&rt)
                .iter(|| async { f.door.call(&reader, tool, args(a.clone())).await })
        });
    }
    // SPEC-06b: owner decisions go through the same door (single writer); a revoke + grant
    // pair, then a search, is the owner-path cost per round.
    g.bench_function("owner_grant_then_search", |b| {
        b.to_async(&rt).iter(|| async {
            let (gid, _) = f
                .door
                .owner_grant(tabelion_door::OwnerGrant {
                    agent_id: reader.agent_id().expect("id"),
                    labels: vec![l("food")],
                    ops: ops(true, false, false),
                    ttl_secs: 60,
                    limits: Limits::default(),
                })
                .await
                .expect("grant");
            f.door
                .owner_revoke(gid, tabelion_door::Channel::Cli)
                .await
                .expect("revoke");
            f.door
                .call(
                    &reader,
                    "search_context",
                    args(json!({"query": "invoice train", "limit": 10})),
                )
                .await
        })
    });
    // SPEC-07 / ADR-0014: a locked door refuses before any lookup (one atomic load + entry).
    f.door.set_locked(true);
    g.bench_function("locked", |b| {
        b.to_async(&rt).iter(|| async {
            f.door
                .call(&reader, "search_context", args(json!({"query": "tea"})))
                .await
        })
    });
    f.door.set_locked(false);
    g.finish();
    rt.block_on(async { f.door.flush().await.expect("flush") });
}

criterion_group!(benches, bench);
criterion_main!(benches);
