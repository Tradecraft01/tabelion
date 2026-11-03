//! Owner operations through the single writer (ADR-0011): every decision is an event (where
//! applicable) and a ledger entry by the owner.

mod common;

use common::*;
use serde_json::json;
use tabelion_core::*;
use tabelion_door::requests::{decided, pending, MAX_PENDING_PER_AGENT};
use tabelion_door::*;
use tabelion_ledger::{ActorKind, Op};

fn rid(r: &ToolResponse) -> uuid::Uuid {
    r.body["request_id"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .expect("request id")
}

async fn owner_entries(f: &Fixture) -> Vec<tabelion_ledger::LedgerEntry> {
    chain(f)
        .await
        .entries()
        .iter()
        .filter(|e| e.actor.kind == ActorKind::Member)
        .cloned()
        .collect()
}

#[tokio::test]
async fn approve_is_one_owner_entry_and_takes_effect_at_once() {
    let f = fixture().await;
    let req = json!({"labels": ["health", "food"], "ops": {"read": true}, "ttl": 600, "reason": "triage"});
    let r = call(&f, &f.bob, "request_grant", req).await;
    assert_eq!(r.body["status"], "pending");
    let id = rid(&r);
    {
        let v = f.door.vault().read().await;
        let p = pending(&v, &f.door.space()).await.expect("pending");
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].reason.as_deref(), Some("triage"));
        // Stored sealed: neither the reason nor a label appears in the record.
        let raw = v
            .store()
            .kv_list(NS_REQUESTS, "pending/")
            .await
            .expect("raw");
        let text = String::from_utf8_lossy(&raw[0].1);
        assert!(!text.contains("triage") && !text.contains("health"));
    }
    // TTL only shortens; labels only narrow.
    for bad in [
        OwnerDecision::Approve {
            ttl_secs: Some(601),
            labels: None,
        },
        OwnerDecision::Approve {
            ttl_secs: None,
            labels: Some(vec![l("contact")]),
        },
        OwnerDecision::Approve {
            ttl_secs: None,
            labels: Some(vec![]),
        },
    ] {
        assert!(f.door.owner_decide(id, bad).await.is_err());
    }
    let d = f
        .door
        .owner_decide(
            id,
            OwnerDecision::Approve {
                ttl_secs: Some(300),
                labels: Some(vec![l("health")]),
            },
        )
        .await
        .expect("approve");
    let gid = d.grant_id.expect("grant");
    {
        let v = f.door.vault().read().await;
        let g = &v.state(&f.door.space()).expect("s").grants[&gid];
        assert_eq!((g.ttl_secs, g.labels.clone()), (300, vec![l("health")]));
        assert!(pending(&v, &f.door.space()).await.expect("p").is_empty());
        assert_eq!(decided(&v, &f.door.space()).await.expect("d").len(), 1);
    }
    assert!(f.door.owner_decide(id, OwnerDecision::Deny).await.is_err());
    let r = call(&f, &f.bob, "search_context", json!({"query": "penicillin"})).await;
    assert_eq!(ids_in(&r), vec![f.health.to_string()], "{r:?}");
    let owner = owner_entries(&f).await;
    let e = owner
        .iter()
        .find(|e| e.op == Op::GrantIssued)
        .expect("entry");
    assert_eq!(e.objects(), [*gid.as_bytes(), *id.as_bytes()]);
}

#[tokio::test]
async fn deny_grant_revoke_remember_forget_are_owner_entries() {
    let f = fixture().await;
    let r = call(
        &f,
        &f.bob,
        "request_grant",
        json!({"labels": ["health"], "ops": {"read": true}, "ttl": 600}),
    )
    .await;
    let d = f
        .door
        .owner_decide(rid(&r), OwnerDecision::Deny)
        .await
        .expect("deny");
    assert!(!d.approved && d.grant_id.is_none());
    denied(
        &call(&f, &f.bob, "search_context", json!({"query": "x"})).await,
        "no_grant",
    );

    let (gid, expires) = f
        .door
        .owner_grant(OwnerGrant {
            agent_id: f.bob.agent_id().expect("bob"),
            labels: vec![l("food")],
            ops: ops(true, false, false),
            ttl_secs: 60,
            limits: Limits::default(),
        })
        .await
        .expect("grant");
    assert!(expires > 0);
    let r = call(&f, &f.bob, "search_context", json!({"query": "tea"})).await;
    assert_eq!(ids_in(&r), vec![f.tea.to_string()]);
    f.door.owner_revoke(gid).await.expect("revoke");
    denied(
        &call(&f, &f.bob, "search_context", json!({"query": "tea"})).await,
        "no_grant",
    );
    let m = f
        .door
        .owner_remember("Likes oolong".into(), vec![l("food")])
        .await
        .expect("remember");
    f.door.owner_forget(m).await.expect("forget");
    assert!(f.door.owner_forget(m).await.is_err(), "already forgotten");

    let ops: Vec<Op> = owner_entries(&f).await.iter().map(|e| e.op).collect();
    assert_eq!(
        ops,
        [
            Op::GrantDenied,
            Op::GrantIssued,
            Op::GrantRevoked,
            Op::MemoryProposed,
            Op::MemoryAccepted,
            Op::MemoryForgotten
        ]
    );
    let c = chain(&f).await;
    let text = tabelion_ledger::to_jsonl(c.entries());
    assert!(!text.contains("oolong"), "ids and hashes only");
}

#[tokio::test]
async fn unidentified_requests_are_not_stored_and_apps_hear_of_the_rest() {
    let notifier = std::sync::Arc::new(AppNotifier::default());
    struct Fwd(std::sync::Arc<AppNotifier>);
    impl Approver for Fwd {
        fn decide(&self, r: &GrantRequest) -> Decision {
            self.0.decide(r)
        }
        fn pending(&self, r: &GrantRequest) {
            self.0.pending(r)
        }
    }
    let mut heard = notifier.subscribe();
    let f = fixture_with(std::sync::Arc::new(Fwd(std::sync::Arc::clone(&notifier)))).await;
    let req = json!({"labels": ["health"], "ops": {"read": true}, "ttl": 600});
    let r = call(&f, &Identity::Unknown, "request_grant", req.clone()).await;
    assert_eq!(r.body["status"], "pending");
    let r = call(&f, &f.bob, "request_grant", req).await;
    let v = f.door.vault().read().await;
    assert_eq!(pending(&v, &f.door.space()).await.expect("p").len(), 1);
    let got = heard
        .try_recv()
        .expect("one notification, after it was stored");
    assert_eq!(got.request_id, rid(&r));
    assert!(
        heard.try_recv().is_err(),
        "the unidentified request is not announced"
    );
}

#[tokio::test]
async fn pending_requests_per_agent_are_capped() {
    let f = fixture().await;
    let req = json!({"labels": ["health"], "ops": {"read": true}, "ttl": 600});
    for _ in 0..MAX_PENDING_PER_AGENT {
        let r = call(&f, &f.bob, "request_grant", req.clone()).await;
        assert_eq!(r.body["status"], "pending");
    }
    denied(
        &call(&f, &f.bob, "request_grant", req.clone()).await,
        "rate_limited",
    );
    let r = call(&f, &f.alice, "request_grant", req).await;
    assert_eq!(r.body["status"], "pending");
}
