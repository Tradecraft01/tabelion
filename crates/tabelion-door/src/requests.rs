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
use tabelion_core::{
    AtomicStore, Encrypted, GrantId, GrantScope, KeyStore, KvOp, Label, NewGrant, SpaceId, Store,
    Vault, SESSION_MAX_TTL_SECS,
};

use crate::door::GrantRequest;
use crate::DoorError;

/// KeyStore namespace of persisted grant requests.
pub const NS_REQUESTS: &str = "requests";

/// TTL of an "Always for this app" grant (ADR-0024 §3): ten years, like the save grant
/// (a grant without expiry would be an event-schema change).
pub const ALWAYS_TTL_SECS: u64 = 10 * 365 * 86_400;

/// Most pending requests one agent may have stored; more are refused with `rate_limited`.
pub const MAX_PENDING_PER_AGENT: usize = 32;

/// A general label: canonical and not protected (work, projects, preferences, food, travel,
/// contact). Only these may be granted "Always" from the prompt (ADR-0024 §3).
pub fn is_general(label: &str) -> bool {
    tabelion_core::vocabulary::is_canonical(label)
        && !tabelion_core::vocabulary::is_protected(label)
}

fn pending_key(id: &uuid::Uuid) -> String {
    format!("pending/{id}")
}

fn decided_key(id: &uuid::Uuid) -> String {
    format!("decided/{id}")
}

/// What the owner decides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnerDecision {
    /// Issue the grant. `ttl_secs` may shorten (never lengthen) the requested TTL; `labels`
    /// may narrow (never widen) the requested labels.
    Approve {
        /// Shorter TTL than requested, if any.
        ttl_secs: Option<u64>,
        /// Non-empty subset of the requested labels, if any.
        labels: Option<Vec<Label>>,
    },
    /// "Allow once": a session grant bound to the requesting connection (ADR-0012), for
    /// `min(requested TTL, 3600 s)`. The caller checks that connection is still open.
    /// `labels` may narrow (never widen) the requested labels; the grant carries them.
    Once {
        /// Non-empty subset of the requested labels, if any.
        labels: Option<Vec<Label>>,
    },
    /// "Always for this app" (ADR-0024 §3): a standing grant for [`ALWAYS_TTL_SECS`], longer
    /// than the agent asked. Only when every granted label is general (canonical, not
    /// protected). `labels` may narrow (never widen) the requested labels.
    Always {
        /// Non-empty subset of the requested labels, if any.
        labels: Option<Vec<Label>>,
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
    /// Labels granted (may be narrower than requested).
    #[serde(default)]
    pub labels: Option<Vec<Label>>,
    /// Scope of the grant issued (standing unless "allow once").
    #[serde(default)]
    pub scope: GrantScope,
    /// When decided (unix ms).
    pub decided_at: i64,
    /// Where it was decided (SPEC-07.1; absent in records decided before).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<Channel>,
    /// "Always for this app" (ADR-0024 §3; absent before).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub always: bool,
    /// Nothing was left to approve: the owner said the facts behind it are not sensitive and
    /// the agent already holds their labels (SPEC-09 §8b.5, ADR-0026). No grant was issued;
    /// the waiting call completes within the agent's own grants.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resolved: bool,
}

/// Where a decision was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    /// The desktop app (its `app` connection).
    App,
    /// An owner connection: the CLI.
    Cli,
    /// Tabelion itself (no person decided).
    System,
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

/// Has `r` run past its own TTL at `now` (SPEC-07.2 §4)?
pub fn expired(r: &GrantRequest, now: i64) -> bool {
    r.at.saturating_add((r.ttl_secs as i64).saturating_mul(1000)) <= now
}

/// Requests still waiting at `now` (expired ones are left out), oldest first.
pub async fn pending_live<S: Store + KeyStore>(
    vault: &Vault<S>,
    space: &SpaceId,
    now: i64,
) -> Result<Vec<GrantRequest>, DoorError> {
    let mut v = pending(vault, space).await?;
    v.retain(|r| !expired(r, now));
    Ok(v)
}

/// Remove pending requests (superseded or expired) in one KeyStore batch.
pub async fn withdraw<S>(vault: &Vault<S>, ids: &[uuid::Uuid]) -> Result<(), DoorError>
where
    S: Store + KeyStore + Clone,
{
    if ids.is_empty() {
        return Ok(());
    }
    let ops = ids
        .iter()
        .map(|id| KvOp::Delete {
            ns: NS_REQUESTS.into(),
            key: pending_key(id),
        })
        .collect();
    let mut store = vault.store().clone();
    store.kv_batch(ops).await?;
    Ok(())
}

