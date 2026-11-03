//! Grant requests waiting for the owner, shared between processes.
//!
//! The door runs as a child of each MCP client, so a request it defers must outlive it and be
//! visible to the owner's CLI (and later the tray app, SPEC-07). Requests from *identified*
//! agents are kept in the KeyStore namespace [`NS_REQUESTS`]:
//!
//! - `pending/<request_id>`: the request, waiting;
//! - `decided/<request_id>`: the request plus the owner's decision.
//!
//! Values are envelopes sealed with [`Vault::seal_record`] (labels and the agent's reason are
//! content; KeyStore values stay ciphertext, ADR-0006), bound to their key so a record can't be
//! moved to another slot. No event type is added (ADR-0009 §11): an approval is the existing
//! `GrantIssued` event; a denial changes no domain state.

use serde::{Deserialize, Serialize};
use tabelion_core::{Encrypted, GrantId, KeyStore, KvOp, NewGrant, SpaceId, Store, Vault};

use crate::door::GrantRequest;
use crate::DoorError;

/// KeyStore namespace of persisted grant requests.
pub const NS_REQUESTS: &str = "requests";

/// Most pending requests one agent may have stored; more are refused with `rate_limited`.
pub const MAX_PENDING_PER_AGENT: usize = 32;

fn pending_key(id: &uuid::Uuid) -> String {
    format!("pending/{id}")
}

fn decided_key(id: &uuid::Uuid) -> String {
    format!("decided/{id}")
}

/// What the owner decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerDecision {
    /// Issue the grant; `ttl_secs` may shorten (never lengthen) the requested TTL.
    Approve {
        /// Shorter TTL than requested, if any.
        ttl_secs: Option<u64>,
    },
    /// Refuse.
    Deny,
}

/// A request with the owner's decision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecidedRequest {
    /// The request as the agent made it.
    pub request: GrantRequest,
    /// True if approved.
    pub approved: bool,
    /// Grant issued on approval.
    pub grant_id: Option<GrantId>,
    /// TTL granted (may be shorter than requested).
    pub ttl_secs: Option<u64>,
    /// When decided (unix ms).
    pub decided_at: i64,
}

fn seal<S: Store + KeyStore, T: Serialize>(
    vault: &Vault<S>,
    space: &SpaceId,
    key: &str,
    value: &T,
) -> Result<Vec<u8>, DoorError> {
    let pt = zeroize::Zeroizing::new(
        serde_json::to_vec(value).map_err(|_| DoorError::Corrupt("request record"))?,
    );
    let sealed = vault.seal_record(space, NS_REQUESTS, key, &pt)?;
    serde_json::to_vec(&sealed).map_err(|_| DoorError::Corrupt("request record"))
}

fn open<S: Store + KeyStore, T: for<'de> Deserialize<'de>>(
    vault: &Vault<S>,
    space: &SpaceId,
    key: &str,
    raw: &[u8],
) -> Result<T, DoorError> {
    let sealed: Encrypted =
        serde_json::from_slice(raw).map_err(|_| DoorError::Corrupt("request record"))?;
    let pt = vault.open_record(space, NS_REQUESTS, key, &sealed)?;
    serde_json::from_slice(&pt).map_err(|_| DoorError::Corrupt("request record"))
}

