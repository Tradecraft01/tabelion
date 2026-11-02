//! Postgres backend (server). SPEC-01: compiles, every call returns `Unimplemented`.
//! The shared store suite runs against it with `#[ignore]`.

use super::{Snapshot, Store, StoreError};
use crate::event::Event;
use crate::ids::{MemoryId, SpaceId};
use crate::model::Label;
use crate::projection::IndexOp;

const WHAT: &str = "postgres store";

/// Placeholder Postgres store.
#[derive(Debug, Default)]
pub struct PostgresStore {
    _private: (),
}

impl PostgresStore {
    /// Construct a handle. No connection is made in SPEC-01.
    pub fn new() -> Self {
        Self { _private: () }
    }
}

impl Store for PostgresStore {
    fn append(&mut self, _: &SpaceId, _: &[Event]) -> Result<u64, StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    fn read_from(&self, _: &SpaceId, _: u64) -> Result<Vec<Event>, StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    fn head(&self, _: &SpaceId) -> Result<u64, StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    fn spaces(&self) -> Result<Vec<SpaceId>, StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    fn save_snapshot(&mut self, _: &SpaceId, _: &Snapshot) -> Result<(), StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    fn load_snapshot(&self, _: &SpaceId) -> Result<Option<Snapshot>, StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    fn apply_index(&mut self, _: &SpaceId, _: u64, _: &[IndexOp]) -> Result<(), StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    fn reset_index(&mut self, _: &SpaceId) -> Result<(), StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    fn index_seq(&self, _: &SpaceId) -> Result<u64, StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
    fn search(
        &self,
        _: &SpaceId,
        _: &[Label],
        _: &str,
        _: usize,
    ) -> Result<Vec<MemoryId>, StoreError> {
        Err(StoreError::Unimplemented(WHAT))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_call_is_unimplemented() {
        let mut s = PostgresStore::new();
        let sp = SpaceId::new();
        let u = Err(StoreError::Unimplemented(WHAT));
        assert_eq!(s.append(&sp, &[]), u.clone().map(|_: ()| 0));
        assert_eq!(s.head(&sp), u.clone().map(|_: ()| 0));
        assert_eq!(s.index_seq(&sp), u.clone().map(|_: ()| 0));
        assert!(s.read_from(&sp, 1).is_err());
        assert!(s.spaces().is_err());
        assert!(s.load_snapshot(&sp).is_err());
        assert!(s.reset_index(&sp).is_err());
        assert!(s.apply_index(&sp, 1, &[]).is_err());
        assert!(s.search(&sp, &[], "", 1).is_err());
    }
}
