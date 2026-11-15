//! SPEC-09 §3–§6, ADR-0024: quick setup is one owner decision and Tabelion's placements are
//! marked; "replace it"; "Always for this app" for general labels only; the facts behind a
//! prompt; the owner's corrections counted by direction.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use serde_json::json;
use tabelion_core::*;
use tabelion_door::ipc::{QuickAccept, QuickCounts};
use tabelion_door::requests::{decided, Channel, OwnerDecision, ALWAYS_TTL_SECS};
use tabelion_door::*;
use tabelion_ledger::{ActorKind, Op, Via};

fn item(text: &str, labels: &[&str]) -> ImportItem {
    ImportItem {
        content: text.into(),
        labels: labels.iter().map(|s| l(s)).collect(),
        source: "import:claude:memories".into(),
        origin_ref: Some("memories/m1".into()),
        ts: 0,
        confidence: 0.8,
        derivation: None,
    }
}

async fn mem(f: &Fixture, id: MemoryId) -> Memory {
    let v = f.door.vault().read().await;
    v.state(&f.door.space()).expect("state").memories[&id].clone()
}

#[tokio::test]
async fn quick_setup_is_one_decision_and_marks_what_tabelion_placed() {
    let f = fixture().await;
    let old = f
        .door
        .owner_remember(
            "He works as a designer at Hiru Labs".into(),
            vec![l("work")],
        )
        .await
        .expect("old");
    let out = f
        .door
        .owner_import(vec![
            item("Aitor drinks oolong tea every afternoon", &["food"]),
            item("Prefers green tea in the morning", &["food"]),
            item(
                "Aitor has been seeing a psychologist since 2024",
                &["mental"],
            ),
            item("Aitor works as a designer at Hiru Labs", &["work"]),
            item("Aitor keeps notes in a paper notebook", &[]),
        ])
        .await
        .expect("import");
    // One id per item, in order; the exact duplicate of a held memory has none.
    assert_eq!(out.item_ids.len(), 5);
    assert!(out.item_ids[1].is_none());
    let id = |i: usize| out.item_ids[i].expect("proposed");
    let n = f
        .door
        .owner_quick_setup(
            vec![
                QuickAccept {
                    memory_id: id(0),
                    supersedes: None,
                },
                QuickAccept {
                    memory_id: id(2),
                    supersedes: None,
                },
                QuickAccept {
                    memory_id: id(3),
                    supersedes: Some(old),
                },
            ],
            QuickCounts {
                locked: 1,
                ready: 2,
                ask: 1,
                set_aside: 0,
                skipped: 1,
            },
            Channel::App,
        )
        .await
        .expect("quick setup");
    assert_eq!(n, 3);
    assert_eq!(mem(&f, id(0)).await.status, MemoryStatus::Accepted);
    assert_eq!(mem(&f, id(2)).await.status, MemoryStatus::Accepted);
    assert_eq!(
        mem(&f, id(4)).await.status,
        MemoryStatus::Proposed,
        "Ask waits"
    );
    // The repaired-subject fact replaced the old one.
    assert!(mem(&f, old).await.status.is_gone());
    let v = f.door.vault().read().await;
    let replacement = v
        .state(&f.door.space())
        .expect("s")
        .memories
        .values()
        .find(|m| m.provenance.supersedes == Some(old))
        .cloned()
        .expect("replacement");
    drop(v);
    assert_eq!(replacement.status, MemoryStatus::Accepted);
    assert_eq!(
        replacement.content.as_deref(),
        Some("Aitor works as a designer at Hiru Labs")
    );

    let c = chain(&f).await;
    let qs: Vec<_> = c
        .entries()
        .iter()
        .filter(|e| e.op == Op::QuickSetup)
        .collect();
    assert_eq!(qs.len(), 1, "one owner decision");
    assert_eq!(qs[0].actor.kind, ActorKind::Member);
    assert_eq!(qs[0].via(), Some(Via::App));
    let placed: Vec<_> = c
        .entries()
        .iter()
        .filter(|e| e.op == Op::MemoryAccepted && e.via() == Some(Via::Quick))
        .collect();
    assert_eq!(placed.len(), 3, "each placement marked");
    assert!(placed.iter().all(|e| e.actor.kind == ActorKind::Member));
    assert!(placed
        .iter()
        .any(|e| e.objects() == [*replacement.id.as_bytes()]));
    // Running it again accepts nothing new.
    let again = f
        .door
        .owner_quick_setup(
            vec![QuickAccept {
                memory_id: id(0),
                supersedes: None,
            }],
            QuickCounts::default(),
            Channel::Cli,
        )
        .await
        .expect("again");
    assert_eq!(again, 0);
}

