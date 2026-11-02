//! tabelion-core — see docs/ARCHITECTURE.md and docs/NEVER-BREAK.md
//!
//! SPEC-01: encrypted, append-only event log per space; projections (spaces, members, memories,
//! grants) rebuilt by replay; `Store` trait with a SQLCipher backend and a Postgres stub;
//! personal space on `init()`; Markdown export.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used)]
#![warn(missing_docs)]

pub mod envelope;
pub mod error;
pub mod event;
pub mod export;
pub mod ids;
pub mod key;
pub mod model;
pub mod projection;
pub mod store;
pub mod vault;

pub use envelope::Encrypted;
pub use error::{CoreError, CryptoError, ProjectionError, Result};
pub use event::{Event, EventKind, EventPayload, Migrations, CURRENT_SCHEMA_VERSION};
pub use ids::{AgentId, GrantId, MemberId, MemoryId, SpaceId};
pub use key::{DbKey, PayloadKey, VaultKey};
pub use model::{Label, Licence, Limits, MemoryType, Ops, Provenance, Role, SpaceKind};
pub use projection::{Grant, Member, Memory, MemoryStatus, Space, SpaceState};
pub use store::{KeyCustody, PostgresStore, Snapshot, SqliteStore, Store, StoreError};
pub use vault::{NewGrant, NewMemory, Vault};
