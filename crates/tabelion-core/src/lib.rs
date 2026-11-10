//! tabelion-core — see docs/ARCHITECTURE.md and docs/NEVER-BREAK.md
//!
//! SPEC-01: encrypted, append-only event log per space; projections (spaces, members, memories,
//! grants) rebuilt by replay; `Store` trait with a SQLCipher backend and a Postgres stub;
//! personal space on `init()`; Markdown export.
//!
//! SPEC-02: key hierarchy (`keys`): master → space → object keys, member wrapping, recovery
//! codes, rotation, device signing key, crypto-shredding on forget.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used)]
#![warn(missing_docs)]

pub mod envelope;
pub mod error;
pub mod event;
pub mod export;
pub mod ids;
pub mod import;
pub mod keys;
pub mod model;
pub mod projection;
pub mod store;
pub mod vault;
pub mod vocabulary;

pub use envelope::Encrypted;
pub use error::{CoreError, CryptoError, ProjectionError, Result};
pub use event::{
    Event, EventKind, EventPayload, MemoryBodyRef, Migrations, CURRENT_SCHEMA_VERSION,
};
pub use ids::{AgentId, GrantId, MemberId, MemoryId, SpaceId};
pub use keys::{
    DbKey, DecryptOnlyKey, DeviceSigningKey, KeyFile, KeyProvider, KeyResolver, KeyRing, MasterKey,
    MemberKeyPair, MemoryBody, RecoveryCode, SealingKey, Setup, SpaceKey,
};
pub use model::{
    ForgetReason, GrantScope, Label, Licence, Limits, MemoryType, Ops, Provenance, Role, SpaceKind,
    SESSION_MAX_TTL_SECS,
};
pub use projection::{ForgetProposal, Grant, Member, Memory, MemoryStatus, Space, SpaceState};
pub use store::{
    AtomicStore, KeyCustody, KeyStore, KvOp, PostgresStore, Snapshot, SqliteStore, Store,
    StoreError,
};
pub use vault::{NewGrant, NewMemory, Vault};
