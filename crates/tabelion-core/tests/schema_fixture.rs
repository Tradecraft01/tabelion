//! Schema fixtures (NEVER-BREAK §1: migrations are replays; CLAUDE.md: every schema bump adds a
//! fixture test from the previous version).
//!
//! - `events_v1.json`: written by SPEC-01 (`schema_version = 1`, legacy_v0 keys). Frozen.
//! - `events_v2.json`: written by SPEC-02 (`schema_version = 2`, HKDF hierarchy, plus the key
//!   records needed to read it). Frozen.
//! - `events_v3.json`: v3 (ForgetProposed), generated retroactively at 9ac88de, the last v3
//!   build (generator source: `fixtures/events_v3.generator.rs.txt`). Frozen.
//! - `events_v4.json`: v4 (session grant scope, v4 import source string), frozen at the v4
//!   commit by `generate_v4_fixture`.
//! - `events_v5.json`: v5 (structured provenance, MemoryRejected, forget reason), frozen at
//!   the v5 commit by `generate_v5_fixture`.
//!
//! CLAUDE.md: every schema bump freezes a fixture at the same commit.
//!
//! Never regenerate a fixture to make a test pass: they represent data already on devices.

mod common;

use std::path::PathBuf;

use common::*;
use serde::{Deserialize, Serialize};
use tabelion_core::keys::layout::*;
use tabelion_core::keys::legacy_v0;
use tabelion_core::*;

#[derive(Serialize, Deserialize)]
struct FixtureV1 {
    note: String,
    /// Test-only key (SPEC-01 called it the vault key; it is the master key). Never a real key.
    vault_key: [u8; 32],
    space_id: SpaceId,
    events: Vec<Event>,
}

#[derive(Serialize, Deserialize)]
struct FixtureV2 {
    note: String,
    /// Test-only master key. Never a real key.
    master_key: [u8; 32],
    space_id: SpaceId,
    events: Vec<Event>,
    /// `(namespace, name, value)` key records (ciphertext / public data only).
    key_records: Vec<(String, String, Vec<u8>)>,
}

const KEY_NAMESPACES: [&str; 4] = [NS_DEVICE, NS_SPACE_KEYS, NS_SPACE_WRAPS, NS_OBJECT_KEYS];

