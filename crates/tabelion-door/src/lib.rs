//! tabelion-door — the door: a local MCP server (`tabelion.v1`) with grants, scopes, limits,
//! redaction and default deny; every call is recorded in the signed ledger.
//! See docs/ARCHITECTURE.md §4–5, docs/NEVER-BREAK.md §3 and §5, docs/specs/SPEC-04-door.md.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used)]
#![warn(missing_docs)]

pub mod attribution;
pub mod clock;
pub mod config;
pub mod corrections;
pub mod daemon;
pub mod door;
pub mod error;
pub mod ipc;
pub mod ledger;
pub mod mcp;
pub mod owner;
pub mod owner_names;
pub mod pack;
pub mod policy;
pub mod presence;
pub mod redact;
pub mod requests;
pub mod schema;
pub mod writeback;

pub use attribution::{Attribution, AttributionTag, NS_ATTRIBUTION};
pub use clock::{Clock, ManualClock, SystemClock};
pub use config::{AgentEntry, DoorConfig, Identity};
pub use daemon::{AppNotifier, DaemonOptions, Stopped};
pub use door::{
    Approver, Decision, DeferToOwner, Door, DoorOptions, GrantRequest, JsonObject, RequestOutcome,
    ToolResponse, DEFAULT_APPROVAL_WAIT_SECS,
};
pub use error::DoorError;
pub use ledger::{load_chain, DoorLedger, LedgerHead, NS_LEDGER};
pub use mcp::{serve_stdio, to_mcp_result, DoorServer};
pub use owner::{ImportItem, ImportOutcome, OwnerGrant};
pub use policy::DenyReason;
pub use requests::{Channel, DecidedRequest, OwnerDecision, NS_REQUESTS};
