//! Acceptance: append 10k events, rebuild projections, compare equal; rebuild < 2 s (M-series).

mod common;

use std::time::Instant;

use common::*;
use tabelion_core::*;

#[test]
fn ten_thousand_events_rebuild_equal_and_fast() {
    let dir = tempfile::tempdir().expect("tmp");
    let key = vkey();
    let mut v = Vault::init(file_store(dir.path(), &key), &key).expect("init");
    let sp = v.personal_space();
    let owner = v.owner();
    let labels = ["health", "work", "food", "family", "finance"];

    let mut i = 0usize;
    while v.store().head(&sp).expect("head") < 10_000 {
        let lbl = labels[i % labels.len()];
        let id = v
            .propose_memory(
                &sp,
                new_memory(
                    &format!("memory {i} about {lbl} and topic{}", i % 97),
                    &[lbl],
                ),
            )
            .expect("propose");
        match i % 10 {
            0..=6 => {
                v.accept_memory(&sp, id).expect("accept");
            }
            7 => {
                v.accept_memory(&sp, id).expect("accept");
                v.forget_memory(&sp, id).expect("forget");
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
                    .expect("grant");
                if i % 20 == 8 {
                    v.revoke_grant(&sp, g).expect("revoke");
                }
            }
            _ => {
                v.set_policy(&sp, &format!("p{}", i % 7), serde_json::json!(i))
                    .expect("policy");
            }
        }
        i += 1;
    }
    let head = v.store().head(&sp).expect("head");
    assert!(head >= 10_000);

    let live: Vec<SpaceState> = v.states().cloned().collect();
    let live_hits: Vec<MemoryId> = v
        .search(&sp, &[l("health")], "topic5", 100)
        .expect("q")
        .iter()
        .map(|m| m.id)
        .collect();

    let t = Instant::now();
    v.rebuild().expect("rebuild");
    let elapsed = t.elapsed();

    let rebuilt: Vec<SpaceState> = v.states().cloned().collect();
    assert_eq!(rebuilt, live);
    let hits: Vec<MemoryId> = v
        .search(&sp, &[l("health")], "topic5", 100)
        .expect("q")
        .iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(hits, live_hits);
    eprintln!("rebuild of {head} events took {elapsed:?}");
    assert!(
        elapsed.as_secs_f64() < 2.0,
        "rebuild took {elapsed:?} (budget 2 s)"
    );
}