#[tokio::test]
async fn replace_accepts_the_new_fact_in_place_of_the_old() {
    let f = fixture().await;
    let out = f
        .door
        .owner_import(vec![item(
            "Prefers green tea in the morning and oolong after lunch",
            &["food"],
        )])
        .await
        .expect("import");
    let new = out.item_ids[0].expect("proposed");
    assert!(f.door.owner_replace(new, new, None).await.is_err());
    let id = f
        .door
        .owner_replace(new, f.tea, Some(vec![l("food")]))
        .await
        .expect("replace");
    let m = mem(&f, id).await;
    assert_eq!(m.status, MemoryStatus::Accepted);
    assert_eq!(m.provenance.supersedes, Some(f.tea));
    assert!(mem(&f, f.tea).await.status.is_gone());
    assert!(mem(&f, new).await.status.is_gone());
    assert!(
        f.door.owner_replace(new, f.tea, None).await.is_err(),
        "only once"
    );
}

#[tokio::test]
async fn always_for_this_app_is_only_for_general_labels() {
    let f = fixture().await;
    let ask =
        |labels: serde_json::Value| json!({"labels": labels, "ops": {"read": true}, "ttl": 600});
    let r = call(&f, &f.bob, "request_grant", ask(json!(["food", "health"]))).await;
    let rid: uuid::Uuid = r.body["request_id"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .expect("rid");
    assert!(
        f.door
            .owner_decide(rid, OwnerDecision::Always { labels: None }, Channel::App)
            .await
            .is_err(),
        "health is protected"
    );
    let d = f
        .door
        .owner_decide(
            rid,
            OwnerDecision::Always {
                labels: Some(vec![l("food")]),
            },
            Channel::App,
        )
        .await
        .expect("always, narrowed to food");
    assert!(d.always);
    let gid = d.grant_id.expect("grant");
    let v = f.door.vault().read().await;
    let g = &v.state(&f.door.space()).expect("s").grants[&gid];
    assert_eq!(g.ttl_secs, ALWAYS_TTL_SECS, "longer than the agent asked");
    assert_eq!(g.labels, vec![l("food")]);
    assert_eq!(g.scope, GrantScope::Standing);
    assert!(decided(&v, &f.door.space()).await.expect("d")[0].always);
    drop(v);
    let r = call(&f, &f.bob, "search_context", json!({"query": "green tea"})).await;
    assert_eq!(ids_in(&r), vec![f.tea.to_string()], "{r:?}");
}

#[tokio::test]
async fn a_prompt_lists_the_protected_facts_behind_it() {
    #[derive(Default)]
    struct Seen(Mutex<Vec<GrantRequest>>);
    impl Approver for Seen {
        fn decide(&self, _: &GrantRequest) -> Decision {
            Decision::Pending
        }
        fn pending(&self, r: &GrantRequest) {
            self.0.lock().expect("lock").push(r.clone());
        }
    }
    let seen = Arc::new(Seen::default());
    let f = fixture_waiting(
        seen.clone() as Arc<dyn Approver>,
        Some(std::time::Duration::from_millis(50)),
    )
    .await;
    // alice reads food and contact, not health: "penicillin" matches only a health fact.
    let r = call(
        &f,
        &f.alice,
        "search_context",
        json!({"query": "penicillin"}),
    )
    .await;
    assert_eq!(r.body["status"], "pending", "{r:?}");
    let asked = seen.0.lock().expect("lock").clone();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].matching, vec![f.health]);
    let msg = tabelion_door::ipc::RequestMsg::from(&asked[0]);
    assert_eq!(msg.matching, vec![f.health]);
    // An agent's own request lists none.
    let r = call(
        &f,
        &f.bob,
        "request_grant",
        json!({"labels": ["health"], "ops": {"read": true}, "ttl": 600}),
    )
    .await;
    assert!(!r.is_error);
    let last = seen.0.lock().expect("lock").last().cloned().expect("req");
    assert!(last.matching.is_empty());
}

#[tokio::test]
async fn corrections_are_counted_by_direction() {
    let f = fixture().await;
    assert_eq!(
        f.door.owner_corrections().await.expect("c"),
        corrections::Counts::default()
    );
    // Ready → sensitive.
    f.door
        .owner_relabel(f.tea, vec![l("food"), l("health")])
        .await
        .expect("relabel");
    // Locked → not sensitive.
    f.door
        .owner_relabel(f.health, vec![l("preferences")])
        .await
        .expect("relabel");
    // Ask → sensitive.
    let out = f
        .door
        .owner_import(vec![item("Aitor keeps notes in a paper notebook", &[])])
        .await
        .expect("import");
    f.door
        .owner_accept(out.item_ids[0].expect("id"), Some(vec![l("pii")]))
        .await
        .expect("accept");
    assert_eq!(
        f.door.owner_corrections().await.expect("c"),
        corrections::Counts {
            ready_to_sensitive: 1,
            ask_to_sensitive: 1,
            not_sensitive: 1,
        }
    );
}
