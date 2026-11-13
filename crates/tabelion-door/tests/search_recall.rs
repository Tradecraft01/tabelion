//! SPEC-09 §10, ADR-0025: a question that names a category finds the memories carrying that
//! label, after the text matches; outside the agent's grants it raises the prompt for it.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use serde_json::json;
use tabelion_core::*;
use tabelion_door::*;

fn texts(r: &ToolResponse) -> Vec<String> {
    r.body["results"]
        .as_array()
        .expect("results")
        .iter()
        .map(|m| m["content"].as_str().expect("content").to_owned())
        .collect()
}

#[tokio::test]
async fn where_do_i_work_finds_the_job_in_english_and_spanish() {
    let f = fixture().await;
    let reader = agent("claude-desktop");
    {
        let mut v = f.door.vault().write().await;
        add(&mut v, "Territory Manager at Headout", &["work"]).await;
        add(&mut v, "I work from home on Fridays", &["preferences"]).await;
        grant(
            &mut v,
            reader.agent_id().expect("id"),
            &["work", "preferences"],
            ops(true, false, false),
            Limits::default(),
        )
        .await;
    }
    for q in [
        "where do I work?",
        "¿Dónde trabajo?",
        "what company am I at",
    ] {
        let r = call(&f, &reader, "search_context", json!({"query": q})).await;
        assert!(!r.is_error, "{q}: {r:?}");
        assert!(
            texts(&r).contains(&"Territory Manager at Headout".to_owned()),
            "{q}: {r:?}"
        );
    }
    // Text matches first, then label matches.
    let r = call(
        &f,
        &reader,
        "search_context",
        json!({"query": "where do I work?"}),
    )
    .await;
    assert_eq!(
        texts(&r),
        [
            "I work from home on Fridays",
            "Territory Manager at Headout"
        ]
    );
    // `labels` still scopes it.
    let r = call(
        &f,
        &reader,
        "search_context",
        json!({"query": "where do I work?", "labels": ["work"]}),
    )
    .await;
    assert_eq!(texts(&r), ["Territory Manager at Headout"]);
    // A question naming nothing the agent may read gets nothing from the label pass.
    let r = call(&f, &reader, "search_context", json!({"query": "my wife"})).await;
    assert!(texts(&r).is_empty(), "{r:?}");
}

#[tokio::test]
async fn a_named_label_outside_the_grant_raises_the_prompt_for_it() {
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
    let job = {
        let mut v = f.door.vault().write().await;
        add(&mut v, "Territory Manager at Headout", &["work"]).await
    };
    // alice reads food and contact, not work.
    let r = call(
        &f,
        &f.alice,
        "search_context",
        json!({"query": "¿Dónde trabajo?"}),
    )
    .await;
    assert!(!r.is_error, "pending, not a failure: {r:?}");
    assert_eq!(r.body["status"], "pending");
    assert_eq!(r.body["reason"], "owner_away");
    assert_eq!(r.body["count"], 0);
    let asked = seen.0.lock().expect("lock").clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].labels, vec![l("work")], "{asked:?}");
    assert!(asked[0].matching.is_empty(), "work is not protected");
    // Approved: the next search finds it.
    let rid = asked[0].request_id;
    f.door
        .owner_decide(
            rid,
            requests::OwnerDecision::Approve {
                ttl_secs: None,
                labels: None,
            },
            requests::Channel::App,
        )
        .await
        .expect("approve");
    let r = call(
        &f,
        &f.alice,
        "search_context",
        json!({"query": "where do I work?"}),
    )
    .await;
    assert_eq!(ids_in(&r), vec![job.to_string()], "{r:?}");
}
