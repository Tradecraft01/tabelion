#![allow(dead_code)]

use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Value};
use tabelion_core::*;
use tabelion_door::*;

pub const T0: i64 = 1_793_577_600_000; // 2026-11-02

pub fn l(s: &str) -> Label {
    Label::new(s).expect("label")
}

pub fn master() -> MasterKey {
    MasterKey::from_bytes([0x11; 32])
}

pub fn file_store(dir: &Path) -> SqliteStore {
    SqliteStore::open_with_master(dir.join("vault.db"), &master()).expect("open")
}

pub fn memory(content: &str, labels: &[&str]) -> NewMemory {
    NewMemory {
        memory_type: MemoryType::Fact,
        content: content.into(),
        labels: labels.iter().map(|s| l(s)).collect(),
        provenance: Provenance {
            source: "manual".into(),
            actor: "owner".into(),
            ts: 1,
            derivation: "verbatim".into(),
            origin_ref: None,
            supersedes: None,
        },
        confidence: 0.9,
    }
}

/// Owner adds an accepted memory.
pub async fn add(v: &mut Vault<SqliteStore>, content: &str, labels: &[&str]) -> MemoryId {
    let sp = v.personal_space();
    let id = v
        .propose_memory(&sp, memory(content, labels))
        .await
        .expect("propose");
    v.accept_memory(&sp, id).await.expect("accept");
    id
}

pub fn ops(read: bool, write: bool, act: bool) -> Ops {
    Ops { read, write, act }
}

/// Owner issues a grant (TTL one day).
pub async fn grant(
    v: &mut Vault<SqliteStore>,
    agent: AgentId,
    labels: &[&str],
    ops: Ops,
    limits: Limits,
) -> GrantId {
    let sp = v.personal_space();
    let owner = v.owner();
    v.issue_grant(
        &sp,
        NewGrant {
            agent_id: agent,
            labels: labels.iter().map(|s| l(s)).collect(),
            ops,
            ttl_secs: 86_400,
            limits,
            issued_by: owner,
        },
    )
    .await
    .expect("grant")
}

pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub door: Arc<Door<SqliteStore>>,
    pub clock: ManualClock,
    pub alice: Identity,
    pub bob: Identity,
    pub tea: MemoryId,
    pub health: MemoryId,
    pub mixed: MemoryId,
    pub contact: MemoryId,
}

pub fn agent(name: &str) -> Identity {
    Identity::Known {
        name: name.into(),
        agent_id: AgentId::new(),
    }
}

/// A vault with four memories and two agents; alice may read `food` and `contact`.
pub async fn fixture() -> Fixture {
    fixture_with(Arc::new(DeferToOwner)).await
}

pub async fn fixture_with(approver: Arc<dyn Approver>) -> Fixture {
    fixture_waiting(approver, None).await
}

/// [`fixture_with`], with blocking approval (ADR-0019) waiting up to `wait`.
pub async fn fixture_waiting(
    approver: Arc<dyn Approver>,
    wait: Option<std::time::Duration>,
) -> Fixture {
    let dir = tempfile::tempdir().expect("tmp");
    let setup = Setup::with_master_key(master()).expect("setup");
    let mut v = Vault::init(file_store(dir.path()), &setup)
        .await
        .expect("init");
    let tea = add(&mut v, "Prefers green tea in the morning", &["food"]).await;
    let health = add(&mut v, "Allergic to penicillin", &["health"]).await;
    let mixed = add(&mut v, "Low-salt diet after surgery", &["food", "health"]).await;
    let contact = add(
        &mut v,
        "Dentist: dr.ruiz@clinic.es, +34 612 345 678",
        &["contact"],
    )
    .await;
    let (alice, bob) = (agent("alice"), agent("bob"));
    grant(
        &mut v,
        alice.agent_id().expect("id"),
        &["food", "contact"],
        ops(true, false, false),
        Limits::default(),
    )
    .await;
    let clock = ManualClock::new(T0);
    let door = Door::open(
        v,
        DoorOptions {
            clock: Arc::new(clock.clone()),
            approver,
            approval_wait: wait,
            ..DoorOptions::default()
        },
    )
    .await
    .expect("door");
    Fixture {
        dir,
        door,
        clock,
        alice,
        bob,
        tea,
        health,
        mixed,
        contact,
    }
}

pub fn args(v: Value) -> Option<JsonObject> {
    match v {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

pub async fn call(f: &Fixture, who: &Identity, tool: &str, a: Value) -> ToolResponse {
    f.door.call(who, tool, args(a)).await
}

pub fn ids_in(r: &ToolResponse) -> Vec<String> {
    r.body["results"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|m| m["memory_id"].as_str().unwrap_or_default().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

pub fn denied(r: &ToolResponse, reason: &str) {
    assert!(r.is_error, "{r:?}");
    // No data in a denial: the code, and the fixed request_grant hint where a grant would
    // help (ADR-0017).
    let want = match tabelion_door::policy::hint_for(reason) {
        Some(hint) => json!({"error": "access_denied", "reason": reason, "hint": hint}),
        None => json!({"error": "access_denied", "reason": reason}),
    };
    assert_eq!(r.body, want, "no data in a denial");
}

/// The chain of the served space after a flush, verified with the device key.
pub async fn chain(f: &Fixture) -> tabelion_ledger::Chain {
    f.door.flush().await.expect("flush");
    let v = f.door.vault().read().await;
    load_chain(v.store(), &f.door.space(), &[f.door.ledger().public_key()])
        .await
        .expect("load")
        .expect("exists")
}
