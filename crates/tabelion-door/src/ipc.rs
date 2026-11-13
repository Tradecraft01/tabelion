//! `tabelion.ipc.v1`: the local protocol between the daemon and its clients (door proxies, the
//! owner CLI, the desktop app of SPEC-07). Newline-delimited JSON over a Unix socket
//! (ADR-0011, SPEC-06b §4). Additive changes only; a new version is served alongside.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tabelion_core::{AgentId, GrantId, Label, Limits, MemoryId, Ops};

use crate::door::GrantRequest;

/// Protocol version spoken by this build.
pub const PROTOCOL: u32 = 1;

/// Socket file name inside the Tabelion home.
pub const SOCKET: &str = "door.sock";
/// Longest socket path the OS accepts (`sun_path` is 104 bytes on macOS, 108 on Linux, both
/// including the terminating NUL).
pub const MAX_SOCKET_PATH: usize = if cfg!(target_os = "macos") { 103 } else { 107 };

/// Where the daemon of `home` binds. Normally `<home>/door.sock`. When that path is too long
/// for a Unix socket (a deeply nested home), a short per-home path instead:
/// `$TMPDIR/tabelion-<16 hex of SHA-256(home)>/door.sock` (`/tmp` without `$TMPDIR`), and the
/// daemon leaves a `door.sock` symlink to it in the home. Clients don't recompute this (their
/// environment may differ, e.g. no `$TMPDIR`): they use [`connect_path`].
pub fn socket_path(home: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::ffi::OsStrExt;
    let direct = home.join(SOCKET);
    if direct.as_os_str().len() <= MAX_SOCKET_PATH {
        return direct;
    }
    let digest = libsodium_rs::crypto_hash::sha256::hash(home.as_os_str().as_bytes());
    let tag: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    let tmp = std::env::var_os("TMPDIR")
        .map(std::path::PathBuf::from)
        .filter(|t| {
            t.join(format!("tabelion-{tag}"))
                .join(SOCKET)
                .as_os_str()
                .len()
                <= MAX_SOCKET_PATH
        })
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp"));
    tmp.join(format!("tabelion-{tag}")).join(SOCKET)
}

/// Where clients connect: the target of the home's `door.sock` symlink when the daemon made
/// one (long home path, [`socket_path`]), else `<home>/door.sock`.
pub fn connect_path(home: &std::path::Path) -> std::path::PathBuf {
    let link = home.join(SOCKET);
    match std::fs::symlink_metadata(&link) {
        Ok(m) if m.file_type().is_symlink() => std::fs::read_link(&link).unwrap_or(link),
        _ => link,
    }
}

/// Lock file name inside the Tabelion home (held by the running daemon; holds its pid).
pub const LOCK: &str = "daemon.lock";

/// First line from a client.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// Protocol version.
    pub v: u32,
    /// Who connects.
    pub hello: Role,
}

/// Client roles.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case", deny_unknown_fields)]
pub enum Role {
    /// An MCP client's door proxy; after `welcome` the stream is MCP JSON-RPC.
    Door {
        /// `--agent` name.
        #[serde(default)]
        agent: Option<String>,
        /// `TABELION_AGENT_KEY`.
        #[serde(default)]
        key: Option<String>,
        /// Reconnecting after a daemon loss: tools of the calls the proxy answered with
        /// `daemon_restarted`, recorded by this daemon (ADR-0012 §5).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        resumed: Vec<String>,
    },
    /// The owner's CLI (or the app's short owner connections): request/response operations.
    Owner {
        /// Which client this is, recorded as the channel of the owner's entries (ADR-0018;
        /// additive, default `cli`). Self-declared: informational, not authentication.
        #[serde(default)]
        client: Option<OwnerClient>,
    },
    /// The desktop app (SPEC-07): `request` events and `decide`.
    App,
}

/// The client behind an owner connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnerClient {
    /// `tabelion` (the default).
    Cli,
    /// The desktop app.
    App,
}

/// First line from the daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerHello {
    /// Protocol version.
    pub v: u32,
    /// Accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub welcome: Option<Welcome>,
    /// Refused (the connection is closed after this line).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorBody>,
}

/// Accepted connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    /// Daemon build version.
    pub daemon: String,
    /// Daemon pid.
    pub pid: u32,
}

/// An error.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    /// Stable code: `unsupported_version, bad_hello, not_allowed, invalid, not_found,
    /// unsupported, internal`.
    pub code: String,
    /// Human-readable, one line, never content.
    pub message: String,
}

/// A request line (owner and app roles).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Call {
    /// Correlation id, echoed in the reply.
    pub id: u64,
    /// The operation.
    #[serde(flatten)]
    pub op: OpCall,
}

