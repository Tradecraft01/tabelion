//! Owner operations through the single writer (ADR-0011): every decision is an event (where
//! applicable) and a ledger entry by the owner.

mod common;

use common::*;
use serde_json::json;
use tabelion_core::*;
use tabelion_door::attribution;
use tabelion_door::requests::{decided, pending, MAX_PENDING_PER_AGENT};
use tabelion_door::*;
use tabelion_ledger::{ActorKind, Op, Via};

fn hex_of(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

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
        assert!(f.door.owner_decide(id, bad, Channel::Cli).await.is_err());
    }
    let d = f
        .door
        .owner_decide(
            id,
            OwnerDecision::Approve {
                ttl_secs: Some(300),
                labels: Some(vec![l("health")]),
            },
            Channel::App,
        )
        .await
        .expect("approve");
    assert_eq!(d.channel, Some(Channel::App));
    let gid = d.grant_id.expect("grant");
    {
        let v = f.door.vault().read().await;
        let g = &v.state(&f.door.space()).expect("s").grants[&gid];
        assert_eq!((g.ttl_secs, g.labels.clone()), (300, vec![l("health")]));
        assert!(pending(&v, &f.door.space()).await.expect("p").is_empty());
        assert_eq!(decided(&v, &f.door.space()).await.expect("d").len(), 1);
    }
    assert!(f
        .door
        .owner_decide(id, OwnerDecision::Deny, Channel::Cli)
        .await
        .is_err());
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
        .owner_decide(rid(&r), OwnerDecision::Deny, Channel::Cli)
        .await
        .expect("deny");
    assert_eq!(d.channel, Some(Channel::Cli));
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
    f.door
        .owner_revoke(gid, Channel::Cli)
        .await
        .expect("revoke");
    let e = owner_entries(&f).await.pop().expect("entry");
    assert_eq!(
        (e.op, e.via(), e.objects()),
        (Op::GrantRevoked, Some(Via::Cli), &[*gid.as_bytes()][..])
    );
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
    // SPEC-07.2 §4: the same request again is the same request; a different one supersedes
    // it. An agent has at most one waiting (the KeyStore cap stays as a backstop).
    let f = fixture().await;
    let req = json!({"labels": ["health"], "ops": {"read": true}, "ttl": 600});
    let first = call(&f, &f.bob, "request_grant", req.clone()).await;
    for _ in 0..MAX_PENDING_PER_AGENT + 1 {
        let r = call(&f, &f.bob, "request_grant", req.clone()).await;
        assert_eq!(r.body["status"], "pending");
        assert_eq!(r.body["request_id"], first.body["request_id"], "reused");
    }
    let other = call(
        &f,
        &f.bob,
        "request_grant",
        json!({"labels": ["food"], "ops": {"read": true}, "ttl": 600}),
    )
    .await;
    assert_ne!(other.body["request_id"], first.body["request_id"]);
    {
        let v = f.door.vault().read().await;
        let p = pending(&v, &f.door.space()).await.expect("pending");
        assert_eq!(p.len(), 1, "superseded");
        assert_eq!(p[0].labels, vec![l("food")]);
    }
    let r = call(&f, &f.alice, "request_grant", req).await;
    assert_eq!(r.body["status"], "pending");
}

fn item(text: &str, labels: &[&str]) -> ImportItem {
    ImportItem {
        content: text.into(),
        labels: labels.iter().map(|s| l(s)).collect(),
        source: "import:chatgpt".into(),
        origin_ref: Some("conv-1".into()),
        ts: 1_714_557_601_000,
        confidence: 0.6,
        derivation: None,
    }
}

/// SPEC-05b: memories-file candidates carry `import:claude:memories` and a v2 derivation; a
/// part is accepted only with an `origin_ref`, and junk derivations are refused.
#[tokio::test]
async fn import_v2_sources_and_derivations() {
    let f = fixture().await;
    let mut m = item("Alex is allergic to penicillin", &["health"]);
    m.source = "import:claude:memories".into();
    m.origin_ref = Some("memories/7f3c".into());
    m.derivation = Some("memories_v1/heuristic_v1".into());
    let out = f.door.owner_import(vec![m.clone()]).await.expect("import");
    let st = f.door.vault().read().await;
    let mem = &st.state(&f.door.space()).expect("space").memories[&out.proposed[0]];
    assert_eq!(mem.provenance.source, "import:claude:memories");
    assert_eq!(mem.provenance.origin_ref.as_deref(), Some("memories/7f3c"));
    assert_eq!(mem.provenance.derivation, "memories_v1/heuristic_v1");
    drop(st);
    for bad in [
        ImportItem {
            origin_ref: None,
            ..m.clone()
        },
        ImportItem {
            source: "import:claude:memories:x".into(),
            ..m.clone()
        },
        ImportItem {
            source: "import:Claude".into(),
            ..m.clone()
        },
        ImportItem {
            derivation: Some("Bad Derivation!".into()),
            ..m.clone()
        },
        ImportItem {
            derivation: Some(String::new()),
            ..m.clone()
        },
    ] {
        assert!(f.door.owner_import(vec![bad]).await.is_err());
    }
}

