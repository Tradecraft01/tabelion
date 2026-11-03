//! Postgres backend (server). SPEC-01: compiles; log/snapshot calls return `Unimplemented`.
//! The shared store suite runs against it with `#[ignore]`.
//!
//! ADR-0004: a server store never receives plaintext search text. Unless the node holds the
//! space key (self-hosted / hosted-EU with customer-held keys), `search` and plaintext index
//! upserts return [`StoreError::Unsupported`]. That refusal is final, not a missing feature.

use super::{AtomicStore, KeyStore, KvOp, Snapshot, Store, StoreError};
use crate::event::Event;
use crate::ids::{MemoryId, SpaceId};
use crate::model::Label;
use crate::projection::IndexOp;

const WHAT: &str = "postgres store";
const ZK_SEARCH: &str = "plaintext search on a zero-knowledge server store (ADR-0004)";

/// Whether this node holds space keys and may therefore see plaintext search text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeyCustody {
    /// Default: the node never holds space keys (relay / hosted ciphertext only).
    #[default]
    ZeroKnowledge,
    /// The node holds the space key (customer-operated node). Search allowed once implemented.
    HoldsSpaceKey,
}

/// Placeholder Postgres store.
#[derive(Debug, Default)]
pub struct PostgresStore {
    custody: KeyCustody,
}

impl PostgresStore {
    /// A zero-knowledge handle. No connection is made in SPEC-01.
    pub fn new() -> Self {
        Self {
            custody: KeyCustody::ZeroKnowledge,
        }
    }

    /// A handle for a node that holds the space key.
    pub fn holding_space_key() -> Self {
        Self {
            custody: KeyCustody::HoldsSpaceKey,
        }
    }

    /// Key custody of this node.
    pub fn custody(&self) -> KeyCustody {
        self.custody
    }

    fn refuse_plaintext(&self) -> Result<(), StoreError> {
        match self.custody {
            KeyCustody::ZeroKnowledge => Err(StoreError::Unsupported(ZK_SEARCH)),
            KeyCustody::HoldsSpaceKey => Ok(()),
        }
    }
}

impl Store for PostgresStore {
    async fn append(&mut self, _: &SpaceId, _: &[Event]) -> Result<u64, StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    async fn read_from(&self, _: &SpaceId, _: u64) -> Result<Vec<Event>, StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    async fn head(&self, _: &SpaceId) -> Result<u64, StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    async fn spaces(&self) -> Result<Vec<SpaceId>, StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    async fn save_snapshot(&mut self, _: &SpaceId, _: &Snapshot) -> Result<(), StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    async fn load_snapshot(&self, _: &SpaceId) -> Result<Option<Snapshot>, StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    async fn apply_index(
        &mut self,
        _: &SpaceId,
        _: u64,
        ops: &[IndexOp],
    ) -> Result<(), StoreError> {
        if ops.iter().any(|op| matches!(op, IndexOp::Upsert { .. })) {
            self.refuse_plaintext()?;
        }
        Err(StoreError::Unimplemented(WHAT))
    }
    async fn reset_index(&mut self, _: &SpaceId) -> Result<(), StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    async fn index_seq(&self, _: &SpaceId) -> Result<u64, StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    async fn search(
        &self,
        _: &SpaceId,
        _: &[Label],
        _: &str,
        _: usize,
    ) -> Result<Vec<MemoryId>, StoreError> {
        self.refuse_plaintext()?;
        Err(StoreError::Unimplemented(WHAT))
    }
}

impl KeyStore for PostgresStore {
    async fn kv_put(&mut self, _: &str, _: &str, _: &[u8]) -> Result<(), StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    async fn kv_get(&self, _: &str, _: &str) -> Result<Option<Vec<u8>>, StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    async fn kv_list(&self, _: &str, _: &str) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    async fn kv_delete(&mut self, _: &str, _: &str) -> Result<bool, StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    async fn kv_batch(&mut self, _: Vec<KvOp>) -> Result<(), StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    async fn purge(&mut self) -> Result<(), StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
}

impl AtomicStore for PostgresStore {
    async fn append_with_kv(
        &mut self,
        _: &SpaceId,
        _: &[Event],
        _: Vec<KvOp>,
    ) -> Result<u64, StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upsert() -> IndexOp {
        IndexOp::Upsert {
            memory_id: MemoryId::new(),
            labels: vec![],
            text: "secret".into(),
        }
    }

    #[tokio::test]
    async fn log_calls_are_unimplemented() {
        let mut s = PostgresStore::new();
        let sp = SpaceId::new();
        let u = StoreError::Unimplemented(WHAT);
        assert_eq!(s.append(&sp, &[]).await, Err(u.clone()));
        assert_eq!(s.head(&sp).await, Err(u.clone()));
        assert_eq!(s.index_seq(&sp).await, Err(u.clone()));
        assert!(s.read_from(&sp, 1).await.is_err());
        assert!(s.spaces().await.is_err());
        assert!(s.load_snapshot(&sp).await.is_err());
        assert!(s.reset_index(&sp).await.is_err());
        assert_eq!(
            s.apply_index(
                &sp,
                1,
                &[IndexOp::Remove {
                    memory_id: MemoryId::new()
                }]
            )
            .await,
            Err(u)
        );
    }

    #[tokio::test]
    async fn key_store_is_unimplemented() {
        let mut s = PostgresStore::new();
        assert!(s.kv_put("n", "k", b"v").await.is_err());
        assert!(s.kv_get("n", "k").await.is_err());
        assert!(s.kv_list("n", "").await.is_err());
        assert!(s.kv_delete("n", "k").await.is_err());
        assert!(s.kv_batch(vec![]).await.is_err());
        assert!(s.purge().await.is_err());
    }

    #[tokio::test]
    async fn zero_knowledge_store_refuses_plaintext() {
        let mut s = PostgresStore::new();
        assert_eq!(s.custody(), KeyCustody::ZeroKnowledge);
        let sp = SpaceId::new();
        let refused = Err(StoreError::Unsupported(ZK_SEARCH));
        assert_eq!(
            s.search(&sp, &[], "x", 1).await,
            refused.clone().map(|_: ()| vec![])
        );
        assert_eq!(s.apply_index(&sp, 1, &[upsert()]).await, refused);
    }

    #[tokio::test]
    async fn key_holding_store_is_not_refused() {
        let mut s = PostgresStore::holding_space_key();
        let sp = SpaceId::new();
        assert_eq!(
            s.search(&sp, &[], "x", 1).await,
            Err(StoreError::Unimplemented(WHAT))
        );
        assert_eq!(
            s.apply_index(&sp, 1, &[upsert()]).await,
            Err(StoreError::Unimplemented(WHAT))
        );
    }
}
