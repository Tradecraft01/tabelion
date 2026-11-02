//! SPEC-04 door behaviour: identity, default deny, scopes, redaction, limits, tools, ledger.

mod common;

use std::sync::Arc;

use common::*;
use serde_json::json;
use tabelion_core::*;
use tabelion_door::*;
use tabelion_ledger::{ActorKind, Op};

#[tokio::test]
async fn unknown_agent_can_only_request_grants() {
    let f = fixture().await;
    let who = Identity::Unknown;
    for (tool, a) in [
        ("search_context", json!({"query": "tea"})),
        ("get_context_pack", json!({"task": "t"})),
        (
            "remember",
            json!({"content": "x", "provenance": {"derivation": "verbatim"}}),
        ),
        ("forget", json!({"memory_id": f.tea.to_string()})),
        ("log_action", json!({"description": "did"})),
    ] {
        denied(&call(&f, &who, tool, a).await, "unknown_agent");
    }
    let r = call(
        &f,
        &who,
        "request_grant",
        json!({"labels": ["food"], "ops": {"read": true}, "ttl": 3600}),
    )
    .await;
    assert!(!r.is_error);
    assert_eq!(r.body["status"], "pending");
    assert_eq!(f.door.pending_requests().len(), 1);
    assert_eq!(f.door.pending_requests()[0].agent_id, None);

    let c = chain(&f).await;
    let ops: Vec<Op> = c.entries()[1..].iter().map(|e| e.op).collect();
    assert_eq!(&ops[..5], &[Op::AccessDenied; 5]);
    assert_eq!(ops[5], Op::GrantRequested);
    assert!(c.entries()[1..].iter().all(|e| e.actor.id == [0; 16]));
}

#[tokio::test]
async fn default_deny_without_grant_records_and_returns_no_data() {
    let f = fixture().await;
    let r = call(&f, &f.bob, "search_context", json!({"query": "tea"})).await;
    denied(&r, "no_grant");
    // alice can read but not write or act.
    denied(
        &call(
            &f,
            &f.alice,
            "remember",
            json!({"content": "x", "provenance": {"derivation": "verbatim"}}),
        )
        .await,
        "op_not_granted",
    );
    denied(
        &call(&f, &f.alice, "log_action", json!({"description": "x"})).await,
        "op_not_granted",
    );
    let c = chain(&f).await;
    let last = &c.entries()[c.len() - 3..];
    assert!(last.iter().all(|e| e.op == Op::AccessDenied));
    assert_eq!(last[0].actor.kind, ActorKind::Agent);
    assert_eq!(&last[0].actor.id, f.bob.agent_id().expect("id").as_bytes());
    assert!(last[0].object_ids.is_empty(), "no data ids on a denial");
}

#[tokio::test]
async fn search_is_scoped_to_grant_labels() {
    let f = fixture().await;
    // `food`+`health` memory is invisible to a {food, contact} grant (every label must be granted).
    let r = call(&f, &f.alice, "search_context", json!({"query": ""})).await;
    assert!(!r.is_error, "{r:?}");
    let mut got = ids_in(&r);
    got.sort();
    let mut want = vec![f.tea.to_string(), f.contact.to_string()];
    want.sort();
    assert_eq!(got, want);

    let r = call(
        &f,
        &f.alice,
        "search_context",
        json!({"query": "tea", "labels": ["food"]}),
    )
    .await;
    assert_eq!(ids_in(&r), vec![f.tea.to_string()]);
    assert_eq!(
        r.body["results"][0]["content"],
        "Prefers green tea in the morning"
    );
    assert_eq!(r.body["results"][0]["labels"], json!(["food"]));

    // Requested labels are intersected with the grant; nothing left → denied.
    let r = call(
        &f,
        &f.alice,
        "search_context",
        json!({"query": "", "labels": ["food", "health"]}),
    )
    .await;
    assert_eq!(ids_in(&r), vec![f.tea.to_string()]);
    denied(
        &call(
            &f,
            &f.alice,
            "search_context",
            json!({"query": "penicillin", "labels": ["health"]}),
        )
        .await,
        "label_not_granted",
    );
    let r = call(
        &f,
        &f.alice,
        "search_context",
        json!({"query": "penicillin"}),
    )
    .await;
    assert_eq!(r.body["count"], 0);

    // Ledger: served ids only, content hash = hash of the response body.
    let c = chain(&f).await;
    let e = &c.entries()[2];
    assert_eq!(e.op, Op::ContextSearched);
    assert_eq!(e.object_ids, vec![*f.tea.as_bytes()]);
}

