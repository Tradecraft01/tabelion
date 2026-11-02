//! The `Store` trait (NEVER-BREAK §6) and its backends.
//!
//! Business logic only talks to [`Store`]; no backend-specific SQL lives outside this module.
//! Events and snapshots cross the trait boundary as ciphertext. The search index is the only
//! plaintext the trait carries; see SPEC-01-REPORT for the server-side implication.

use thiserror::Error;

use crate::envelope::Encrypted;
use crate::event::Event;
use crate::ids::{MemoryId, SpaceId};
use crate::model::Label;
use crate::projection::IndexOp;

pub mod postgres;
pub mod sqlite;

pub use postgres::PostgresStore;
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
    /// Backend not implemented yet.
    #[error("unimplemented: {0}")]
    Unimplemented(&'static str),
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
pub trait Store {
    /// Atomically append `events` to `space`'s log. The first event's `seq` must equal the
    /// current head + 1 and the batch must be contiguous. Returns the new head.
    fn append(&mut self, space: &SpaceId, events: &[Event]) -> Result<u64, StoreError>;

    /// Events of `space` with `seq >= from_seq`, in order.
    fn read_from(&self, space: &SpaceId, from_seq: u64) -> Result<Vec<Event>, StoreError>;

    /// Highest `seq` in `space` (0 if empty).
    fn head(&self, space: &SpaceId) -> Result<u64, StoreError>;

    /// All spaces with at least one event, ordered by id.
    fn spaces(&self) -> Result<Vec<SpaceId>, StoreError>;

    /// Replace the snapshot of `space`.
    fn save_snapshot(&mut self, space: &SpaceId, snapshot: &Snapshot) -> Result<(), StoreError>;

    /// Latest snapshot of `space`, if any.
    fn load_snapshot(&self, space: &SpaceId) -> Result<Option<Snapshot>, StoreError>;

    /// Atomically apply index changes and record that the index reflects `through_seq`.
    fn apply_index(
        &mut self,
        space: &SpaceId,
        through_seq: u64,
        ops: &[IndexOp],
    ) -> Result<(), StoreError>;

    /// Drop all index entries for `space` and reset its index sequence to 0.
    fn reset_index(&mut self, space: &SpaceId) -> Result<(), StoreError>;

    /// Sequence number the index of `space` reflects (0 if never indexed).
    fn index_seq(&self, space: &SpaceId) -> Result<u64, StoreError>;

    /// Indexed memories in `space` carrying *all* `labels` and matching every term of `text`
    /// (empty text = label filter only). Ranked by relevance, then id. At most `limit` results.
    fn search(
        &self,
        space: &SpaceId,
        labels: &[Label],
        text: &str,
        limit: usize,
    ) -> Result<Vec<MemoryId>, StoreError>;
}
