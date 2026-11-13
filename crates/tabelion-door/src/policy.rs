//! Policy engine (SPEC-04 §4): identity → live grants → op → label scope → limits.
//! Default deny: anything not explicitly granted is refused.
//!
//! Scope rule (conservative reading, see SPEC-04-REPORT): a memory is visible through a grant
//! only if it has at least one label and *every* label it carries is in that grant. A memory
//! labelled `{health, food}` is invisible to a `{food}` grant.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use tabelion_core::projection::GrantStatus;
use tabelion_core::{AgentId, Grant, GrantId, Label, Memory, MemoryStatus, SpaceState};

/// Operation class a tool needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OpKind {
    /// Read memories.
    Read,
    /// Propose / forget memories.
    Write,
    /// Declare actions.
    Act,
}

/// Why a call was refused. The code is returned to the agent and its hash is recorded in the
/// ledger; it never reveals whether an out-of-scope object exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DenyReason {
    /// Caller not identified (only `request_grant` allowed).
    UnknownAgent,
    /// No live grant for this agent.
    NoGrant,
    /// Live grants exist but none permits this operation.
    OpNotGranted,
    /// Requested labels are outside every applicable grant.
    LabelNotGranted,
    /// Referenced object is absent or outside scope (indistinguishable on purpose).
    NotInScope,
    /// Per-minute rate exhausted on every applicable grant.
    RateLimited,
    /// Call count exhausted on every applicable grant.
    CountExhausted,
    /// Arguments do not match the tool schema.
    InvalidArguments,
    /// No such tool in `tabelion.v1`.
    UnknownTool,
    /// The owner locked Tabelion (ADR-0014); nothing is served until unlocked.
    Locked,
    /// The grant that would have allowed this has expired (ADR-0017): no live grant at all,
    /// or the requested labels are only in expired grants.
    GrantExpired,
    /// The owner was asked and hasn't decided within the wait (ADR-0019); the request stays
    /// pending.
    OwnerAway,
    /// The owner was asked and said no (ADR-0019).
    OwnerDenied,
    /// A label outside the canonical vocabulary (ADR-0019); the hint lists the vocabulary.
    UnknownLabel,
    /// `remember` content Tabelion will not store (ADR-0023); the hint gives the cause.
    SaveRefused,
}

impl DenyReason {
    /// Stable code (part of the door contract).
    pub fn code(self) -> &'static str {
        match self {
            DenyReason::UnknownAgent => "unknown_agent",
            DenyReason::NoGrant => "no_grant",
            DenyReason::OpNotGranted => "op_not_granted",
            DenyReason::LabelNotGranted => "label_not_granted",
            DenyReason::NotInScope => "not_in_scope",
            DenyReason::RateLimited => "rate_limited",
            DenyReason::CountExhausted => "count_exhausted",
            DenyReason::InvalidArguments => "invalid_arguments",
            DenyReason::UnknownTool => "unknown_tool",
            DenyReason::Locked => "locked",
            DenyReason::GrantExpired => "grant_expired",
            DenyReason::OwnerAway => "owner_away",
            DenyReason::OwnerDenied => "owner_denied",
            DenyReason::UnknownLabel => "unknown_label",
            DenyReason::SaveRefused => "save_refused",
        }
    }
}

/// Refusal codes that asking the owner can fix: their body carries [`REQUEST_HINT`] (ADR-0017).
pub fn hint_for(code: &str) -> Option<&'static str> {
    if code == "owner_away" {
        return Some(OWNER_AWAY_HINT);
    }
    matches!(
        code,
        "unknown_agent"
            | "no_grant"
            | "op_not_granted"
            | "label_not_granted"
            | "grant_expired"
            | "count_exhausted"
    )
    .then_some(REQUEST_HINT)
}