#[tokio::test]
async fn import_review_accept_relabel_reject() {
    let f = fixture().await;
    let out = f
        .door
        .owner_import(vec![
            item("I prefer oolong in the afternoon", &["food"]),
            item("Prefers green tea in the morning", &["food"]), // already accepted
            item("i prefer OOLONG in the afternoon!", &["food"]), // same as the first
            item("I like spicy food", &["preferences"]),
            item("My bank is Example Bank", &["finance"]),
        ])
        .await
        .expect("import");
    let ids = out.proposed.clone();
    assert_eq!((ids.len(), out.duplicates, out.rejected), (3, 2, 0));
    // Proposals are never served, even inside a granted label.
    let r = call(&f, &f.alice, "search_context", json!({"query": "oolong"})).await;
    assert!(ids_in(&r).is_empty(), "{r:?}");

    // Accept as proposed.
    let a = f.door.owner_accept(ids[0], None).await.expect("accept");
    assert_eq!(a, ids[0]);
    let r = call(&f, &f.alice, "search_context", json!({"query": "oolong"})).await;
    assert_eq!(ids_in(&r), vec![a.to_string()]);
    // Accept with other labels: the old one is forgotten with reason relabel; the accepted
    // copy keeps the provenance and names the old one in `supersedes`.
    let b = f
        .door
        .owner_accept(ids[1], Some(vec![l("food")]))
        .await
        .expect("relabel");
    assert_ne!(b, ids[1]);
    {
        let v = f.door.vault().read().await;
        let st = v.state(&f.door.space()).expect("s");
        let old = &st.memories[&ids[1]];
        assert_eq!(old.status, MemoryStatus::Forgotten);
        assert_eq!(old.forget_reason, Some(ForgetReason::Relabel));
        let m = &st.memories[&b];
        assert_eq!(
            (m.status, m.labels.clone()),
            (MemoryStatus::Accepted, vec![l("food")])
        );
        assert_eq!(m.provenance.source, "import:chatgpt");
        assert_eq!(m.provenance.origin_ref.as_deref(), Some("conv-1"));
        assert_eq!(m.provenance.supersedes, Some(ids[1]));
        assert_eq!(
            (
                m.provenance.actor.as_str(),
                m.provenance.derivation.as_str()
            ),
            ("owner-import", "extract_v1")
        );
        assert!((m.confidence - 0.6).abs() < 1e-6);
    }
    // Reject: MemoryRejected, text gone; a re-import skips it until the owner clears.
    f.door.owner_reject(ids[2]).await.expect("reject");
    {
        let v = f.door.vault().read().await;
        let m = &v.state(&f.door.space()).expect("s").memories[&ids[2]];
        assert_eq!(
            (m.status, m.content.clone()),
            (MemoryStatus::Rejected, None)
        );
        // The fingerprint store holds no text.
        let raw = v.store().kv_list("rejected", "").await.expect("list");
        assert_eq!(raw.len(), 1);
        assert!(!raw[0].0.to_lowercase().contains("bank") && raw[0].1.is_empty());
    }
    assert!(
        f.door.owner_reject(ids[2]).await.is_err(),
        "not proposed any more"
    );
    assert!(
        f.door.owner_accept(a, None).await.is_err(),
        "already accepted"
    );
    let again = f
        .door
        .owner_import(vec![item("my bank is   example bank.", &["finance"])])
        .await
        .expect("reimport");
    assert_eq!(
        (again.proposed.len(), again.rejected),
        (0, 1),
        "rejected text skipped"
    );
    assert_eq!(f.door.owner_clear_rejected().await.expect("clear"), 1);
    let again = f
        .door
        .owner_import(vec![item("My bank is Example Bank", &["finance"])])
        .await
        .expect("reimport");
    assert_eq!(again.proposed.len(), 1, "proposed again after clearing");
    // Bad candidates are refused as a whole.
    let mut bad = item("x y z", &[]);
    bad.source = "manual".into();
    assert!(f.door.owner_import(vec![bad]).await.is_err());
    let mut bad = item("x y z", &[]);
    bad.source = "import:chatgpt:conv-1".into();
    assert!(
        f.door.owner_import(vec![bad]).await.is_err(),
        "v4 joined form refused"
    );
    let mut bad = item("fine text", &[]);
    bad.confidence = 1.5;
    assert!(f.door.owner_import(vec![bad]).await.is_err());

    let ops: Vec<Op> = owner_entries(&f).await.iter().map(|e| e.op).collect();
    assert_eq!(
        ops,
        [
            Op::MemoryProposed,
            Op::MemoryProposed,
            Op::MemoryProposed,
            Op::MemoryAccepted,
            Op::MemoryForgotten,
            Op::MemoryProposed,
            Op::MemoryAccepted,
            Op::MemoryRejected,
            Op::RejectionsCleared,
            Op::MemoryProposed
        ]
    );
}