#[tokio::test]
async fn search_response_hash_is_in_the_ledger() {
    let f = fixture().await;
    let r = call(&f, &f.alice, "search_context", json!({"query": "tea"})).await;
    let c = chain(&f).await;
    let expected =
        libsodium_rs::crypto_hash::sha256::hash(&serde_json::to_vec(&r.body).expect("ser"));
    assert_eq!(c.entries().last().expect("entry").content_hash, expected);
}

#[tokio::test]
async fn redaction_unless_pii_granted() {
    let f = fixture().await;
    let r = call(&f, &f.alice, "search_context", json!({"query": "dentist"})).await;
    assert_eq!(r.body["results"][0]["content"], "Dentist: [email], [phone]");

    // A grant that includes `pii` sees the text as stored.
    let carol = agent("carol");
    {
        let mut v = f.door.vault().write().await;
        grant(
            &mut v,
            carol.agent_id().expect("id"),
            &["contact", "pii"],
            ops(true, false, false),
            Limits::default(),
        )
        .await;
        let sp = v.personal_space();
        v.set_policy(&sp, "redaction", json!({"flagged": ["Prefers green"]}))
            .await
            .expect("policy");
    }
    let r = call(&f, &carol, "search_context", json!({"query": "dentist"})).await;
    assert_eq!(
        r.body["results"][0]["content"],
        "Dentist: dr.ruiz@clinic.es, +34 612 345 678"
    );
    // User-flagged strings come from the encrypted space policy.
    let r = call(&f, &f.alice, "search_context", json!({"query": "tea"})).await;
    assert_eq!(
        r.body["results"][0]["content"],
        "[redacted] tea in the morning"
    );
}

#[tokio::test]
async fn rate_and_count_limits_and_counts_survive_restart() {
    let f = fixture().await;
    let dave = agent("dave");
    let gid = {
        let mut v = f.door.vault().write().await;
        grant(
            &mut v,
            dave.agent_id().expect("id"),
            &["food"],
            ops(true, false, false),
            Limits {
                rate_per_min: Some(2),
                count: Some(3),
                budget: None,
            },
        )
        .await
    };
    let q = json!({"query": "tea"});
    assert!(!call(&f, &dave, "search_context", q.clone()).await.is_error);
    assert!(!call(&f, &dave, "search_context", q.clone()).await.is_error);
    denied(
        &call(&f, &dave, "search_context", q.clone()).await,
        "rate_limited",
    );
    f.clock.advance(61_000);
    assert!(!call(&f, &dave, "search_context", q.clone()).await.is_error);
    f.clock.advance(61_000);
    denied(
        &call(&f, &dave, "search_context", q.clone()).await,
        "count_exhausted",
    );
    assert_eq!(f.door.usage(&gid), 3);

    // Restart: the count persisted with the ledger.
    f.door.flush().await.expect("flush");
    let dir = f.dir;
    drop(f.door);
    let v = Vault::open(file_store(dir.path()), &master())
        .await
        .expect("reopen");
    let door = Door::open(
        v,
        DoorOptions {
            clock: Arc::new(f.clock.clone()),
            ..DoorOptions::default()
        },
    )
    .await
    .expect("door");
    assert_eq!(door.usage(&gid), 3);
    let r = door.call(&dave, "search_context", args(q)).await;
    denied(&r, "count_exhausted");
}

#[tokio::test]
async fn remember_goes_to_review_or_auto_accepts() {
    let f = fixture().await;
    let erin = agent("erin");
    {
        let mut v = f.door.vault().write().await;
        grant(
            &mut v,
            erin.agent_id().expect("id"),
            &["food"],
            ops(true, true, false),
            Limits::default(),
        )
        .await;
    }
    let r = call(
        &f,
        &erin,
        "remember",
        json!({
            "content": "Likes oolong", "labels": ["food"], "provenance": {"derivation": "verbatim"}
        }),
    )
    .await;
    assert_eq!(r.body["status"], "proposed", "{r:?}");
    let id: MemoryId = r.body["memory_id"]
        .as_str()
        .expect("id")
        .parse()
        .expect("uuid");
    {
        let v = f.door.vault().read().await;
        let m = &v.state(&v.personal_space()).expect("state").memories[&id];
        assert_eq!(m.status, MemoryStatus::Proposed);
        assert_eq!(m.provenance.source, "door");
        assert_eq!(m.provenance.actor, erin.agent_id().expect("id").to_string());
    }
    // Proposed memories are not readable yet.
    assert_eq!(
        call(&f, &erin, "search_context", json!({"query": "oolong"}))
            .await
            .body["count"],
        0
    );

    denied(
        &call(&f, &erin, "remember", json!({
            "content": "x", "labels": ["food", "health"], "provenance": {"derivation": "verbatim"}
        })).await,
        "label_not_granted",
    );

    {
        let mut v = f.door.vault().write().await;
        let sp = v.personal_space();
        v.set_policy(&sp, "review", json!({"auto_accept": true}))
            .await
            .expect("policy");
    }
    let r = call(
        &f,
        &erin,
        "remember",
        json!({
            "content": "Likes sencha", "labels": ["food"], "memory_type": "preference",
            "confidence": 0.8, "provenance": {"derivation": "summary"}
        }),
    )
    .await;
    assert_eq!(r.body["status"], "accepted");
    assert_eq!(
        call(&f, &erin, "search_context", json!({"query": "sencha"}))
            .await
            .body["count"],
        1
    );

    let c = chain(&f).await;
    let ops: Vec<Op> = c.entries().iter().rev().take(3).map(|e| e.op).collect();
    assert_eq!(
        ops,
        vec![Op::ContextSearched, Op::MemoryAccepted, Op::MemoryProposed]
    );
}