/// Every refusal reason the door records (`tabelion.v1/refused/{tool}/{reason}`).
pub const REASONS: &[&str] = &[
    "unknown_agent",
    "no_grant",
    "op_not_granted",
    "label_not_granted",
    "not_in_scope",
    "rate_limited",
    "count_exhausted",
    "invalid_arguments",
    "unknown_tool",
    "locked",
    "grant_expired",
    "owner_away",
    "owner_denied",
    "unknown_label",
    "save_refused",
    "internal_error",
    "ledger_unavailable",
    "daemon_restarted",
];

/// The tool names a refusal entry may carry (`unknown` for a name outside the contract).
pub const REFUSED_TOOLS: &[&str] = &[
    "search_context",
    "get_context_pack",
    "remember",
    "forget",
    "log_action",
    "request_grant",
    "unknown",
];

/// The content hash of a refusal entry (`SHA-256("tabelion.v1/refused/{tool}/{reason}")`).
pub fn refusal_hash(tool: &str, reason: &str) -> [u8; 32] {
    libsodium_rs::crypto_hash::sha256::hash(
        format!("tabelion.v1/refused/{tool}/{reason}").as_bytes(),
    )
}

/// The tool and reason of an `access_denied` ledger entry, from its content hash (the record
/// keeps only the hash; SPEC-09 §13 shows the reason in words). `None` if it matches none.
pub fn refusal_of(content_hash: &[u8; 32]) -> Option<(&'static str, &'static str)> {
    static TABLE: std::sync::OnceLock<HashMap<[u8; 32], (&'static str, &'static str)>> =
        std::sync::OnceLock::new();
    TABLE
        .get_or_init(|| {
            let mut m = HashMap::new();
            for t in REFUSED_TOOLS {
                for r in REASONS {
                    m.insert(refusal_hash(t, r), (*t, *r));
                }
            }
            m
        })
        .get(content_hash)
        .copied()
}

/// The hint when the owner hasn't decided within the wait (ADR-0019; worded by ADR-0025).
pub const OWNER_AWAY_HINT: &str = "The owner has not answered yet. Tell them to approve it \
in Tabelion, then ask again. Do not call request_grant for this and do not look for this fact in \
other sources.";

/// The fixed hint on refusals a grant would fix. Never data.
pub const REQUEST_HINT: &str = "Call request_grant now with the labels and operations you need; \
you don't need to ask the user first. The owner approves or denies on their device.";

/// Grants of `agent` that are still active but expired at `now`.
fn expired(state: &SpaceState, agent: AgentId, now: i64) -> impl Iterator<Item = &Grant> {
    state.grants.values().filter(move |g| {
        g.agent_id == agent && g.status == GrantStatus::Active && now >= g.expires_at
    })
}

/// Would an expired grant of `agent` (permitting `op`) have covered any of `labels`? Then a
/// label refusal is reported as [`DenyReason::GrantExpired`].
pub fn expired_covers(
    state: &SpaceState,
    agent: AgentId,
    op: OpKind,
    labels: &[Label],
    now: i64,
) -> bool {
    expired(state, agent, now)
        .any(|g| permits(g, op) && labels.iter().any(|l| g.labels.contains(l)))
}

/// Does `g` permit `op`?
pub fn permits(g: &Grant, op: OpKind) -> bool {
    match op {
        OpKind::Read => g.ops.read,
        OpKind::Write => g.ops.write,
        OpKind::Act => g.ops.act,
    }
}

/// Is a memory with `labels` inside grant `g`? (Non-empty and every label granted.)
pub fn covers(g: &Grant, labels: &[Label]) -> bool {
    !labels.is_empty() && labels.iter().all(|l| g.labels.contains(l))
}

/// Grants (among `grants`) through which `m` is visible: accepted, not forgotten, covered.
pub fn visible_through<'g>(m: &Memory, grants: &[&'g Grant]) -> Vec<&'g Grant> {
    if m.status != MemoryStatus::Accepted {
        return Vec::new();
    }
    grants
        .iter()
        .copied()
        .filter(|g| covers(g, &m.labels))
        .collect()
}