/// SPEC-05b review: attribution decisions are kept sealed, keyed by an origin hash, replaced
/// on save, and cleared on request.
#[tokio::test]
async fn attribution_decisions_are_sealed_and_cleared() {
    let f = fixture().await;
    let conv = "c0000004-0000-4000-8000-000000000004".to_owned();
    let other = Attribution {
        tag: AttributionTag::Other,
        name: Some("Jordan".into()),
    };
    let me = Attribution {
        tag: AttributionTag::Me,
        name: None,
    };
    assert!(f
        .door
        .owner_attribution_get(std::slice::from_ref(&conv))
        .await
        .expect("get")
        .is_empty());
    let n = f
        .door
        .owner_attribution_set(vec![
            (conv.clone(), other.clone()),
            ("memories/m-1".into(), me.clone()),
        ])
        .await
        .expect("set");
    assert_eq!(n, 2);
    let got = f
        .door
        .owner_attribution_get(&[conv.clone(), "memories/m-1".into(), "unknown".into()])
        .await
        .expect("get");
    assert_eq!(got.len(), 2);
    assert_eq!(got[&conv], other);
    assert_eq!(got["memories/m-1"], me);
    {
        // Neither the origin nor the name is readable in the store.
        let v = f.door.vault().read().await;
        let raw = v.store().kv_list(NS_ATTRIBUTION, "").await.expect("list");
        assert_eq!(raw.len(), 2);
        for (k, val) in &raw {
            let text = String::from_utf8_lossy(val);
            assert!(!k.contains("c0000004") && !k.contains("memories"), "{k}");
            assert!(!text.contains("Jordan") && !text.contains("other"));
        }
    }
    // Replaced, not duplicated.
    f.door
        .owner_attribution_set(vec![(conv.clone(), me.clone())])
        .await
        .expect("replace");
    assert_eq!(
        f.door
            .owner_attribution_get(std::slice::from_ref(&conv))
            .await
            .expect("get")[&conv],
        me
    );
    // Bad input refused as a whole.
    let bad_name = Attribution {
        tag: AttributionTag::Roleplay,
        name: Some("x".into()),
    };
    assert!(f
        .door
        .owner_attribution_set(vec![(conv.clone(), bad_name)])
        .await
        .is_err());
    assert!(f
        .door
        .owner_attribution_set(vec![(String::new(), me.clone())])
        .await
        .is_err());
    assert!(f
        .door
        .owner_attribution_get(&vec!["x".to_owned(); 1001])
        .await
        .is_err());
    // The record: one AttributionSet per decision (origin hash + tag), never the name.
    let set: Vec<_> = owner_entries(&f)
        .await
        .into_iter()
        .filter(|e| e.op == Op::AttributionSet)
        .collect();
    assert_eq!(set.len(), 3, "two saved, then one replaced");
    assert_eq!(set[0].content_hash, attribution::origin_digest(&conv));
    assert_eq!(
        set[0].object_ids,
        vec![tabelion_ledger::ATTRIBUTION_OTHER_ID]
    );
    assert_eq!(set[1].object_ids, vec![tabelion_ledger::ATTRIBUTION_ME_ID]);
    let csv = tabelion_ledger::to_csv(&set);
    assert!(!csv.contains("Jordan") && !csv.contains(&hex_of(b"Jordan")));
    assert_eq!(f.door.owner_clear_attribution().await.expect("clear"), 2);
    let last = owner_entries(&f).await.pop().expect("entry");
    assert_eq!(last.op, Op::AttributionCleared);
    assert!(f
        .door
        .owner_attribution_get(&[conv])
        .await
        .expect("get")
        .is_empty());
}
