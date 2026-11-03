//! Owner operations, executed by the single writer (ADR-0011): each mutates the vault and is a
//! ledger entry with actor `Member(owner)` (ADR-0011 §6 table).

use std::sync::Arc;

use libsodium_rs::crypto_hash::sha256;
use serde_json::json;
use tabelion_core::{
    AgentId, AtomicStore, GrantId, Label, Limits, MemoryId, MemoryStatus, MemoryType, NewGrant,
    NewMemory, Ops, Provenance,
};
use tabelion_ledger::{ActorId, ActorKind, Hash, Id, Op};

use crate::door::Door;
use crate::ledger::Record;
use crate::requests::{self, DecidedRequest, OwnerDecision};
use crate::DoorError;

fn hash(b: &[u8]) -> Hash {
    sha256::hash(b)
}

/// Terms of a grant or request, hashed into the ledger entry (never the reason text).
fn terms_hash(labels: &[Label], ops: &Ops, ttl: u64, limits: &Limits) -> Hash {
    hash(
        &serde_json::to_vec(&json!({"labels": labels, "ops": ops, "ttl": ttl, "limits": limits}))
            .unwrap_or_default(),
    )
}

/// A grant as the owner issues it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerGrant {
    /// Agent.
    pub agent_id: AgentId,
    /// Labels.
    pub labels: Vec<Label>,
    /// Operations.
    pub ops: Ops,
    /// Seconds.
    pub ttl_secs: u64,
    /// Limits.
    pub limits: Limits,
}

impl<S> Door<S>
where
    S: AtomicStore + Clone + Send + Sync + 'static,
{
    fn owner_record(
        &self,
        owner: tabelion_core::MemberId,
        op: Op,
        ids: Vec<Id>,
        content_hash: Hash,
    ) -> Result<(), DoorError> {
        self.record_raw(Record {
            ts: self.clock.now_millis(),
            actor: ActorId {
                kind: ActorKind::Member,
                id: *owner.as_bytes(),
            },
            op,
            object_ids: ids,
            content_hash,
            charged: Vec::new(),
        })?;
        Ok(())
    }

    /// Add an accepted memory (`MemoryProposed` + `MemoryAccepted`).
    pub async fn owner_remember(
        self: &Arc<Self>,
        content: String,
        labels: Vec<Label>,
    ) -> Result<MemoryId, DoorError> {
        let space = self.space();
        let mut v = self.vault().write().await;
        let owner = v.owner();
        let ch = hash(content.as_bytes());
        let id = v
            .propose_memory(
                &space,
                NewMemory {
                    memory_type: MemoryType::Fact,
                    content,
                    labels,
                    provenance: Provenance {
                        source: "manual".into(),
                        actor: owner.to_string(),
                        ts: self.clock.now_millis(),
                        derivation: "verbatim".into(),
                    },
                    confidence: 1.0,
                },
            )
            .await?;
        v.accept_memory(&space, id).await?;
        drop(v);
        self.owner_record(owner, Op::MemoryProposed, vec![*id.as_bytes()], ch)?;
        self.owner_record(owner, Op::MemoryAccepted, vec![*id.as_bytes()], ch)?;
        self.refresh_packs_in_background();
        Ok(id)
    }

    /// Forget (crypto-shred) a memory; also approves a pending agent forget request.
    pub async fn owner_forget(self: &Arc<Self>, id: MemoryId) -> Result<(), DoorError> {
        let space = self.space();
        let mut v = self.vault().write().await;
        let live = v
            .state(&space)
            .and_then(|s| s.memories.get(&id))
            .is_some_and(|m| m.status != MemoryStatus::Forgotten);
        if !live {
            return Err(DoorError::Config(format!("no memory {id}")));
        }
        let owner = v.owner();
        v.forget_memory(&space, id).await?;
        drop(v);
        self.owner_record(
            owner,
            Op::MemoryForgotten,
            vec![*id.as_bytes()],
            hash(id.to_string().as_bytes()),
        )?;
        self.refresh_packs_in_background();
        Ok(())
    }

    /// Issue a grant directly. Returns its id and expiry (unix ms).
    pub async fn owner_grant(self: &Arc<Self>, g: OwnerGrant) -> Result<(GrantId, i64), DoorError> {
        let space = self.space();
        let mut v = self.vault().write().await;
        let owner = v.owner();
        let ch = terms_hash(&g.labels, &g.ops, g.ttl_secs, &g.limits);
        let id = v
            .issue_grant(
                &space,
                NewGrant {
                    agent_id: g.agent_id,
                    labels: g.labels,
                    ops: g.ops,
                    ttl_secs: g.ttl_secs,
                    limits: g.limits,
                    issued_by: owner,
                },
            )
            .await?;
        let expires = v
            .state(&space)
            .and_then(|s| s.grants.get(&id))
            .map_or(0, |g| g.expires_at);
        drop(v);
        self.owner_record(owner, Op::GrantIssued, vec![*id.as_bytes()], ch)?;
        self.refresh_packs_in_background();
        Ok((id, expires))
    }

    /// Revoke a grant; it stops working on the agent's next call.
    pub async fn owner_revoke(self: &Arc<Self>, id: GrantId) -> Result<(), DoorError> {
        let space = self.space();
        let mut v = self.vault().write().await;
        let owner = v.owner();
        v.revoke_grant(&space, id).await?;
        drop(v);
        self.owner_record(
            owner,
            Op::GrantRevoked,
            vec![*id.as_bytes()],
            hash(id.to_string().as_bytes()),
        )?;
        self.refresh_packs_in_background();
        Ok(())
    }

    /// Decide a pending grant request: approval = `GrantIssued` + request moved, atomically;
    /// denial = request moved. Either way a ledger entry by the owner.
    pub async fn owner_decide(
        self: &Arc<Self>,
        request_id: uuid::Uuid,
        decision: OwnerDecision,
    ) -> Result<DecidedRequest, DoorError> {
        let space = self.space();
        let now = self.clock.now_millis();
        let mut v = self.vault().write().await;
        let owner = v.owner();
        let d = requests::decide(&mut v, &space, request_id, decision, now).await?;
        drop(v);
        let r = &d.request;
        let ch = terms_hash(&r.labels, &r.ops, r.ttl_secs, &r.limits);
        let rid = *request_id.as_bytes();
        match d.grant_id {
            Some(g) => {
                self.owner_record(owner, Op::GrantIssued, vec![*g.as_bytes(), rid], ch)?;
                self.refresh_packs_in_background();
            }
            None => self.owner_record(owner, Op::GrantDenied, vec![rid], ch)?,
        }
        Ok(d)
    }
}