/// True iff some grant covering `m` carries the `pii` label (redaction off for `m`).
pub fn pii_allowed(through: &[&Grant]) -> bool {
    through.iter().any(|g| {
        g.labels
            .iter()
            .any(|l| l.as_str() == crate::redact::PII_LABEL)
    })
}

#[derive(Debug, Default)]
struct Usage {
    count: u64,
    recent: VecDeque<i64>,
}

/// Per-grant limit accounting. Counts persist through the ledger writer (restored on open);
/// the per-minute window is in memory.
#[derive(Debug, Default)]
pub struct Limiter {
    usage: Mutex<HashMap<GrantId, Usage>>,
}

const MINUTE_MS: i64 = 60_000;

impl Limiter {
    /// Restore persisted counts.
    pub fn with_counts(counts: HashMap<GrantId, u64>) -> Self {
        Self {
            usage: Mutex::new(
                counts
                    .into_iter()
                    .map(|(g, count)| {
                        (
                            g,
                            Usage {
                                count,
                                recent: VecDeque::new(),
                            },
                        )
                    })
                    .collect(),
            ),
        }
    }

    fn check(u: Option<&Usage>, g: &Grant, now: i64) -> Result<(), DenyReason> {
        let (count, recent) = u.map_or((0, 0), |u| {
            (
                u.count,
                u.recent.iter().filter(|t| **t > now - MINUTE_MS).count(),
            )
        });
        if g.limits.count.is_some_and(|max| count >= max) {
            return Err(DenyReason::CountExhausted);
        }
        if g.limits
            .rate_per_min
            .is_some_and(|max| recent >= max as usize)
        {
            return Err(DenyReason::RateLimited);
        }
        Ok(())
    }

    /// Grants with capacity left at `now`; if none, the reason of the first exhausted one.
    pub fn with_capacity<'g>(
        &self,
        grants: Vec<&'g Grant>,
        now: i64,
    ) -> Result<Vec<&'g Grant>, DenyReason> {
        let usage = self.usage.lock().unwrap_or_else(|p| p.into_inner());
        let mut first_err = None;
        let ok: Vec<&Grant> = grants
            .into_iter()
            .filter(|g| match Self::check(usage.get(&g.id), g, now) {
                Ok(()) => true,
                Err(e) => {
                    first_err.get_or_insert(e);
                    false
                }
            })
            .collect();
        match (ok.is_empty(), first_err) {
            (true, Some(e)) => Err(e),
            _ => Ok(ok),
        }
    }

    /// Atomically re-check and charge one call to each of `grants` (all or none).
    pub fn try_charge(&self, grants: &[&Grant], now: i64) -> Result<(), DenyReason> {
        let mut usage = self.usage.lock().unwrap_or_else(|p| p.into_inner());
        for g in grants {
            Self::check(usage.get(&g.id), g, now)?;
        }
        for g in grants {
            let u = usage.entry(g.id).or_default();
            u.count += 1;
            u.recent.push_back(now);
            while u.recent.front().is_some_and(|t| *t <= now - MINUTE_MS) {
                u.recent.pop_front();
            }
        }
        Ok(())
    }

    /// Calls charged to `g` so far.
    pub fn count(&self, g: &GrantId) -> u64 {
        let usage = self.usage.lock().unwrap_or_else(|p| p.into_inner());
        usage.get(g).map_or(0, |u| u.count)
    }
}