/// Operations. Owner: all. App: `pending`, `decide`, `status`, `lock`, `unlock`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum OpCall {
    /// Add an accepted memory.
    Remember {
        /// Text.
        content: String,
        /// Labels.
        labels: Vec<Label>,
    },
    /// Forget a memory.
    Forget {
        /// Memory.
        memory_id: MemoryId,
    },
    /// Issue a grant.
    Grant {
        /// Agent.
        agent_id: AgentId,
        /// Labels.
        labels: Vec<Label>,
        /// Operations.
        ops: Ops,
        /// Seconds.
        ttl_secs: u64,
        /// Limits.
        #[serde(default)]
        limits: Limits,
    },
    /// Revoke a grant.
    Revoke {
        /// Grant.
        grant_id: GrantId,
    },
    /// Approve a pending request (owner shorthand for `decide` + `allow`).
    Approve {
        /// Request.
        request_id: uuid::Uuid,
        /// Shorter TTL.
        #[serde(default)]
        ttl_secs: Option<u64>,
        /// Narrower labels.
        #[serde(default)]
        labels: Option<Vec<Label>>,
    },
    /// Deny a pending request.
    Deny {
        /// Request.
        request_id: uuid::Uuid,
    },
    /// Decide a pending request (app, SPEC-07).
    Decide {
        /// Request.
        request_id: uuid::Uuid,
        /// Decision.
        decision: DecisionMsg,
    },
    /// Propose imported candidates (SPEC-05), at most 1000 per call.
    Import {
        /// Candidates.
        items: Vec<crate::owner::ImportItem>,
    },
    /// Accept a proposed memory, optionally with other labels.
    Accept {
        /// Memory.
        memory_id: MemoryId,
        /// Labels to accept it with.
        #[serde(default)]
        labels: Option<Vec<Label>>,
    },
    /// Reject a proposed memory (`MemoryRejected`; its text is fingerprinted for imports).
    Reject {
        /// Memory.
        memory_id: MemoryId,
    },
    /// Forget every rejected-text fingerprint.
    ClearRejected,
    /// Stored attribution decisions for these import origins (SPEC-05b review), ≤ 1000.
    AttributionGet {
        /// Origins (conversation ids, `memories/<id>`).
        origins: Vec<String>,
    },
    /// Save attribution decisions, ≤ 1000.
    AttributionSet {
        /// Decisions.
        decisions: Vec<AttributionMsg>,
    },
    /// Forget every attribution decision.
    ClearAttribution,
    /// The owner's stored names (SPEC-09 §7).
    OwnerNamesGet,
    /// Replace the owner's stored names (≤ 8, each ≤ 64 characters; empty deletes them).
    OwnerNamesSet {
        /// Names ("Iker", "Iker Pascual").
        names: Vec<String>,
    },
    /// Give an accepted memory other labels: it is forgotten (`reason: relabel`) and an
    /// accepted copy with `provenance.supersedes` takes its place (SPEC-07, ADR-0013 lineage).
    Relabel {
        /// Memory.
        memory_id: MemoryId,
        /// New labels (at least one).
        labels: Vec<Label>,
    },
    /// Replace the redaction policy's flagged strings (`PolicySet "redaction"`, SPEC-07).
    SetRedaction {
        /// Strings replaced in every served memory unless a grant carries `pii`.
        flagged: Vec<String>,
        /// Labels whose emails and phone numbers are shown (ADR-0020; additive). Absent:
        /// unchanged. Protected labels are refused.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shown_in: Option<Vec<Label>>,
    },
    /// Lock: every door call is refused with `locked` until `unlock` (ADR-0014).
    Lock,
    /// Unlock.
    Unlock,
    /// Requests waiting for the owner.
    Pending,
    /// Make every ledger entry enqueued so far durable.
    Flush,
    /// Daemon status.
    Status,
    /// Flush and exit.
    Shutdown,
}

/// A reply line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    /// Echoed id.
    pub id: u64,
    /// Result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<Value>,
    /// Failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub err: Option<ErrorBody>,
}

/// A pushed event (app role).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// A grant request is waiting for the owner.
    Request {
        /// The request.
        request: RequestMsg,
    },
    /// A request was decided (by any owner channel): its prompt can close.
    Decided {
        /// The request.
        request_id: uuid::Uuid,
        /// True if a grant was issued.
        approved: bool,
    },
    /// The door was locked or unlocked (ADR-0014).
    Lock {
        /// Now locked?
        locked: bool,
    },
}

/// A grant request as shown to the owner (SPEC-07 prompt).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestMsg {
    /// Id.
    pub request_id: uuid::Uuid,
    /// Agent name (identified agents only are ever shown).
    pub agent: String,
    /// Labels.
    pub labels: Vec<Label>,
    /// Operations.
    pub ops: Ops,
    /// Seconds.
    pub ttl_secs: u64,
    /// Limits.
    pub limits: Limits,
    /// Agent-supplied reason (untrusted text).
    #[serde(default)]
    pub reason: Option<String>,
    /// Unix ms.
    pub at: i64,
    /// Emails and phone numbers in what this grant would show are hidden (ADR-0020); the
    /// prompt says so. Additive.
    #[serde(default)]
    pub contacts_hidden: bool,
}

