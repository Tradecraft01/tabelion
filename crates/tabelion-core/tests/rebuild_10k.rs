//! Acceptance: append 10k events, rebuild projections, compare equal; rebuild < 2 s (M-series).

mod common;

use std::time::Instant;

use common::*;
use tabelion_core::*;

#[tokio::test]
async fn ten_thousand_events_rebuild_equal_and_fast() {
    let dir = tempfile::tempdir().expect("tmp");
    let s = setup();
    let key = s.master_key.clone();
    let mut v = Vault::init(file_store(dir.path(), &key), &s)
        .await
        .expect("init");
    let sp = v.personal_space();
    let owner = v.owner();
    let labels = ["health", "work", "food", "family", "finance"];

    let mut i = 0usize;
    while v.store().head(&sp).await.expect("head") < 10_000 {
        let lbl = labels[i % labels.len()];
        let id = v
            .propose_memory(
                &sp,
                new_memory(
                    &format!("memory {i} about {lbl} and topic{}", i % 97),
                    &[lbl],
                ),
            )
            .await
            .expect("propose");
        match i % 10 {
            0..=6 => {
                v.accept_memory(&sp, id).await.expect("accept");
            }
            7 => {
                v.accept_memory(&sp, id).await.expect("accept");
                v.forget_memory(&sp, id).await.expect("forget");
            }
            8 => {
                let g = v
                    .issue_grant(
                        &sp,
                        NewGrant {
                            agent_id: AgentId::new(),
                            labels: vec![l(lbl)],
                            ops: Ops {
                                read: true,
                                ..Ops::default()
                            },
                            ttl_secs: 3600,
                            limits: Limits::default(),
                            issued_by: owner,
                        },
                    )
                    .await
                    .expect("grant");
                if i % 20 == 8 {
                    v.revoke_grant(&sp, g).await.expect("revoke");
                }
            }
            _ => {
                v.set_policy(&sp, &format!("p{}", i % 7), serde_json::json!(i))
                    .await
                    .expect("policy");
            }
        }
        i += 1;
    }
    let head = v.store().head(&sp).await.expect("head");
    assert!(head >= 10_000);

    let live: Vec<SpaceState> = v.states().cloned().collect();
    let live_hits: Vec<MemoryId> = v
        .search(&sp, &[l("health")], "topic5", 100)
        .await
        .expect("q")
        .iter()
        .map(|m| m.id)
        .collect();

    let t = Instant::now();
    v.rebuild().await.expect("rebuild");
    let elapsed = t.elapsed();

    let rebuilt: Vec<SpaceState> = v.states().cloned().collect();
    assert_eq!(rebuilt, live);
    let hits: Vec<MemoryId> = v
        .search(&sp, &[l("health")], "topic5", 100)
        .await
        .expect("q")
        .iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(hits, live_hits);
    eprintln!("rebuild of {head} events took {elapsed:?}");
    // The 2 s budget is for release builds; unoptimised debug builds on shared CI runners get
    // 5 s (SPEC-07 review: a 2.3 s debug run on GitHub Actions failed a commit that didn't touch
    // rebuild).
    let budget = if cfg!(debug_assertions) { 5.0 } else { 2.0 };
    assert!(
        elapsed.as_secs_f64() < budget,
        "rebuild took {elapsed:?} (budget {budget} s)"
    );
}