/// Live grants of `agent` in `state` that permit `op` and have capacity.
pub fn applicable<'s>(
    state: &'s SpaceState,
    agent: AgentId,
    op: OpKind,
    now: i64,
    limiter: &Limiter,
) -> Result<Vec<&'s Grant>, DenyReason> {
    let live: Vec<&Grant> = state
        .grants
        .values()
        .filter(|g| g.agent_id == agent && g.is_live(now))
        .collect();
    if live.is_empty() {
        return Err(if expired(state, agent, now).next().is_some() {
            DenyReason::GrantExpired
        } else {
            DenyReason::NoGrant
        });
    }
    let with_op: Vec<&Grant> = live.into_iter().filter(|g| permits(g, op)).collect();
    if with_op.is_empty() {
        return Err(DenyReason::OpNotGranted);
    }
    limiter.with_capacity(with_op, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_entry_says_its_reason() {
        let h = libsodium_rs::crypto_hash::sha256::hash(
            b"tabelion.v1/refused/search_context/owner_away",
        );
        assert_eq!(refusal_of(&h), Some(("search_context", "owner_away")));
        assert_eq!(refusal_of(&[0; 32]), None);
        // Every DenyReason code is in the table.
        for r in [
            DenyReason::UnknownAgent,
            DenyReason::NoGrant,
            DenyReason::OpNotGranted,
            DenyReason::LabelNotGranted,
            DenyReason::NotInScope,
            DenyReason::RateLimited,
            DenyReason::CountExhausted,
            DenyReason::InvalidArguments,
            DenyReason::UnknownTool,
            DenyReason::Locked,
            DenyReason::GrantExpired,
            DenyReason::OwnerAway,
            DenyReason::OwnerDenied,
            DenyReason::UnknownLabel,
            DenyReason::SaveRefused,
        ] {
            assert!(REASONS.contains(&r.code()), "{}", r.code());
        }
    }
    use tabelion_core::{Limits, MemberId, Ops, SpaceId};

    fn l(s: &str) -> Label {
        Label::new(s).expect("label")
    }

    fn grant(labels: &[&str], limits: Limits) -> Grant {
        serde_json::from_value(serde_json::json!({
            "id": GrantId::new(),
            "agent_id": AgentId::new(),
            "space_id": SpaceId::new(),
            "labels": labels,
            "ops": Ops { read: true, write: false, act: false },
            "ttl_secs": 60,
            "expires_at": 1_000_000,
            "limits": limits,
            "issued_by": MemberId::new(),
            "status": "active",
            "issued_at": 0,
            "revoked_at": null,
        }))
        .expect("grant")
    }

    #[test]
    fn coverage_is_subset_and_non_empty() {
        let g = grant(&["food", "pii"], Limits::default());
        assert!(covers(&g, &[l("food")]));
        assert!(covers(&g, &[l("food"), l("pii")]));
        assert!(!covers(&g, &[l("food"), l("health")]));
        assert!(!covers(&g, &[]));
        assert!(pii_allowed(&[&g]));
        assert!(permits(&g, OpKind::Read) && !permits(&g, OpKind::Write));
    }

    #[test]
    fn count_and_rate_limits() {
        let counted = grant(
            &["a"],
            Limits {
                count: Some(2),
                ..Limits::default()
            },
        );
        let rated = grant(
            &["a"],
            Limits {
                rate_per_min: Some(1),
                ..Limits::default()
            },
        );
        let lim = Limiter::default();
        lim.try_charge(&[&counted], 0).expect("1");
        lim.try_charge(&[&counted], 0).expect("2");
        assert_eq!(
            lim.try_charge(&[&counted], 0),
            Err(DenyReason::CountExhausted)
        );
        assert_eq!(lim.count(&counted.id), 2);

        lim.try_charge(&[&rated], 1_000).expect("first in minute");
        assert_eq!(
            lim.try_charge(&[&rated], 30_000),
            Err(DenyReason::RateLimited)
        );
        lim.try_charge(&[&rated], 61_001).expect("window moved");

        // All-or-nothing: an exhausted grant blocks the charge of the others.
        let free = grant(&["a"], Limits::default());
        assert!(lim.try_charge(&[&free, &counted], 0).is_err());
        assert_eq!(lim.count(&free.id), 0);
        assert_eq!(
            lim.with_capacity(vec![&counted], 0),
            Err(DenyReason::CountExhausted)
        );
        assert_eq!(
            lim.with_capacity(vec![&counted, &free], 0)
                .expect("free")
                .len(),
            1
        );

        let restored = Limiter::with_counts([(counted.id, 2)].into_iter().collect());
        assert_eq!(
            restored.try_charge(&[&counted], 0),
            Err(DenyReason::CountExhausted)
        );
    }
}
