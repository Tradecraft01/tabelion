#![allow(dead_code)]

use tabelion_core::*;

pub fn l(s: &str) -> Label {
    Label::new(s).expect("label")
}

/// Test master key (provider-style; avoids Argon2id cost in most tests).
pub fn master() -> MasterKey {
    MasterKey::from_bytes([0x11; 32])
}

pub fn setup() -> Setup {
    Setup::with_master_key(master()).expect("setup")
}

pub fn file_store(dir: &std::path::Path, key: &MasterKey) -> SqliteStore {
    SqliteStore::open_with_master(dir.join("vault.db"), key).expect("open")
}

pub fn mem_store(key: &MasterKey) -> SqliteStore {
    SqliteStore::open_in_memory(&key.db_key().expect("db key")).expect("open")
}

pub async fn new_vault() -> Vault<SqliteStore> {
    let s = setup();
    Vault::init(mem_store(&s.master_key), &s)
        .await
        .expect("init")
}

pub fn new_memory(content: &str, labels: &[&str]) -> NewMemory {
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
