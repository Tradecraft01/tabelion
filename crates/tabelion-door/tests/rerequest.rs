//! SPEC-09 §8b.5, ADR-0026: after "Not sensitive", the owner never has to press Deny. The
//! waiting call completes when the agent holds the fact's new label, or its request is
//! replaced by one for that label.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use serde_json::json;
use tabelion_door::requests::{decided, pending, Channel, OwnerDecision};
use tabelion_door::*;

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

async fn asked(seen: &Seen, n: usize) -> Vec<GrantRequest> {
    for _ in 0..200 {
        let v = seen.0.lock().expect("lock").clone();
        if v.len() >= n {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no request");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_call_completes_when_the_agent_holds_the_new_label() {
    let seen = Arc::new(Seen::default());
    let f = Arc::new(
        fixture_waiting(
            seen.clone() as Arc<dyn Approver>,
            Some(Duration::from_secs(10)),
        )
        .await,
    );
    // alice reads food; "salt" matches only the food+health fact.
    let g = Arc::clone(&f);
    let call = tokio::spawn(async move {
        call(&g, &g.alice, "search_context", json!({"query": "salt"})).await
    });
    let req = asked(&seen, 1).await.remove(0);
    assert_eq!(req.matching, vec![f.mixed]);
    let new = f
        .door
        .owner_relabel(f.mixed, vec![l("food")])
        .await
        .expect("not sensitive");
    let r = f
        .door
        .owner_rerequest(req.request_id, vec![l("food")], Channel::App)
        .await
        .expect("rerequest");
    assert_eq!(r, door::Rerequest::Completed);
    let out = call.await.expect("join");
    assert_eq!(ids_in(&out), vec![new.to_string()], "{out:?}");
    let v = f.door.vault().read().await;
    let d = decided(&v, &f.door.space()).await.expect("decided");
    assert!(d[0].resolved && d[0].grant_id.is_none(), "no grant issued");
    assert!(pending(&v, &f.door.space()).await.expect("p").is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn otherwise_the_request_is_replaced_by_one_for_the_new_label() {
    let seen = Arc::new(Seen::default());
    let f = Arc::new(
        fixture_waiting(
            seen.clone() as Arc<dyn Approver>,
            Some(Duration::from_secs(10)),
        )
        .await,
    );
    // bob holds nothing; the penicillin fact is health.
    let g = Arc::clone(&f);
    let call = tokio::spawn(async move {
        call(&g, &g.bob, "search_context", json!({"query": "penicillin"})).await
    });
    let req = asked(&seen, 1).await.remove(0);
    assert_eq!(req.labels, vec![l("health")]);
    let new = f
        .door
        .owner_relabel(f.health, vec![l("preferences")])
        .await
        .expect("not sensitive");
    let r = f
        .door
        .owner_rerequest(req.request_id, vec![l("preferences")], Channel::App)
        .await
        .expect("rerequest");
    let door::Rerequest::Replaced(rid) = r else {
        panic!("{r:?}");
    };
    let all = asked(&seen, 2).await;
    assert_eq!(all[1].request_id, rid);
    assert_eq!(
        all[1].labels,
        vec![l("preferences")],
        "the fact's new label"
    );
    // Approving the replacement completes the waiting call: no Deny anywhere.
    f.door
        .owner_decide(rid, OwnerDecision::Always { labels: None }, Channel::App)
        .await
        .expect("always, a general label");
    let out = call.await.expect("join");
    assert_eq!(ids_in(&out), vec![new.to_string()], "{out:?}");
}