#[tokio::test]
async fn forget_in_scope_only_and_indistinguishable_otherwise() {
    let f = fixture().await;
    let gus = agent("gus");
    {
        let mut v = f.door.vault().write().await;
        grant(
            &mut v,
            gus.agent_id().expect("id"),
            &["food"],
            ops(true, true, false),
            Limits::default(),
        )
        .await;
    }
    let out = call(
        &f,
        &gus,
        "forget",
        json!({"memory_id": f.health.to_string()}),
    )
    .await;
    let missing = call(
        &f,
        &gus,
        "forget",
        json!({"memory_id": MemoryId::new().to_string()}),
    )
    .await;
    denied(&out, "not_in_scope");
    assert_eq!(out, missing, "existence is not revealed");
    denied(
        &call(
            &f,
            &gus,
            "forget",
            json!({"memory_id": f.mixed.to_string()}),
        )
        .await,
        "not_in_scope",
    );

    let r = call(&f, &gus, "forget", json!({"memory_id": f.tea.to_string()})).await;
    assert_eq!(r.body["status"], "forgotten");
    {
        let v = f.door.vault().read().await;
        let m = &v.state(&v.personal_space()).expect("state").memories[&f.tea];
        assert_eq!(m.status, MemoryStatus::Forgotten);
        assert!(m.content.is_none());
    }
    denied(
        &call(&f, &gus, "forget", json!({"memory_id": f.tea.to_string()})).await,
        "not_in_scope",
    );
    let c = chain(&f).await;
    let forgot = c
        .entries()
        .iter()
        .find(|e| e.op == Op::MemoryForgotten)
        .expect("entry");
    assert_eq!(forgot.object_ids, vec![*f.tea.as_bytes()]);
}

#[tokio::test]
async fn log_action_records_hash_and_seq() {
    let f = fixture().await;
    let hal = agent("hal");
    {
        let mut v = f.door.vault().write().await;
        grant(
            &mut v,
            hal.agent_id().expect("id"),
            &["food"],
            ops(false, false, true),
            Limits::default(),
        )
        .await;
    }
    let r = call(&f, &hal, "log_action", json!({
        "description": "Ordered green tea", "object_ids": [f.tea.to_string()], "external_ref": "order-42"
    })).await;
    assert_eq!(r.body["logged"], true, "{r:?}");
    let seq = r.body["ledger_seq"].as_u64().expect("seq");
    denied(
        &call(
            &f,
            &hal,
            "log_action",
            json!({"description": "x", "object_ids": [f.health.to_string()]}),
        )
        .await,
        "not_in_scope",
    );
    let c = chain(&f).await;
    let e = &c.entries()[seq as usize];
    assert_eq!(e.op, Op::ActionLogged);
    assert_eq!(e.object_ids, vec![*f.tea.as_bytes()]);
    let expected = libsodium_rs::crypto_hash::sha256::hash(
        &serde_json::to_vec(
            &json!({"description": "Ordered green tea", "external_ref": "order-42"}),
        )
        .expect("ser"),
    );
    assert_eq!(e.content_hash, expected, "text hashed, never stored");
}

struct Fixed(Decision);
impl Approver for Fixed {
    fn decide(&self, _: &GrantRequest) -> Decision {
        self.0
    }
}