async fn list<S, T>(vault: &Vault<S>, space: &SpaceId, prefix: &str) -> Result<Vec<T>, DoorError>
where
    S: Store + KeyStore,
    T: for<'de> Deserialize<'de>,
{
    let mut out = Vec::new();
    for (key, raw) in vault.store().kv_list(NS_REQUESTS, prefix).await? {
        // Records of other spaces don't open under this space's key: skip them.
        match open(vault, space, &key, &raw) {
            Ok(r) => out.push(r),
            Err(DoorError::Core(_)) => {
                tracing::warn!(key = %key, "request record does not open under this space; skipped");
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

/// Persist a pending request from an identified agent. Refuses (`Ok(false)`) once the agent
/// already has [`MAX_PENDING_PER_AGENT`] pending.
pub async fn store_pending<S>(
    vault: &Vault<S>,
    space: &SpaceId,
    req: &GrantRequest,
) -> Result<bool, DoorError>
where
    S: Store + KeyStore + Clone,
{
    let waiting = pending(vault, space)
        .await?
        .iter()
        .filter(|r| r.agent_id == req.agent_id)
        .count();
    if waiting >= MAX_PENDING_PER_AGENT {
        return Ok(false);
    }
    let key = pending_key(&req.request_id);
    let value = seal(vault, space, &key, req)?;
    let mut store = vault.store().clone();
    store.kv_put(NS_REQUESTS, &key, &value).await?;
    Ok(true)
}

/// Requests waiting for the owner, oldest first.
pub async fn pending<S: Store + KeyStore>(
    vault: &Vault<S>,
    space: &SpaceId,
) -> Result<Vec<GrantRequest>, DoorError> {
    let mut v: Vec<GrantRequest> = list(vault, space, "pending/").await?;
    v.sort_by_key(|r| r.at);
    Ok(v)
}

/// Decided requests, most recent first.
pub async fn decided<S: Store + KeyStore>(
    vault: &Vault<S>,
    space: &SpaceId,
) -> Result<Vec<DecidedRequest>, DoorError> {
    let mut v: Vec<DecidedRequest> = list(vault, space, "decided/").await?;
    v.sort_by_key(|r| std::cmp::Reverse(r.decided_at));
    Ok(v)
}

/// Decide a pending request as the owner. Approval issues a `GrantIssued` event for the
/// requesting agent; the request then moves from pending to decided (one transaction).
/// Errors with [`DoorError::Config`] for an unknown request or a TTL longer than requested.
pub async fn decide<S>(
    vault: &mut Vault<S>,
    space: &SpaceId,
    request_id: uuid::Uuid,
    decision: OwnerDecision,
    now: i64,
) -> Result<DecidedRequest, DoorError>
where
    S: Store + KeyStore + Clone,
{
    let pkey = pending_key(&request_id);
    let raw = vault
        .store()
        .kv_get(NS_REQUESTS, &pkey)
        .await?
        .ok_or_else(|| DoorError::Config(format!("no pending request {request_id}")))?;
    let request: GrantRequest = open(vault, space, &pkey, &raw)?;
    let agent_id = request
        .agent_id
        .ok_or_else(|| DoorError::Config("request has no agent".into()))?;
    let (grant_id, ttl_secs) = match decision {
        OwnerDecision::Deny => (None, None),
        OwnerDecision::Approve { ttl_secs } => {
            let ttl = match ttl_secs {
                Some(t) if t == 0 || t > request.ttl_secs => {
                    return Err(DoorError::Config(format!(
                        "--ttl must be between 1 and the requested {} seconds",
                        request.ttl_secs
                    )))
                }
                Some(t) => t,
                None => request.ttl_secs,
            };
            let owner = vault.owner();
            let gid = vault
                .issue_grant(
                    space,
                    NewGrant {
                        agent_id,
                        labels: request.labels.clone(),
                        ops: request.ops,
                        ttl_secs: ttl,
                        limits: request.limits,
                        issued_by: owner,
                    },
                )
                .await?;
            (Some(gid), Some(ttl))
        }
    };
    let out = DecidedRequest {
        approved: grant_id.is_some(),
        request,
        grant_id,
        ttl_secs,
        decided_at: now,
    };
    let dkey = decided_key(&request_id);
    let value = seal(vault, space, &dkey, &out)?;
    // `Vault` lends the store immutably; a clone shares the connection (as the ledger writer's).
    let mut store = vault.store().clone();
    store
        .kv_batch(vec![
            KvOp::Delete {
                ns: NS_REQUESTS.into(),
                key: pkey,
            },
            KvOp::Put {
                ns: NS_REQUESTS.into(),
                key: dkey,
                value,
            },
        ])
        .await?;
    tracing::info!(approved = out.approved, "grant request decided");
    Ok(out)
}
