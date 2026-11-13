//! tabelion-ledger — the record (NEVER-BREAK §3).
//!
//! Append-only, hash-chained, Ed25519-signed entries per space, in deterministic CBOR
//! (RFC 8949 §4.2), with a verifier that depends on nothing but this crate (and libsodium).
//! Exports: JSON Lines and CSV. Views: by actor, day, label.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used)]
#![warn(missing_docs)]

pub mod cbor;
pub mod chain;
pub mod entry;
pub mod export;
pub mod hex;
pub mod keys;
pub mod signer;
pub mod verify;
pub mod views;

pub use chain::{genesis, Chain, Draft};
pub use entry::{
    decode_chain, encode_chain, ActorId, ActorKind, Hash, Id, LedgerEntry, Op, PublicKey, Sig, Via,
    ATTRIBUTION_ME_ID, ATTRIBUTION_OTHER_ID, ATTRIBUTION_ROLEPLAY_ID, CLOCK_ADJUSTED_ID,
    VIA_APP_ID, VIA_CLI_ID, VIA_QUICK_ID,
};
pub use export::{from_jsonl, to_csv, to_jsonl, verify_jsonl, verify_jsonl_bytes};
pub use signer::{device_id, verify_sig, Ed25519Signer, Signer};
pub use verify::{verify, verify_bytes, Report};

/// Ledger errors. Messages carry no content (ids and positions only).
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum LedgerError {
    /// An entry was rejected.
    #[error("invalid entry at seq {seq}: {reason}")]
    Invalid {
        /// Position of the entry.
        seq: u64,
        /// Why.
        reason: String,
    },
    /// Signing or crypto initialisation failed.
    #[error("crypto failure")]
    Crypto,
}
