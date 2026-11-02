//! Door errors. Messages carry ids, counts and reasons only — never content.

use tabelion_core::{CoreError, StoreError};
use tabelion_ledger::LedgerError;

/// Errors opening or running the door.
#[derive(Debug, thiserror::Error)]
pub enum DoorError {
    /// Vault failure.
    #[error(transparent)]
    Core(#[from] CoreError),
    /// Store failure.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The stored ledger failed verification.
    #[error(transparent)]
    Ledger(#[from] LedgerError),
    /// The stored chain does not reach the persisted head (ARCHITECTURE §5).
    #[error(
        "ledger truncated: head record expects seq {expected_seq:?}, chain ends at {found_seq:?}"
    )]
    Truncated {
        /// Seq of the persisted head (`None`: head record missing).
        expected_seq: Option<u64>,
        /// Last seq of the stored chain (`None`: no entries).
        found_seq: Option<u64>,
    },
    /// The stored chain reaches or passes the head seq but not the head hash.
    #[error("ledger head does not match the stored chain")]
    HeadMismatch,
    /// A persisted ledger record could not be decoded.
    #[error("ledger record corrupt: {0}")]
    Corrupt(&'static str),
    /// The ledger writer stopped; the door refuses calls (fail closed).
    #[error("ledger writer unavailable")]
    LedgerUnavailable,
    /// Bad configuration.
    #[error("config: {0}")]
    Config(String),
}
