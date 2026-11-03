//! The owner acts from another process while the door runs (SPEC-06): a second vault handle on
//! the same file stands in for `tabelion approve|grant|forget`.

mod common;

use common::*;
use serde_json::json;
use tabelion_core::*;
use tabelion_door::requests::{decide, decided, pending, MAX_PENDING_PER_AGENT};
use tabelion_door::*;

async fn owner(f: &Fixture) -> Vault<SqliteStore> {
    Vault::open(file_store(f.dir.path()), &master())
        .await
        .expect("owner handle")
}

#[tokio::test]
async fn pending_request_is_persisted_sealed_and_approved_from_another_process() {
    let f = fixture().await;
    let req = json!({"labels": ["health"], "ops": {"read": true}, "ttl": 600, "reason": "triage"});
    let r = call(&f, &f.bob, "request_grant", req).await;
    assert_eq!(r.body["status"], "pending");
    let rid: uuid::Uuid = r.body["request_id"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .expect("request id");

    let mut cli = owner(&f).await;
    let sp = cli.personal_space();
    let p = pending(&cli, &sp).await.expect("pending");
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].request_id, rid);
    assert_eq!(p[0].agent_name.as_deref(), Some("bob"));
    assert_eq!(p[0].reason.as_deref(), Some("triage"));
    // The stored record is ciphertext: neither the reason nor the label appears in it.
    let raw = cli
        .store()
        .kv_list(NS_REQUESTS, "pending/")
        .await
        .expect("raw");
    let text = String::from_utf8_lossy(&raw[0].1);
    assert!(!text.contains("triage") && !text.contains("health"));

    // TTL can only shorten the request.
    assert!(decide(
        &mut cli,
        &sp,
        rid,
        OwnerDecision::Approve {
            ttl_secs: Some(601)
        },
        T0
    )
    .await
    .is_err());
    let d = decide(
        &mut cli,
        &sp,
        rid,
        OwnerDecision::Approve {
            ttl_secs: Some(300),
        },
        T0,
    )
    .await
    .expect("approve");
    assert!(d.approved);
    assert_eq!(d.ttl_secs, Some(300));
    let g = &cli.state(&sp).expect("s").grants[&d.grant_id.expect("gid")];
    assert_eq!(g.ttl_secs, 300);
    assert_eq!(g.agent_id, f.bob.agent_id().expect("bob"));
    assert!(pending(&cli, &sp).await.expect("p").is_empty());
    assert_eq!(decided(&cli, &sp).await.expect("d").len(), 1);
    assert!(
        decide(&mut cli, &sp, rid, OwnerDecision::Deny, T0)
            .await
            .is_err(),
        "a decided request can't be decided again"
    );

    // The running door sees the new grant on its next call, without a restart.
    let r = call(&f, &f.bob, "search_context", json!({"query": "penicillin"})).await;
    assert_eq!(ids_in(&r), vec![f.health.to_string()], "{r:?}");
}

#[tokio::test]
async fn denial_issues_nothing_and_unidentified_requests_are_not_stored() {
    let f = fixture().await;
    let req = json!({"labels": ["health"], "ops": {"read": true}, "ttl": 600});
    let r = call(&f, &Identity::Unknown, "request_grant", req.clone()).await;
    assert_eq!(r.body["status"], "pending");
    let r = call(&f, &f.bob, "request_grant", req).await;
    let rid: uuid::Uuid = r.body["request_id"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .expect("id");
    let mut cli = owner(&f).await;
    let sp = cli.personal_space();
    assert_eq!(
        pending(&cli, &sp).await.expect("p").len(),
        1,
        "only the identified agent's request is stored"
    );
    let grants_before = cli.state(&sp).expect("s").grants.len();
    let d = decide(&mut cli, &sp, rid, OwnerDecision::Deny, T0)
        .await
        .expect("deny");
    assert!(!d.approved && d.grant_id.is_none());
    assert_eq!(cli.state(&sp).expect("s").grants.len(), grants_before);
    denied(
        &call(&f, &f.bob, "search_context", json!({"query": "x"})).await,
        "no_grant",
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
    // Another agent is unaffected.
    let r = call(&f, &f.alice, "request_grant", req).await;
    assert_eq!(r.body["status"], "pending");
}

#[tokio::test]
async fn door_keeps_writing_after_the_owner_appends_events() {
    let f = fixture().await;
    let mut cli = owner(&f).await;
    let sp = cli.personal_space();
    // Owner (CLI) forgets the tea memory and grants alice write on food.
    cli.forget_memory(&sp, f.tea).await.expect("forget");
    grant(
        &mut cli,
        f.alice.agent_id().expect("alice"),
        &["food"],
        ops(false, true, false),
        Limits::default(),
    )
    .await;
    // Without catch-up the door's next append would hit a seq conflict (internal_error).
    let r = call(
        &f,
        &f.alice,
        "remember",
        json!({"content": "Likes oolong", "labels": ["food"], "provenance": {"derivation": "verbatim"}}),
    )
    .await;
    assert!(!r.is_error, "{r:?}");
    let r = call(&f, &f.alice, "search_context", json!({"query": "tea"})).await;
    assert!(ids_in(&r).is_empty(), "forgotten by the owner: {r:?}");
    let r = call(&f, &f.alice, "get_context_pack", json!({"task": "t"})).await;
    assert!(
        !r.body["pack"].as_str().expect("pack").contains("green tea"),
        "pack rebuilt after catch-up"
    );
}
