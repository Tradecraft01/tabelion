//! The `Store` trait (NEVER-BREAK §6) and its backends.
//!
//! Business logic only talks to [`Store`]; no backend-specific SQL lives outside this module.
//! Events and snapshots cross the trait boundary as ciphertext. The search index is the only
//! plaintext the trait carries; server-side stores refuse it (ADR-0004).

use std::future::Future;

use thiserror::Error;

use crate::envelope::Encrypted;
use crate::event::Event;
use crate::ids::{MemoryId, SpaceId};
use crate::model::Label;
use crate::projection::IndexOp;

pub mod postgres;
pub mod sqlite;

pub use postgres::{KeyCustody, PostgresStore};
pub use sqlite::SqliteStore;

/// Storage failures. Messages carry no payload data.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum StoreError {
    /// `append` was called with no events.
    #[error("empty append")]
    EmptyAppend,
    /// The first appended `seq` is not `head + 1` (concurrent writer or caller bug).
    #[error("sequence conflict: expected {expected}, got {got}")]
    SeqConflict {
        /// Expected next sequence number.
        expected: u64,
        /// Sequence number supplied.
        got: u64,
    },
    /// Appended events are not contiguous.
    #[error("non-contiguous append")]
    NonContiguous,
    /// The database could not be opened with the supplied key, or is not a database.
    #[error("wrong key or not a database")]
    WrongKey,
    /// The store's on-disk schema is newer than this build.
    #[error("unsupported store schema {0}")]
    UnsupportedSchema(i64),
    /// Stored data failed to decode.
    #[error("corrupt store: {0}")]
    Corrupt(&'static str),
    /// The operation is refused by design on this backend (e.g. plaintext search on a
    /// zero-knowledge server store, ADR-0004).
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
    /// Backend not implemented yet.
    #[error("unimplemented: {0}")]
    Unimplemented(&'static str),
    /// Key derivation for the store failed.
    #[error("store key derivation failed")]
    KeyDerivation,
    /// Other backend error.
    #[error("backend error: {0}")]
    Backend(String),
}

/// An encrypted projection snapshot for one space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// Sequence number the snapshot reflects.
    pub seq: u64,
    /// Encrypted, serialised [`crate::projection::SpaceState`].
    pub state: Encrypted,
}

/// Persistence for the event log, projection snapshots and the search index.
///
/// Async since ADR-0005: methods return `Send` futures so the door and sync can drive any
/// backend from a multi-threaded runtime. Blocking backends (SQLite) offload to a blocking pool.
pub trait Store: Send + Sync {
    /// Atomically append `events` to `space`'s log. The first event's `seq` must equal the
    /// current head + 1 and the batch must be contiguous. Returns the new head.
    fn append(
        &mut self,
        space: &SpaceId,
        events: &[Event],
    ) -> impl Future<Output = Result<u64, StoreError>> + Send;

    /// Events of `space` with `seq >= from_seq`, in order.
    fn read_from(
        &self,
        space: &SpaceId,
        from_seq: u64,
    ) -> impl Future<Output = Result<Vec<Event>, StoreError>> + Send;

    /// Highest `seq` in `space` (0 if empty).
    fn head(&self, space: &SpaceId) -> impl Future<Output = Result<u64, StoreError>> + Send;

    /// All spaces with at least one event, ordered by id.
    fn spaces(&self) -> impl Future<Output = Result<Vec<SpaceId>, StoreError>> + Send;

    /// Replace the snapshot of `space`.
    fn save_snapshot(
        &mut self,
        space: &SpaceId,
        snapshot: &Snapshot,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// Latest snapshot of `space`, if any.
    fn load_snapshot(
        &self,
        space: &SpaceId,
    ) -> impl Future<Output = Result<Option<Snapshot>, StoreError>> + Send;

    /// Atomically apply index changes and record that the index reflects `through_seq`.
    /// Zero-knowledge backends reject `Upsert` (plaintext) with `Unsupported` (ADR-0004).
    fn apply_index(
        &mut self,
        space: &SpaceId,
        through_seq: u64,
        ops: &[IndexOp],
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// Drop all index entries for `space` and reset its index sequence to 0.
    fn reset_index(
        &mut self,
        space: &SpaceId,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// Sequence number the index of `space` reflects (0 if never indexed).
    fn index_seq(&self, space: &SpaceId) -> impl Future<Output = Result<u64, StoreError>> + Send;

    /// Indexed memories in `space` carrying *all* `labels` and matching every term of `text`
    /// (empty text = label filter only). Ranked by relevance, then id. At most `limit` results.
    /// Zero-knowledge backends return `Unsupported` (ADR-0004).
    fn search(
        &self,
        space: &SpaceId,
        labels: &[Label],
        text: &str,
        limit: usize,
    ) -> impl Future<Output = Result<Vec<MemoryId>, StoreError>> + Send;
}

/// One write in an atomic [`KeyStore::kv_batch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KvOp {
    /// Insert or replace a record.
    Put {
        /// Namespace.
        ns: String,
        /// Key.
        key: String,
        /// Value (ciphertext or public data).
        value: Vec<u8>,
    },
    /// Delete a record (absent is not an error).
    Delete {
        /// Namespace.
        ns: String,
        /// Key.
        key: String,
    },
}

/// Erasable storage for key material (SPEC-02, ADR-0006). Separate from [`Store`] (whose shape
/// is frozen) because crypto-shredding needs records that can actually be destroyed, which the
/// append-only event log must never allow.
///
/// Values are always ciphertext (sealed boxes, envelopes) or public data; a backend never sees
/// a plaintext key.
pub trait KeyStore: Send + Sync {
    /// Insert or replace a record.
    fn kv_put(
        &mut self,
        ns: &str,
        key: &str,
        value: &[u8],
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// Read a record.
    fn kv_get(
        &self,
        ns: &str,
        key: &str,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, StoreError>> + Send;

    /// All records in `ns` whose key starts with `prefix`, ordered by key.
    fn kv_list(
        &self,
        ns: &str,
        prefix: &str,
    ) -> impl Future<Output = Result<Vec<(String, Vec<u8>)>, StoreError>> + Send;

    /// Delete a record. Returns whether it existed.
    fn kv_delete(
        &mut self,
        ns: &str,
        key: &str,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;

    /// Apply `ops` atomically: all of them or none (SPEC-04: ledger entries and the chain head
    /// are written in one transaction).
    fn kv_batch(&mut self, ops: Vec<KvOp>) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// Make prior deletions durable and unrecoverable from the backend's files (e.g. secure
    /// delete + WAL checkpoint). Called after shredding.
    fn purge(&mut self) -> impl Future<Output = Result<(), StoreError>> + Send;
}

/// Events and KeyStore records written in **one** transaction (ADR-0011): an owner approval
/// appends `GrantIssued` and moves the request record together, or does neither. A sibling of
/// [`Store`] and [`KeyStore`], which are unchanged.
pub trait AtomicStore: Store + KeyStore {
    /// Append `events` (same rules as [`Store::append`]) and apply `ops` atomically. Returns the
    /// new head.
    fn append_with_kv(
        &mut self,
        space: &SpaceId,
        events: &[Event],
        ops: Vec<KvOp>,
    ) -> impl Future<Output = Result<u64, StoreError>> + Send;
}