fn load_named(name: &str) -> (FixtureV2, MasterKey) {
    let raw = std::fs::read_to_string(fixture_path(name)).expect("fixture present");
    let f: FixtureV2 = serde_json::from_str(&raw).expect("fixture parses");
    let key = MasterKey::from_bytes(f.master_key);
    (f, key)
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn load_v1() -> (FixtureV1, MasterKey) {
    let raw = std::fs::read_to_string(fixture_path("events_v1.json")).expect("fixture present");
    let f: FixtureV1 = serde_json::from_str(&raw).expect("fixture parses");
    let key = MasterKey::from_bytes(f.vault_key);
    (f, key)
}

fn load_v2() -> (FixtureV2, MasterKey) {
    let raw = std::fs::read_to_string(fixture_path("events_v2.json")).expect("fixture present");
    let f: FixtureV2 = serde_json::from_str(&raw).expect("fixture parses");
    let key = MasterKey::from_bytes(f.master_key);
    (f, key)
}

async fn store_v1(f: &FixtureV1, key: &MasterKey) -> SqliteStore {
    let mut s = mem_store(key);
    s.append(&f.space_id, &f.events)
        .await
        .expect("load fixture events");
    s
}

async fn store_v2(f: &FixtureV2, key: &MasterKey) -> SqliteStore {
    let mut s = mem_store(key);
    s.append(&f.space_id, &f.events)
        .await
        .expect("load fixture events");
    for (ns, name, value) in &f.key_records {
        s.kv_put(ns, name, value).await.expect("load key record");
    }
    s
}

/// Simulated v3 schema: provenance derivation `verbatim` is renamed `original`.
fn v2_to_v3(kind: EventKind, mut v: serde_json::Value) -> Result<serde_json::Value> {
    if kind == EventKind::MemoryProposed {
        if let Some(d) = v.pointer_mut("/provenance/derivation") {
            if d == "verbatim" {
                *d = serde_json::json!("original");
            }
        }
    }
    Ok(v)
}

fn simulated_v3() -> Migrations {
    Migrations::new(3)
        .with_step(1, event::upcast_v1_to_v2)
        .with_step(2, v2_to_v3)
}

// ---------------------------------------------------------------- v1 (SPEC-01) fixture

#[test]
fn v1_fixture_is_v1_under_the_legacy_key() {
    let (f, key) = load_v1();
    let legacy_kid = legacy_v0::payload_key(&key).expect("legacy").kid();
    assert!(!f.events.is_empty());
    for e in &f.events {
        assert_eq!(e.schema_version, 1);
        assert_eq!(e.payload.v, envelope::ENVELOPE_V1);
        assert_eq!(e.payload.alg, envelope::ALG_XCHACHA20POLY1305);
        assert_eq!(e.payload.kid, legacy_kid, "routed to legacy_v0 by kid");
    }
}

#[tokio::test]
async fn v1_fixture_opens_and_replays_through_new_key_code() {
    let (f, key) = load_v1();
    let mut v = Vault::open(store_v1(&f, &key).await, &key)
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
    assert!(st.memories.values().all(|m| m.schema_version == 1));
    assert_eq!(
        v.search(&f.space_id, &[l("health")], "tea", 10)
            .await
            .expect("q")
            .len(),
        1
    );

    // Newly sealed events carry the HKDF-derived kid of the space's new key, not the legacy one.
    let legacy_kid = legacy_v0::payload_key(&key).expect("legacy").kid();
    let current = v
        .current_kid(&f.space_id)
        .expect("space key created on upgrade");
    assert_ne!(current, legacy_kid);
    let seq = v
        .set_policy(&f.space_id, "post-upgrade", serde_json::json!(true))
        .await
        .expect("write");
    let new = v.store().read_from(&f.space_id, seq).await.expect("read");
    assert_eq!(new[0].payload.kid, current);
    assert_eq!(new[0].schema_version, CURRENT_SCHEMA_VERSION);
    let id = v
        .propose_memory(&f.space_id, new_memory("after upgrade", &[]))
        .await
        .expect("propose");

    // Reopen: mixed legacy + new events replay; the upgrade is not repeated.
    let v = Vault::open(v.into_store(), &key).await.expect("reopen");
    assert_eq!(v.current_kid(&f.space_id), Some(current));
    let st = v.state(&f.space_id).expect("state");
    assert_eq!(st.memories[&id].content.as_deref(), Some("after upgrade"));
    assert_eq!(st.accepted_memories().count(), 1);
}

#[tokio::test]
async fn v1_fixture_replays_through_simulated_v3_migration() {
    let (f, key) = load_v1();
    let mut v = Vault::open_with_migrations(store_v1(&f, &key).await, &key, simulated_v3())
        .await
        .expect("open v3");
    let check = |v: &Vault<SqliteStore>| {
        let st = v.state(&f.space_id).expect("state");
        assert_eq!(st.memories.len(), 3);
        for m in st.memories.values() {
            assert_eq!(
                m.provenance.derivation, "original",
                "v2→v3 step applied on replay"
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
    let (f, key) = load_v1();
    let err = Vault::open_with_migrations(store_v1(&f, &key).await, &key, Migrations::new(2))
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

// ---------------------------------------------------------------- v2 (SPEC-02) fixture

#[test]
fn v2_fixture_is_v2() {
    let (f, _) = load_v2();
    assert!(f.events.iter().all(|e| e.schema_version == 2));
    assert!(f.key_records.iter().any(|(ns, _, _)| ns == NS_OBJECT_KEYS));
}

#[tokio::test]
async fn v2_fixture_opens_with_bodies_and_shredded_memory() {
    let (f, key) = load_v2();
    let v = Vault::open(store_v2(&f, &key).await, &key)
        .await
        .expect("open");
    let st = v.state(&f.space_id).expect("state");
    assert_eq!(st.memories.len(), 3);
    let by_content = |c: &str| {
        st.memories
            .values()
            .find(|m| m.content.as_deref() == Some(c))
    };
    assert_eq!(
        by_content("Prefers green tea").expect("accepted").status,
        MemoryStatus::Accepted
    );
    assert_eq!(
        by_content("Pending review").expect("proposed").status,
        MemoryStatus::Proposed
    );
    let forgotten: Vec<_> = st
        .memories
        .values()
        .filter(|m| m.status == MemoryStatus::Forgotten)
        .collect();
    assert_eq!(forgotten.len(), 1);
    assert!(forgotten[0].content.is_none());
    assert_eq!(
        v.search(&f.space_id, &[l("food")], "tea", 10)
            .await
            .expect("q")
            .len(),
        1
    );
}

#[tokio::test]
async fn v2_fixture_replays_through_simulated_v3_migration() {
    let (f, key) = load_v2();
    let v = Vault::open_with_migrations(store_v2(&f, &key).await, &key, simulated_v3())
        .await
        .expect("open");
    let st = v.state(&f.space_id).expect("state");
    assert!(st
        .memories
        .values()
        .all(|m| m.provenance.derivation == "original"));
}

#[tokio::test]
#[ignore = "generator: run once to create the frozen v2 fixture; never to update it"]
async fn generate_v2_fixture() {
    let path = fixture_path("events_v2.json");
    assert!(!path.exists(), "fixture is frozen; refusing to overwrite");
    let master_key = [0x6b; 32];
    let setup = Setup::with_master_key(MasterKey::from_bytes(master_key)).expect("setup");
    let mut v = Vault::init(mem_store(&setup.master_key), &setup)
        .await
        .expect("init");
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
    let mut key_records = Vec::new();
    for ns in KEY_NAMESPACES {
        for (name, value) in v.store().kv_list(ns, "").await.expect("list") {
            key_records.push((ns.to_string(), name, value));
        }
    }
    let f = FixtureV2 {
        note: "SPEC-02 frozen fixture: schema_version=2 events + key records. Test key only. Do not regenerate.".into(),
        master_key,
        space_id: sp,
        events,
        key_records,
    };
    std::fs::write(path, serde_json::to_string_pretty(&f).expect("ser") + "\n").expect("write");
}

// ---------------------------------------------------------------- v2 → v3 (ForgetProposed)

#[tokio::test]
async fn v2_fixture_replays_under_v3_and_takes_forget_proposals() {
    const { assert!(CURRENT_SCHEMA_VERSION >= 3) };
    let (f, key) = load_v2();
    let mut v = Vault::open(store_v2(&f, &key).await, &key)
        .await
        .expect("open v2 under v3");
    let tea = {
        let st = v.state(&f.space_id).expect("state");
        st.memories
            .values()
            .find(|m| m.content.as_deref() == Some("Prefers green tea"))
            .expect("tea")
            .id
    };
    let agent = AgentId::new();
    let seq = v
        .propose_forget(&f.space_id, tea, agent)
        .await
        .expect("propose forget");
    assert!(
        v.propose_forget(&f.space_id, tea, agent).await.is_err(),
        "already pending"
    );
    let log = v.store().read_from(&f.space_id, 1).await.expect("read");
    assert!(
        log[..f.events.len()].iter().all(|e| e.schema_version == 2),
        "v2 events untouched"
    );
    let new = &log[seq as usize - 1];
    assert_eq!(
        (new.kind, new.schema_version),
        (EventKind::ForgetProposed, CURRENT_SCHEMA_VERSION)
    );

    // Mixed v2 + v3 log replays; the proposal survives; owner approval forgets.
    let mut v = Vault::open(v.into_store(), &key).await.expect("reopen");
    let m = &v.state(&f.space_id).expect("state").memories[&tea];
    assert_eq!(m.forget_proposed.map(|p| p.by), Some(agent));
    assert_eq!(
        m.status,
        MemoryStatus::Accepted,
        "still readable until the owner decides"
    );
    v.forget_memory(&f.space_id, tea)
        .await
        .expect("owner approves");
    assert_eq!(
        v.state(&f.space_id).expect("state").memories[&tea].status,
        MemoryStatus::Forgotten
    );
    assert!(
        v.propose_forget(&f.space_id, tea, agent).await.is_err(),
        "already forgotten"
    );
}

// ---------------------------------------------------------------- v3 → v4 (grant scope)

#[tokio::test]
async fn v2_fixture_replays_under_v4_and_takes_session_grants() {
    const { assert!(CURRENT_SCHEMA_VERSION >= 4) };
    let (f, key) = load_v2();
    let mut v = Vault::open(store_v2(&f, &key).await, &key)
        .await
        .expect("open v2 under v4");
    let sp = f.space_id;
    assert!(
        v.state(&sp)
            .expect("state")
            .grants
            .values()
            .all(|g| g.scope == GrantScope::Standing),
        "grants issued before v4 are standing"
    );
    let owner = v.owner();
    let grant = |ttl| NewGrant {
        agent_id: AgentId::new(),
        labels: vec![Label::new("food").expect("l")],
        ops: Ops {
            read: true,
            write: false,
            act: false,
        },
        ttl_secs: ttl,
        limits: Limits::default(),
        issued_by: owner,
    };
    assert!(
        v.issue_grant_with(
            &sp,
            GrantId::new(),
            grant(3601),
            GrantScope::Session,
            vec![]
        )
        .await
        .is_err(),
        "session grants last at most an hour"
    );
    let session = v
        .issue_grant_with(&sp, GrantId::new(), grant(600), GrantScope::Session, vec![])
        .await
        .expect("session grant");
    let standing = v
        .issue_grant(&sp, grant(600))
        .await
        .expect("standing grant");
    let log = v.store().read_from(&sp, 1).await.expect("read");
    assert!(log[..f.events.len()].iter().all(|e| e.schema_version == 2));
    assert!(log[f.events.len()..]
        .iter()
        .all(|e| e.schema_version == CURRENT_SCHEMA_VERSION));
    // A standing grant encodes exactly as before v4: no `scope` key.
    let g = tabelion_core::event::GrantIssued {
        grant_id: GrantId::new(),
        agent_id: AgentId::new(),
        labels: vec![],
        ops: Ops::default(),
        ttl_secs: 1,
        limits: Limits::default(),
        issued_by: owner,
        scope: GrantScope::Standing,
    };
    assert!(serde_json::to_value(&g)
        .expect("ser")
        .get("scope")
        .is_none());
    let mut s = g.clone();
    s.scope = GrantScope::Session;
    assert_eq!(serde_json::to_value(&s).expect("ser")["scope"], "session");

    // The mixed v2 + v4 log replays with scopes intact.
    let v = Vault::open(v.into_store(), &key).await.expect("reopen");
    let st = v.state(&sp).expect("state");
    assert_eq!(st.grants[&session].scope, GrantScope::Session);
    assert_eq!(st.grants[&standing].scope, GrantScope::Standing);
}

// ---------------------------------------------------------------- v4 fixture (frozen)

#[tokio::test]
#[ignore = "generator: ran once at the v4 commit to freeze events_v4.json; never to update it"]
async fn generate_v4_fixture() {
    assert_eq!(
        CURRENT_SCHEMA_VERSION, 4,
        "only a v4 build writes the v4 fixture"
    );
    let path = fixture_path("events_v4.json");
    assert!(!path.exists(), "fixture is frozen; refusing to overwrite");
    let master_key = [0x4d; 32];
    let setup = Setup::with_master_key(MasterKey::from_bytes(master_key)).expect("setup");
    let mut v = Vault::init(mem_store(&setup.master_key), &setup)
        .await
        .expect("init");
    let sp = v.personal_space();
    let owner = v.owner();
    let a = v
        .propose_memory(&sp, new_memory("Prefers green tea", &["food"]))
        .await
        .expect("p");
    v.accept_memory(&sp, a).await.expect("a");
    // An imported memory with the v4 source string `import:<vendor>:<conversation id>`.
    let mut imported = new_memory("My dentist is Dr Example", &["health"]);
    imported.provenance = Provenance {
        source: "import:chatgpt:a1b2c3d4-0000-4000-8000-000000000001".into(),
        actor: "owner-import".into(),
        ts: 1_714_557_604_000,
        derivation: "extract_v1".into(),
        origin_ref: None,
        supersedes: None,
    };
    imported.confidence = 0.6;
    let i = v.propose_memory(&sp, imported).await.expect("p");
    v.accept_memory(&sp, i).await.expect("a");
    let b = v
        .propose_memory(&sp, new_memory("Old address", &["home"]))
        .await
        .expect("p");
    v.accept_memory(&sp, b).await.expect("a");
    v.forget_memory(&sp, b).await.expect("f");
    let agent = AgentId::new();
    v.propose_forget(&sp, a, agent)
        .await
        .expect("forget proposed (v3 kind)");
    let grant = |ttl| NewGrant {
        agent_id: agent,
        labels: vec![l("food")],
        ops: Ops {
            read: true,
            ..Ops::default()
        },
        ttl_secs: ttl,
        limits: Limits::default(),
        issued_by: owner,
    };
    let standing = v.issue_grant(&sp, grant(86_400)).await.expect("standing");
    v.issue_grant_with(&sp, GrantId::new(), grant(600), GrantScope::Session, vec![])
        .await
        .expect("session grant (v4 field)");
    v.revoke_grant(&sp, standing).await.expect("revoke");
    let events = v.store().read_from(&sp, 1).await.expect("read");
    let mut key_records = Vec::new();
    for ns in KEY_NAMESPACES {
        for (name, value) in v.store().kv_list(ns, "").await.expect("list") {
            key_records.push((ns.to_string(), name, value));
        }
    }
    let f = FixtureV2 {
        note: "SPEC-06b frozen fixture: schema_version=4 events (incl. a session grant and a v4 import source string) + key records. Test key only. Do not regenerate.".into(),
        master_key,
        space_id: sp,
        events,
        key_records,
    };
    std::fs::write(path, serde_json::to_string_pretty(&f).expect("ser") + "\n").expect("write");
}

// ---------------------------------------------------------------- v3, v4 fixtures under v5

#[tokio::test]
async fn v3_fixture_is_v3_and_replays_under_v5() {
    let (f, key) = load_named("events_v3.json");
    assert!(f.events.iter().all(|e| e.schema_version == 3));
    assert!(f.events.iter().any(|e| e.kind == EventKind::ForgetProposed));
    let v = Vault::open(store_v2(&f, &key).await, &key)
        .await
        .expect("open v3 under v5");
    let st = v.state(&f.space_id).expect("state");
    let tea = st
        .memories
        .values()
        .find(|m| m.content.as_deref() == Some("Prefers green tea"))
        .expect("tea");
    assert!(tea.forget_proposed.is_some(), "v3 ForgetProposed replays");
    assert_eq!(tea.forget_reason, None);
    assert!(st.grants.values().all(|g| g.scope == GrantScope::Standing));
    assert_eq!(
        st.memories
            .values()
            .filter(|m| m.status == MemoryStatus::Forgotten)
            .count(),
        1
    );
}

#[tokio::test]
async fn v4_fixture_is_v4_and_its_import_source_splits_under_v5() {
    let (f, key) = load_named("events_v4.json");
    assert!(f.events.iter().all(|e| e.schema_version == 4));
    let mut v = Vault::open(store_v2(&f, &key).await, &key)
        .await
        .expect("open v4 under v5");
    let check = |v: &Vault<SqliteStore>| {
        let st = v.state(&f.space_id).expect("state");
        let m = st
            .memories
            .values()
            .find(|m| m.content.as_deref() == Some("My dentist is Dr Example"))
            .expect("imported");
        assert_eq!(m.provenance.source, "import:chatgpt", "v4→v5 split");
        assert_eq!(
            m.provenance.origin_ref.as_deref(),
            Some("a1b2c3d4-0000-4000-8000-000000000001")
        );
        assert_eq!(m.provenance.supersedes, None);
        let manual = st
            .memories
            .values()
            .find(|m| m.content.as_deref() == Some("Prefers green tea"))
            .expect("manual");
        assert_eq!(
            (
                manual.provenance.source.as_str(),
                manual.provenance.origin_ref.as_deref()
            ),
            ("manual", None)
        );
        assert_eq!(
            st.grants
                .values()
                .filter(|g| g.scope == GrantScope::Session)
                .count(),
            1
        );
    };
    check(&v);
    v.rebuild().await.expect("rebuild");
    check(&v);
    // Events are never rewritten: the log still holds the v4 bytes.
    assert_eq!(
        v.store().read_from(&f.space_id, 1).await.expect("read"),
        f.events
    );
}

#[tokio::test]
async fn snapshot_with_the_v4_source_string_is_split_on_load() {
    let s = setup();
    let key = s.master_key.clone();
    let mut v = Vault::init(mem_store(&key), &s).await.expect("init");
    let sp = v.personal_space();
    let mut m = new_memory("Old-style import", &["food"]);
    m.provenance = Provenance::new("import:claude:conv-9", "owner-import", 1, "extract_v1");
    let id = v.propose_memory(&sp, m).await.expect("p");
    // What a v4 build would have snapshotted: the joined string.
    v.snapshot().await.expect("snapshot");
    let v = Vault::open(v.into_store(), &key)
        .await
        .expect("reopen from snapshot");
    let p = &v.state(&sp).expect("s").memories[&id].provenance;
    assert_eq!(
        (p.source.as_str(), p.origin_ref.as_deref()),
        ("import:claude", Some("conv-9"))
    );
}

// ---------------------------------------------------------------- v5 fixture (frozen)

const KEY_NAMESPACES_V5: [&str; 5] = [
    NS_DEVICE,
    NS_SPACE_KEYS,
    NS_SPACE_WRAPS,
    NS_OBJECT_KEYS,
    NS_REJECTED,
];

#[tokio::test]
#[ignore = "generator: ran once at the v5 commit to freeze events_v5.json; never to update it"]
async fn generate_v5_fixture() {
    assert_eq!(
        CURRENT_SCHEMA_VERSION, 5,
        "only a v5 build writes the v5 fixture"
    );
    let path = fixture_path("events_v5.json");
    assert!(!path.exists(), "fixture is frozen; refusing to overwrite");
    let master_key = [0x5e; 32];
    let setup = Setup::with_master_key(MasterKey::from_bytes(master_key)).expect("setup");
    let mut v = Vault::init(mem_store(&setup.master_key), &setup)
        .await
        .expect("init");
    let sp = v.personal_space();
    let imp = |text: &str, labels: &[&str], supersedes| NewMemory {
        memory_type: MemoryType::Fact,
        content: text.into(),
        labels: labels.iter().map(|s| l(s)).collect(),
        provenance: Provenance {
            source: "import:chatgpt".into(),
            actor: "owner-import".into(),
            ts: 1_714_557_604_000,
            derivation: "extract_v1".into(),
            origin_ref: Some("a1b2c3d4-0000-4000-8000-000000000001".into()),
            supersedes,
        },
        confidence: 0.6,
    };
    // Accepted as proposed.
    let a = v
        .propose_memory(&sp, imp("My dentist is Dr Example", &["health"], None))
        .await
        .expect("p");
    v.accept_memory(&sp, a).await.expect("a");
    // Relabelled on accept: forget(reason relabel) + accepted copy with supersedes.
    let b = v
        .propose_memory(&sp, imp("I prefer green tea", &["preferences"], None))
        .await
        .expect("p");
    v.forget_memory_with(&sp, b, Some(ForgetReason::Relabel))
        .await
        .expect("f");
    let c = v
        .propose_memory(&sp, imp("I prefer green tea", &["food"], Some(b)))
        .await
        .expect("p");
    v.accept_memory(&sp, c).await.expect("a");
    // Rejected (fingerprint record in NS_REJECTED).
    let d = v
        .propose_memory(&sp, imp("My bank is Example Bank", &["finance"], None))
        .await
        .expect("p");
    v.reject_memory(&sp, d).await.expect("reject");
    let events = v.store().read_from(&sp, 1).await.expect("read");
    let mut key_records = Vec::new();
    for ns in KEY_NAMESPACES_V5 {
        for (name, value) in v.store().kv_list(ns, "").await.expect("list") {
            key_records.push((ns.to_string(), name, value));
        }
    }
    let f = FixtureV2 {
        note: "SPEC-05 review frozen fixture: schema_version=5 events (structured provenance with origin_ref/supersedes, forget reason relabel, MemoryRejected) + key records incl. one rejection fingerprint. Test key only. Do not regenerate.".into(),
        master_key,
        space_id: sp,
        events,
        key_records,
    };
    std::fs::write(path, serde_json::to_string_pretty(&f).expect("ser") + "\n").expect("write");
}

#[tokio::test]
async fn v5_fixture_is_v5_and_replays() {
    let (f, key) = load_named("events_v5.json");
    assert!(f.events.iter().all(|e| e.schema_version == 5));
    assert!(f.events.iter().any(|e| e.kind == EventKind::MemoryRejected));
    let v = Vault::open(store_v2(&f, &key).await, &key)
        .await
        .expect("open v5");
    let st = v.state(&f.space_id).expect("state");
    let relabelled = st
        .memories
        .values()
        .find(|m| m.forget_reason == Some(ForgetReason::Relabel))
        .expect("relabelled original");
    let copy = st
        .memories
        .values()
        .find(|m| m.provenance.supersedes == Some(relabelled.id))
        .expect("copy");
    assert_eq!(
        (copy.status, copy.content.as_deref()),
        (MemoryStatus::Accepted, Some("I prefer green tea"))
    );
    assert_eq!(
        copy.provenance.origin_ref.as_deref(),
        Some("a1b2c3d4-0000-4000-8000-000000000001")
    );
    let rejected: Vec<_> = st
        .memories
        .values()
        .filter(|m| m.status == MemoryStatus::Rejected)
        .collect();
    assert_eq!(rejected.len(), 1);
    assert!(rejected[0].content.is_none());
    assert!(v
        .is_rejected(&f.space_id, "my bank is example bank")
        .await
        .expect("r"));
}