#[tokio::test]
async fn request_grant_approved_denied_pending() {
    let f = fixture_with(Arc::new(Fixed(Decision::Approved))).await;
    let req = json!({"labels": ["health"], "ops": {"read": true}, "ttl": 600, "limits": {"count": 5}, "reason": "triage"});
    denied(
        &call(&f, &f.bob, "search_context", json!({"query": "penicillin"})).await,
        "no_grant",
    );
    let r = call(&f, &f.bob, "request_grant", req.clone()).await;
    assert_eq!(r.body["status"], "granted", "{r:?}");
    // Expiry is stamped by the vault's own clock (issue time + ttl).
    assert!(r.body["expires_at"].as_i64().is_some_and(|t| t > T0));
    let r = call(&f, &f.bob, "search_context", json!({"query": "penicillin"})).await;
    assert_eq!(ids_in(&r), vec![f.health.to_string()]);
    let c = chain(&f).await;
    assert!(c
        .entries()
        .iter()
        .any(|e| e.op == Op::GrantIssued && e.actor.kind == ActorKind::Member));

    let f = fixture_with(Arc::new(Fixed(Decision::Denied))).await;
    assert_eq!(
        call(&f, &f.bob, "request_grant", req.clone()).await.body["status"],
        "denied"
    );
    let f = fixture().await;
    assert_eq!(
        call(&f, &f.bob, "request_grant", req.clone()).await.body["status"],
        "pending"
    );
    assert_eq!(
        f.door.pending_requests()[0].reason.as_deref(),
        Some("triage")
    );
    let bad = json!({"labels": ["health"], "ops": {}, "ttl": 600});
    let r = call(&f, &f.bob, "request_grant", bad).await;
    assert_eq!(
        r.body,
        json!({"error": "invalid_request", "reason": "invalid_arguments"})
    );
}

#[tokio::test]
async fn context_pack_is_precomputed_scoped_and_invalidated() {
    let f = fixture().await;
    let r = call(
        &f,
        &f.alice,
        "get_context_pack",
        json!({"task": "plan breakfast"}),
    )
    .await;
    assert!(!r.is_error, "{r:?}");
    let pack = r.body["pack"].as_str().expect("pack").to_owned();
    assert!(pack.starts_with("# Context pack\nScope: contact, food\nMemories: 2\n"));
    assert!(pack.contains("Prefers green tea"));
    assert!(
        pack.contains("[email]") && !pack.contains("clinic.es"),
        "redacted"
    );
    assert!(
        !pack.contains("penicillin") && !pack.contains("Low-salt"),
        "out of scope"
    );
    assert_eq!(r.body["memories"], 2);

    let small = call(
        &f,
        &f.alice,
        "get_context_pack",
        json!({"task": "t", "max_tokens": 64}),
    )
    .await;
    assert!(small.body["tokens_estimate"].as_u64().expect("n") <= 64);

    // A new memory in scope invalidates the pack.
    {
        let mut v = f.door.vault().write().await;
        add(&mut v, "Drinks coffee on Fridays", &["food"]).await;
    }
    let r = call(
        &f,
        &f.alice,
        "get_context_pack",
        json!({"task": "plan breakfast"}),
    )
    .await;
    assert!(r.body["pack"]
        .as_str()
        .expect("pack")
        .contains("coffee on Fridays"));
    assert_eq!(r.body["memories"], 3);
    let c = chain(&f).await;
    assert_eq!(c.entries().last().expect("e").op, Op::ContextPackServed);
    assert_eq!(c.entries().last().expect("e").object_ids.len(), 3);
}

#[tokio::test]
async fn invalid_arguments_and_unknown_tools_are_refused_and_recorded() {
    let f = fixture().await;
    let bad = [
        ("search_context", json!({})),
        ("search_context", json!({"query": "x", "limit": 0})),
        ("search_context", json!({"query": "x", "extra": 1})),
        (
            "search_context",
            json!({"query": "x", "labels": ["Not A Label"]}),
        ),
        ("get_context_pack", json!({"task": "t", "max_tokens": 1})),
    ];
    for (tool, a) in bad {
        let r = call(&f, &f.alice, tool, a).await;
        assert_eq!(
            r.body,
            json!({"error": "invalid_request", "reason": "invalid_arguments"})
        );
    }
    let r = call(&f, &f.alice, "drop_tables", json!({})).await;
    assert_eq!(
        r.body,
        json!({"error": "invalid_request", "reason": "unknown_tool"})
    );
    let c = chain(&f).await;
    assert_eq!(
        c.entries()[c.len() - 6..]
            .iter()
            .filter(|e| e.op == Op::AccessDenied)
            .count(),
        6
    );
}

#[tokio::test]
async fn every_call_is_one_signed_entry_in_order() {
    let f = fixture().await;
    let n = 25;
    for i in 0..n {
        let who = if i % 2 == 0 { &f.alice } else { &f.bob };
        call(&f, who, "search_context", json!({"query": "tea"})).await;
    }
    let c = chain(&f).await;
    assert_eq!(c.len(), 1 + n, "genesis + one entry per call");
    let r = tabelion_ledger::verify(c.entries(), &[f.door.ledger().public_key()]);
    assert!(r.ok, "{r:?}");
    {
        let v = f.door.vault().read().await;
        assert_eq!(
            f.door.ledger().public_key(),
            v.signer().public_key(),
            "device key signs"
        );
    }
    assert_eq!(c.space(), *f.door.space().as_bytes());
}