/// Close a pending request with nothing left to approve (ADR-0026): decided, `resolved`, no
/// grant. The waiting call then runs again within the agent's own grants.
pub async fn resolve<S>(
    vault: &Vault<S>,
    space: &SpaceId,
    request: GrantRequest,
    now: i64,
    channel: Channel,
) -> Result<DecidedRequest, DoorError>
where
    S: Store + KeyStore + Clone,
{
    let id = request.request_id;
    let dkey = decided_key(&id);
    let out = DecidedRequest {
        approved: true,
        grant_id: None,
        ttl_secs: None,
        labels: Some(Vec::new()),
        scope: GrantScope::Standing,
        decided_at: now,
        channel: Some(channel),
        always: false,
        resolved: true,
        request,
    };
    let value = seal(vault, space, &dkey, &out)?;
    vault
        .store()
        .clone()
        .kv_batch(vec![
            KvOp::Delete {
                ns: NS_REQUESTS.into(),
                key: pending_key(&id),
            },
            KvOp::Put {
                ns: NS_REQUESTS.into(),
                key: dkey,
                value,
            },
        ])
        .await?;
    Ok(out)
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

/// Decide a pending request as the owner. Approval appends `GrantIssued` and moves the request
/// from pending to decided in **one** transaction ([`AtomicStore`], ADR-0011 §7); denial moves
/// it in one KeyStore batch. Errors with [`DoorError::Config`] for an unknown request, a TTL
/// longer than requested or labels outside the request.
pub async fn decide<S>(
    vault: &mut Vault<S>,
    space: &SpaceId,
    request_id: uuid::Uuid,
    decision: OwnerDecision,
    now: i64,
    channel: Channel,
) -> Result<DecidedRequest, DoorError>
where
    S: AtomicStore + Clone,
{
    let pkey = pending_key(&request_id);
    let raw = vault
        .store()
        .kv_get(NS_REQUESTS, &pkey)
        .await?
        .ok_or_else(|| DoorError::Config(format!("no pending request {request_id}")))?;
    let request: GrantRequest = open(vault, space, &pkey, &raw)?;
    if expired(&request, now) {
        return Err(DoorError::Config(format!(
            "request {request_id} has expired (it lasted its own TTL); the agent can ask again"
        )));
    }
    let agent_id = request
        .agent_id
        .ok_or_else(|| DoorError::Config("request has no agent".into()))?;
    let dkey = decided_key(&request_id);
    let move_ops = |value: Vec<u8>| {
        vec![
            KvOp::Delete {
                ns: NS_REQUESTS.into(),
                key: pkey.clone(),
            },
            KvOp::Put {
                ns: NS_REQUESTS.into(),
                key: dkey.clone(),
                value,
            },
        ]
    };
    match decision {
        OwnerDecision::Deny => {
            let out = DecidedRequest {
                approved: false,
                request,
                grant_id: None,
                ttl_secs: None,
                labels: None,
                scope: GrantScope::Standing,
                decided_at: now,
                channel: Some(channel),
                always: false,
                resolved: false,
            };
            let value = seal(vault, space, &dkey, &out)?;
            vault.store().clone().kv_batch(move_ops(value)).await?;
            tracing::info!(approved = false, "grant request decided");
            Ok(out)
        }
        OwnerDecision::Once { .. } if request.session.is_none() => Err(DoorError::Config(
            "this request did not come over a live connection; allow it for a time instead".into(),
        )),
        OwnerDecision::Once { .. }
        | OwnerDecision::Approve { .. }
        | OwnerDecision::Always { .. } => {
            let always = matches!(decision, OwnerDecision::Always { .. });
            let (ttl_secs, labels, scope) = match decision {
                OwnerDecision::Approve { ttl_secs, labels } => {
                    (ttl_secs, labels, GrantScope::Standing)
                }
                OwnerDecision::Once { labels } => (
                    Some(request.ttl_secs.min(SESSION_MAX_TTL_SECS)),
                    labels,
                    GrantScope::Session,
                ),
                OwnerDecision::Always { labels } => (None, labels, GrantScope::Standing),
                OwnerDecision::Deny => unreachable!("handled above"),
            };
            let ttl = match ttl_secs {
                _ if always => ALWAYS_TTL_SECS,
                Some(t) if t == 0 || t > request.ttl_secs => {
                    return Err(DoorError::Config(format!(
                        "--ttl must be between 1 and the requested {} seconds",
                        request.ttl_secs
                    )))
                }
                Some(t) => t,
                None => request.ttl_secs,
            };
            let labels = match labels {
                Some(mut l) => {
                    l.sort();
                    l.dedup();
                    if l.is_empty() || !l.iter().all(|x| request.labels.contains(x)) {
                        return Err(DoorError::Config(
                            "labels must be a non-empty subset of the requested labels".into(),
                        ));
                    }
                    l
                }
                None => request.labels.clone(),
            };
            if always && !labels.iter().all(|l| is_general(l.as_str())) {
                return Err(DoorError::Config(
                    "\"Always\" is only for general labels; protected labels are asked each time"
                        .into(),
                ));
            }
            let gid = GrantId::new();
            let out = DecidedRequest {
                approved: true,
                grant_id: Some(gid),
                ttl_secs: Some(ttl),
                labels: Some(labels.clone()),
                scope,
                decided_at: now,
                channel: Some(channel),
                always,
                resolved: false,
                request,
            };
            let value = seal(vault, space, &dkey, &out)?;
            let owner = vault.owner();
            vault
                .issue_grant_with(
                    space,
                    gid,
                    NewGrant {
                        agent_id,
                        labels,
                        ops: out.request.ops,
                        ttl_secs: ttl,
                        limits: out.request.limits,
                        issued_by: owner,
                    },
                    scope,
                    move_ops(value),
                )
                .await?;
            tracing::info!(approved = true, "grant request decided");
            Ok(out)
        }
    }
}