impl From<&GrantRequest> for RequestMsg {
    fn from(r: &GrantRequest) -> Self {
        Self {
            request_id: r.request_id,
            agent: r.agent_name.clone().unwrap_or_default(),
            labels: r.labels.clone(),
            ops: r.ops,
            ttl_secs: r.ttl_secs,
            limits: r.limits,
            reason: r.reason.clone(),
            at: r.at,
            contacts_hidden: false,
        }
    }
}

/// The owner's answer to a request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionMsg {
    /// Allow, optionally for less time and fewer labels than asked.
    Allow {
        /// Shorter TTL.
        #[serde(default)]
        ttl_secs: Option<u64>,
        /// Non-empty subset of the requested labels.
        #[serde(default)]
        labels: Option<Vec<Label>>,
    },
    /// Allow for the requesting client's connection only: a session grant ending on
    /// disconnect or after `min(requested, 3600 s)` (ADR-0012), optionally for a narrower
    /// subset of the requested labels (SPEC-07 review; additive, omitted when absent).
    AllowOnce {
        /// Non-empty subset of the requested labels.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        labels: Option<Vec<Label>>,
    },
    /// Refuse.
    Deny,
}

/// One attribution decision on the wire: `{origin, tag: me|other|roleplay, name?}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttributionMsg {
    /// Origin.
    pub origin: String,
    /// Decision.
    pub tag: crate::attribution::AttributionTag,
    /// For `other`: the name given (may be empty).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn long_homes_get_a_short_stable_socket_path() {
        let short = std::path::Path::new("/Users/me/.tabelion");
        assert_eq!(socket_path(short), short.join(SOCKET));
        let long =
            std::path::PathBuf::from(format!("/Users/me/{}/.tabelion", "nested/".repeat(20)));
        let p = socket_path(&long);
        assert!(p.as_os_str().len() <= MAX_SOCKET_PATH, "{p:?}");
        assert_eq!(p, socket_path(&long), "stable");
        assert_ne!(p, socket_path(&long.join("other")), "per home");
        assert!(p.ends_with(SOCKET));
    }

    #[test]
    fn wire_format_is_stable() {
        let h: Hello = serde_json::from_value(
            json!({"v": 1, "hello": {"role": "door", "agent": "cursor", "key": "k"}}),
        )
        .expect("hello");
        assert_eq!(
            h.hello,
            Role::Door {
                agent: Some("cursor".into()),
                key: Some("k".into()),
                resumed: vec![],
            }
        );
        let h: Hello =
            serde_json::from_value(json!({"v": 1, "hello": {"role": "owner"}})).expect("owner");
        assert_eq!(h.hello, Role::Owner { client: None });
        let h: Hello =
            serde_json::from_value(json!({"v": 1, "hello": {"role": "owner", "client": "app"}}))
                .expect("owner app");
        assert_eq!(
            h.hello,
            Role::Owner {
                client: Some(OwnerClient::App)
            }
        );
        assert!(
            serde_json::from_value::<Hello>(json!({"v": 1, "hello": {"role": "root"}})).is_err()
        );

        let rid = uuid::Uuid::nil();
        let c: Call = serde_json::from_value(
            json!({"id": 1, "op": "approve", "request_id": rid, "ttl_secs": 600}),
        )
        .expect("approve");
        assert_eq!(
            c.op,
            OpCall::Approve {
                request_id: rid,
                ttl_secs: Some(600),
                labels: None
            }
        );
        for (d, want) in [
            (json!("deny"), DecisionMsg::Deny),
            (
                json!({"allow_once": {}}),
                DecisionMsg::AllowOnce { labels: None },
            ),
            (
                json!({"allow_once": {"labels": ["food"]}}),
                DecisionMsg::AllowOnce {
                    labels: Some(vec![Label::new("food").expect("l")]),
                },
            ),
            (
                json!({"allow": {"ttl_secs": 60, "labels": ["food"]}}),
                DecisionMsg::Allow {
                    ttl_secs: Some(60),
                    labels: Some(vec![Label::new("food").expect("l")]),
                },
            ),
        ] {
            let c: Call = serde_json::from_value(
                json!({"id": 2, "op": "decide", "request_id": rid, "decision": d}),
            )
            .expect("decide");
            assert_eq!(
                c.op,
                OpCall::Decide {
                    request_id: rid,
                    decision: want.clone()
                }
            );
            assert_eq!(
                serde_json::to_value(&want).expect("ser"),
                serde_json::to_value(match &c.op {
                    OpCall::Decide { decision, .. } => decision,
                    _ => unreachable!(),
                })
                .expect("ser")
            );
        }
        assert!(serde_json::from_value::<Call>(json!({"id": 3, "op": "drop_tables"})).is_err());
        let e = serde_json::to_value(Event::Request {
            request: RequestMsg {
                request_id: rid,
                agent: "cursor".into(),
                labels: vec![],
                ops: Ops::default(),
                ttl_secs: 60,
                limits: Limits::default(),
                reason: None,
                at: 0,
                contacts_hidden: true,
            },
        })
        .expect("event");
        assert_eq!(e["event"], "request");
        assert_eq!(e["request"]["agent"], "cursor");
    }
}
