//! Acceptance: an event file written with `schema_version = 1` loads, and replays through a
//! simulated `schema_version = 2` migration (NEVER-BREAK §1: migrations are replays).
//!
//! `tests/fixtures/events_v1.json` was produced once by `generate_v1_fixture` and is frozen.
//! Never regenerate it to make a test pass: it represents data already on users' devices.

mod common;

use std::path::PathBuf;

use common::*;
use serde::{Deserialize, Serialize};
use tabelion_core::*;

#[derive(Serialize, Deserialize)]
struct Fixture {
    note: String,
    /// Test-only key. Never a real user key.
    vault_key: [u8; 32],
    space_id: SpaceId,
    events: Vec<Event>,
}

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/events_v1.json")
}

fn load() -> (Fixture, VaultKey) {
    let raw = std::fs::read_to_string(fixture_path()).expect("fixture present");
    let f: Fixture = serde_json::from_str(&raw).expect("fixture parses");
    let key = VaultKey::from_bytes(f.vault_key);
    (f, key)
}

async fn store_with(f: &Fixture, key: &VaultKey) -> SqliteStore {
    let mut s = mem_store(key);
    s.append(&f.space_id, &f.events)
        .await
        .expect("load fixture events");
    s
}

/// Simulated v2 schema: provenance derivation `verbatim` is renamed `original`.
fn v1_to_v2(kind: EventKind, mut v: serde_json::Value) -> Result<serde_json::Value> {
    if kind == EventKind::MemoryProposed {
        if let Some(d) = v.pointer_mut("/provenance/derivation") {
            if d == "verbatim" {
                *d = serde_json::json!("original");
            }
        }
    }
    Ok(v)
}

#[tokio::test]
async fn v1_fixture_is_v1() {
    let (f, _) = load();
    assert!(!f.events.is_empty());
    for e in &f.events {
        assert_eq!(e.schema_version, 1);
        assert_eq!(e.payload.v, envelope::ENVELOPE_V1);
        assert_eq!(e.payload.alg, envelope::ALG_XCHACHA20POLY1305);
    }
}

#[tokio::test]
async fn v1_fixture_loads_with_current_build() {
    let (f, key) = load();
    let v = Vault::open(store_with(&f, &key).await, &key)
        .await
        .expect("open");
    assert_eq!(v.personal_space(), f.space_id);
    let st = v.state(&f.space_id).expect("state");
    assert_eq!(st.head, f.events.len() as u64);
    assert_eq!(st.memories.len(), 3);
    assert_eq!(st.accepted_memories().count(), 1);
    assert_eq!(st.grants.len(), 1);
    assert!(st
        .memories
        .values()
        .all(|m| m.provenance.derivation == "verbatim"));
    assert_eq!(
        v.search(&f.space_id, &[l("health")], "tea", 10)
            .await
            .expect("q")
            .len(),
        1
    );
}

#[tokio::test]
async fn v1_fixture_replays_through_simulated_v2_migration() {
    let (f, key) = load();
    let migrations = Migrations::new(2).with_step(1, v1_to_v2);
    let mut v = Vault::open_with_migrations(store_with(&f, &key).await, &key, migrations)
        .await
        .expect("open v2");
    let check = |v: &Vault<SqliteStore>| {
        let st = v.state(&f.space_id).expect("state");
        assert_eq!(st.memories.len(), 3);
        for m in st.memories.values() {
            assert_eq!(
                m.provenance.derivation, "original",
                "migration step applied on replay"
            );
            assert_eq!(
                m.schema_version, 1,
                "projection records the stored event version"
            );
        }
        st.clone()
    };
    let first = check(&v);
    v.rebuild().await.expect("rebuild through migration");
    assert_eq!(check(&v), first);
    // Events themselves are untouched: the log still holds v1 ciphertext.
    assert_eq!(
        v.store().read_from(&f.space_id, 1).await.expect("read"),
        f.events
    );
}

#[tokio::test]
async fn missing_migration_step_is_an_explicit_error() {
    let (f, key) = load();
    let err = Vault::open_with_migrations(store_with(&f, &key).await, &key, Migrations::new(2))
        .await
        .expect_err("no 1->2 step");
    assert!(matches!(
        err,
        CoreError::UnsupportedSchemaVersion {
            found: 1,
            supported: 2
        }
    ));
}

#[tokio::test]
#[ignore = "generator: run once to (re)create the frozen v1 fixture"]
async fn generate_v1_fixture() {
    let vault_key = [0x5a; 32];
    let key = VaultKey::from_bytes(vault_key);
    let mut v = Vault::init(mem_store(&key), &key).await.expect("init");
    let sp = v.personal_space();
    let a = v
        .propose_memory(&sp, new_memory("Prefers green tea", &["health", "food"]))
        .await
        .expect("p");
    v.accept_memory(&sp, a).await.expect("a");
    let b = v
        .propose_memory(&sp, new_memory("Old address", &["home"]))
        .await
        .expect("p");
    v.accept_memory(&sp, b).await.expect("a");
    v.forget_memory(&sp, b).await.expect("f");
    v.propose_memory(&sp, new_memory("Pending review", &["work"]))
        .await
        .expect("p");
    v.issue_grant(
        &sp,
        NewGrant {
            agent_id: AgentId::new(),
            labels: vec![l("food")],
            ops: Ops {
                read: true,
                ..Ops::default()
            },
            ttl_secs: 86_400,
            limits: Limits {
                rate_per_min: Some(10),
                budget: None,
                count: None,
            },
            issued_by: v.owner(),
        },
    )
    .await
    .expect("grant");
    v.set_policy(&sp, "review", serde_json::json!({"auto_accept": false}))
        .await
        .expect("policy");
    let events = v.store().read_from(&sp, 1).await.expect("read");
    let f = Fixture {
        note: "SPEC-01 frozen fixture: schema_version=1 events. Test key only. Do not regenerate."
            .into(),
        vault_key,
        space_id: sp,
        events,
    };
    std::fs::write(
        fixture_path(),
        serde_json::to_string_pretty(&f).expect("ser") + "\n",
    )
    .expect("write");
}
