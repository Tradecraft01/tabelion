//! Owner operations, executed by the single writer (ADR-0011): each mutates the vault and is a
//! ledger entry with actor `Member(owner)` (ADR-0011 §6 table).

use std::sync::Arc;

use libsodium_rs::crypto_hash::sha256;
use serde_json::json;
use tabelion_core::{
    AgentId, AtomicStore, GrantId, GrantScope, Label, Limits, MemoryId, MemoryStatus, MemoryType,
    NewGrant, NewMemory, Ops, Provenance,
};
use tabelion_ledger::{
    ActorId, ActorKind, Hash, Id, Op, Via, ATTRIBUTION_ME_ID, ATTRIBUTION_OTHER_ID,
    ATTRIBUTION_ROLEPLAY_ID, VIA_QUICK_ID,
};

use crate::attribution;
use crate::door::Door;
use crate::ledger::Record;
use crate::requests::{self, Channel, DecidedRequest, OwnerDecision};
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

/// `ids` with the channel marker of an owner entry appended (ADR-0018). Tabelion's own
/// (`System`) entries carry none.
fn via(mut ids: Vec<Id>, channel: Channel) -> Vec<Id> {
    match channel {
        Channel::App => ids.push(Via::App.marker()),
        Channel::Cli => ids.push(Via::Cli.marker()),
        Channel::System => {}
    }
    ids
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
                        origin_ref: None,
                        supersedes: None,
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
            .is_some_and(|m| !m.status.is_gone());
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
    /// `channel` (app or CLI) is marked on the ledger entry (ADR-0018).
    pub async fn owner_revoke(
        self: &Arc<Self>,
        id: GrantId,
        channel: Channel,
    ) -> Result<(), DoorError> {
        let space = self.space();
        let mut v = self.vault().write().await;
        let owner = v.owner();
        v.revoke_grant(&space, id).await?;
        drop(v);
        self.owner_record(
            owner,
            Op::GrantRevoked,
            via(vec![*id.as_bytes()], channel),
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
        channel: requests::Channel,
    ) -> Result<DecidedRequest, DoorError> {
        let space = self.space();
        let now = self.clock.now_millis();
        let mut v = self.vault().write().await;
        let owner = v.owner();
        let d = requests::decide(&mut v, &space, request_id, decision, now, channel).await?;
        drop(v);
        self.notify_outcome(crate::door::RequestOutcome::Decided {
            request_id,
            approved: d.approved,
        });
        let r = &d.request;
        let ch = match d.scope {
            // "Always": the terms granted (ten years, maybe narrowed), not the ones asked.
            GrantScope::Standing if d.always => terms_hash(
                d.labels.as_ref().unwrap_or(&r.labels),
                &r.ops,
                d.ttl_secs.unwrap_or(r.ttl_secs),
                &r.limits,
            ),
            GrantScope::Standing => terms_hash(&r.labels, &r.ops, r.ttl_secs, &r.limits),
            // The labels granted: the request's unless the owner narrowed them.
            GrantScope::Session => hash(
                &serde_json::to_vec(&json!({"labels": d.labels.as_ref().unwrap_or(&r.labels),
                    "ops": r.ops, "ttl": r.ttl_secs, "limits": r.limits, "scope": "session"}))
                .unwrap_or_default(),
            ),
        };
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

    /// Revoke a grant on the system's behalf (a session grant whose connection closed):
    /// `GrantRevoked` event + ledger entry with actor `System`. Already revoked → no-op.
    pub async fn system_revoke(self: &Arc<Self>, id: GrantId) -> Result<(), DoorError> {
        let space = self.space();
        let mut v = self.vault().write().await;
        let active = v
            .state(&space)
            .and_then(|s| s.grants.get(&id))
            .is_some_and(|g| g.status == tabelion_core::projection::GrantStatus::Active);
        if !active {
            return Ok(());
        }
        v.revoke_grant(&space, id).await?;
        drop(v);
        self.record_raw(Record {
            ts: self.clock.now_millis(),
            actor: ActorId {
                kind: ActorKind::System,
                id: [0; 16],
            },
            op: Op::GrantRevoked,
            object_ids: vec![*id.as_bytes()],
            content_hash: hash(format!("tabelion.v1/session-ended/{id}").as_bytes()),
            charged: Vec::new(),
        })?;
        self.refresh_packs_in_background();
        Ok(())
    }

    /// Revoke every active session grant (daemon start: no connection survives a restart).
    /// Returns how many were revoked.
    pub async fn revoke_session_grants(self: &Arc<Self>) -> Result<usize, DoorError> {
        let ids: Vec<GrantId> = {
            let v = self.vault().read().await;
            v.state(&self.space())
                .map(|s| {
                    s.grants
                        .values()
                        .filter(|g| {
                            g.scope == GrantScope::Session
                                && g.status == tabelion_core::projection::GrantStatus::Active
                        })
                        .map(|g| g.id)
                        .collect()
                })
                .unwrap_or_default()
        };
        for id in &ids {
            self.system_revoke(*id).await?;
        }
        Ok(ids.len())
    }

    /// Propose imported candidates (SPEC-05): each becomes a `MemoryProposed` event and an
    /// owner ledger entry; nothing is accepted. Candidates identical (after
    /// [`tabelion_core::import::normalize`]) to a known memory, proposed or accepted, are
    /// dropped, and so are texts the owner rejected before ([`Vault::is_rejected`]).
    pub async fn owner_import(
        self: &Arc<Self>,
        items: Vec<ImportItem>,
    ) -> Result<ImportOutcome, DoorError> {
        use tabelion_core::import::{extract, normalize};
        for i in &items {
            let ok = import_source_ok(&i.source, i.origin_ref.as_deref())
                && i.derivation.as_deref().is_none_or(derivation_ok)
                && i.origin_ref
                    .as_deref()
                    .is_none_or(|r| !r.is_empty() && r.len() <= 128)
                && !i.content.trim().is_empty()
                && i.content.chars().count() <= 2000
                && i.confidence.is_finite()
                && (0.0..=1.0).contains(&i.confidence);
            if !ok {
                return Err(DoorError::Config(
                    "each candidate needs text (≤ 2000 chars), an import: source, a valid derivation and a confidence in [0, 1]".into(),
                ));
            }
        }
        let space = self.space();
        let mut v = self.vault().write().await;
        let owner = v.owner();
        let mut known: std::collections::HashSet<String> = v
            .state(&space)
            .map(|s| {
                s.memories
                    .values()
                    .filter(|m| !m.status.is_gone())
                    .filter_map(|m| m.content.as_deref().map(normalize))
                    .collect()
            })
            .unwrap_or_default();
        let (mut ids, mut dropped, mut rejected) = (Vec::new(), 0, 0);
        let mut item_ids = Vec::with_capacity(items.len());
        for i in items {
            if !known.insert(normalize(&i.content)) {
                dropped += 1;
                item_ids.push(None);
                continue;
            }
            if v.is_rejected(&space, &i.content).await? {
                rejected += 1;
                item_ids.push(None);
                continue;
            }
            let ch = hash(i.content.as_bytes());
            let id = v
                .propose_memory(
                    &space,
                    NewMemory {
                        memory_type: MemoryType::Fact,
                        content: i.content,
                        labels: i.labels,
                        provenance: Provenance {
                            source: i.source,
                            actor: extract::ACTOR.into(),
                            ts: i.ts,
                            derivation: i.derivation.unwrap_or_else(|| extract::DERIVATION.into()),
                            origin_ref: i.origin_ref,
                            supersedes: None,
                        },
                        confidence: i.confidence,
                    },
                )
                .await?;
            self.owner_record(owner, Op::MemoryProposed, vec![*id.as_bytes()], ch)?;
            ids.push(id);
            item_ids.push(Some(id));
        }
        Ok(ImportOutcome {
            proposed: ids,
            duplicates: dropped,
            rejected,
            item_ids,
        })
    }

    /// The owner chose quick setup for an import (ADR-0024): one `quick_setup` entry with the
    /// channel marker, then each fact Tabelion placed is accepted with the `via-qck` marker
    /// (replacing the memory in `supersedes`, if any). A fact no longer proposed is skipped.
    /// Returns how many were accepted.
    pub async fn owner_quick_setup(
        self: &Arc<Self>,
        accept: Vec<crate::ipc::QuickAccept>,
        counts: crate::ipc::QuickCounts,
        channel: Channel,
    ) -> Result<usize, DoorError> {
        let owner = self.vault().read().await.owner();
        let c = counts;
        self.owner_record(
            owner,
            Op::QuickSetup,
            via(Vec::new(), channel),
            hash(
                format!(
                    "tabelion.v1/quick-setup/{}/{}/{}/{}/{}",
                    c.locked, c.ready, c.ask, c.set_aside, c.skipped
                )
                .as_bytes(),
            ),
        )?;
        let mut n = 0;
        for a in accept {
            let proposed = {
                let v = self.vault().read().await;
                v.state(&self.space())
                    .and_then(|s| s.memories.get(&a.memory_id))
                    .is_some_and(|m| m.status == MemoryStatus::Proposed)
            };
            if !proposed {
                continue;
            }
            match a.supersedes {
                Some(old) => {
                    self.replace(a.memory_id, old, None, Some(VIA_QUICK_ID))
                        .await?;
                }
                None => {
                    let space = self.space();
                    let mut v = self.vault().write().await;
                    let ch = v
                        .state(&space)
                        .and_then(|s| s.memories.get(&a.memory_id))
                        .and_then(|m| m.content.as_deref())
                        .map(|t| hash(t.as_bytes()))
                        .unwrap_or_default();
                    v.accept_memory(&space, a.memory_id).await?;
                    drop(v);
                    self.owner_record(
                        owner,
                        Op::MemoryAccepted,
                        vec![*a.memory_id.as_bytes(), VIA_QUICK_ID],
                        ch,
                    )?;
                }
            }
            n += 1;
        }
        if n > 0 {
            self.refresh_packs_in_background();
        }
        Ok(n)
    }

    /// "Replace it" (SPEC-09 §7b.1): accept the proposal `id` in place of the memory `old`.
    /// Returns the accepted memory's id.
    pub async fn owner_replace(
        self: &Arc<Self>,
        id: MemoryId,
        old: MemoryId,
        labels: Option<Vec<Label>>,
    ) -> Result<MemoryId, DoorError> {
        let new = self.replace(id, old, labels, None).await?;
        self.refresh_packs_in_background();
        Ok(new)
    }

    /// The proposal `id` (with `labels`, or its own) is forgotten and re-proposed with
    /// `provenance.supersedes = old`, accepted, and `old` forgotten (`reason: relabel`, as a
    /// relabel does). `marker`: the accept entry's channel marker.
    async fn replace(
        self: &Arc<Self>,
        id: MemoryId,
        old: MemoryId,
        labels: Option<Vec<Label>>,
        marker: Option<Id>,
    ) -> Result<MemoryId, DoorError> {
        if id == old {
            return Err(DoorError::Config("a memory cannot replace itself".into()));
        }
        let space = self.space();
        let mut v = self.vault().write().await;
        let owner = v.owner();
        let (m, old_live) = {
            let st = v
                .state(&space)
                .ok_or_else(|| DoorError::Config("space not found".into()))?;
            let m = st
                .memories
                .get(&id)
                .filter(|m| m.status == MemoryStatus::Proposed)
                .cloned()
                .ok_or_else(|| DoorError::Config(format!("no proposed memory {id}")))?;
            let old_live = st.memories.get(&old).is_some_and(|o| !o.status.is_gone());
            (m, old_live)
        };
        if !old_live {
            return Err(DoorError::Config(format!("no memory {old} to replace")));
        }
        let labels = labels
            .map(tabelion_core::model::normalize_labels)
            .unwrap_or_else(|| m.labels.clone());
        if let Some(c) = crate::corrections::of_accept(&m.labels, &labels) {
            crate::corrections::bump(&v, &space, c).await?;
        }
        let content = m.content.clone().unwrap_or_default();
        let ch = hash(content.as_bytes());
        v.forget_memory_with(&space, id, Some(tabelion_core::ForgetReason::Relabel))
            .await?;
        let new = v
            .propose_memory(
                &space,
                NewMemory {
                    memory_type: m.memory_type,
                    content,
                    labels,
                    provenance: Provenance {
                        supersedes: Some(old),
                        ..m.provenance.clone()
                    },
                    confidence: m.confidence,
                },
            )
            .await?;
        v.accept_memory(&space, new).await?;
        v.forget_memory_with(&space, old, Some(tabelion_core::ForgetReason::Relabel))
            .await?;
        drop(v);
        let mut accepted_ids = vec![*new.as_bytes()];
        accepted_ids.extend(marker);
        self.owner_record(
            owner,
            Op::MemoryForgotten,
            vec![*id.as_bytes()],
            hash(id.to_string().as_bytes()),
        )?;
        self.owner_record(owner, Op::MemoryProposed, vec![*new.as_bytes()], ch)?;
        self.owner_record(owner, Op::MemoryAccepted, accepted_ids, ch)?;
        self.owner_record(
            owner,
            Op::MemoryForgotten,
            vec![*old.as_bytes()],
            hash(old.to_string().as_bytes()),
        )?;
        Ok(new)
    }

    /// The owner's corrections by direction (SPEC-09 §6).
    pub async fn owner_corrections(&self) -> Result<crate::corrections::Counts, DoorError> {
        let v = self.vault().read().await;
        crate::corrections::load(&v, &self.space()).await
    }

    /// Accept a proposed memory. With `labels` different from the proposal's, the proposal is
    /// forgotten and an accepted copy with those labels (same text, type, provenance and
    /// confidence) takes its place: labels are sealed in the body and there is no relabel
    /// event. Returns the accepted memory's id.
    pub async fn owner_accept(
        self: &Arc<Self>,
        id: MemoryId,
        labels: Option<Vec<Label>>,
    ) -> Result<MemoryId, DoorError> {
        let space = self.space();
        let mut v = self.vault().write().await;
        let owner = v.owner();
        let m = v
            .state(&space)
            .and_then(|s| s.memories.get(&id))
            .filter(|m| m.status == MemoryStatus::Proposed)
            .cloned()
            .ok_or_else(|| DoorError::Config(format!("no proposed memory {id}")))?;
        let content = m.content.clone().unwrap_or_default();
        let ch = hash(content.as_bytes());
        let relabel = labels
            .map(tabelion_core::model::normalize_labels)
            .filter(|l| *l != m.labels);
        if let Some(c) = relabel
            .as_deref()
            .and_then(|l| crate::corrections::of_accept(&m.labels, l))
        {
            crate::corrections::bump(&v, &space, c).await?;
        }
        let accepted = match relabel {
            None => {
                v.accept_memory(&space, id).await?;
                id
            }
            Some(labels) => {
                v.forget_memory_with(&space, id, Some(tabelion_core::ForgetReason::Relabel))
                    .await?;
                self.owner_record(
                    owner,
                    Op::MemoryForgotten,
                    vec![*id.as_bytes()],
                    hash(id.to_string().as_bytes()),
                )?;
                let new = v
                    .propose_memory(
                        &space,
                        NewMemory {
                            memory_type: m.memory_type,
                            content,
                            labels,
                            provenance: Provenance {
                                supersedes: Some(id),
                                ..m.provenance.clone()
                            },
                            confidence: m.confidence,
                        },
                    )
                    .await?;
                self.owner_record(owner, Op::MemoryProposed, vec![*new.as_bytes()], ch)?;
                v.accept_memory(&space, new).await?;
                new
            }
        };
        drop(v);
        self.owner_record(owner, Op::MemoryAccepted, vec![*accepted.as_bytes()], ch)?;
        self.refresh_packs_in_background();
        Ok(accepted)
    }

    /// Give an accepted memory other labels. Labels are sealed in the body, so this forgets it
    /// (`reason: relabel`, ADR-0013) and accepts a copy (same text, type, confidence) whose
    /// provenance adds `supersedes`. Returns the new id; same labels return the old id.
    pub async fn owner_relabel(
        self: &Arc<Self>,
        id: MemoryId,
        labels: Vec<Label>,
    ) -> Result<MemoryId, DoorError> {
        let space = self.space();
        let mut v = self.vault().write().await;
        let owner = v.owner();
        let m = v
            .state(&space)
            .and_then(|s| s.memories.get(&id))
            .filter(|m| m.status == MemoryStatus::Accepted)
            .cloned()
            .ok_or_else(|| DoorError::Config(format!("no accepted memory {id}")))?;
        let labels = tabelion_core::model::normalize_labels(labels);
        if labels == m.labels {
            return Ok(id);
        }
        if let Some(c) = crate::corrections::of_relabel(&m.labels, &labels) {
            crate::corrections::bump(&v, &space, c).await?;
        }
        let content = m.content.clone().unwrap_or_default();
        let ch = hash(content.as_bytes());
        let new = v
            .propose_memory(
                &space,
                NewMemory {
                    memory_type: m.memory_type,
                    content,
                    labels,
                    provenance: Provenance {
                        supersedes: Some(id),
                        ..m.provenance.clone()
                    },
                    confidence: m.confidence,
                },
            )
            .await?;
        v.accept_memory(&space, new).await?;
        v.forget_memory_with(&space, id, Some(tabelion_core::ForgetReason::Relabel))
            .await?;
        drop(v);
        self.owner_record(owner, Op::MemoryProposed, vec![*new.as_bytes()], ch)?;
        self.owner_record(owner, Op::MemoryAccepted, vec![*new.as_bytes()], ch)?;
        self.owner_record(
            owner,
            Op::MemoryForgotten,
            vec![*id.as_bytes()],
            hash(id.to_string().as_bytes()),
        )?;
        self.refresh_packs_in_background();
        Ok(new)
    }

    /// Record a lock or unlock (ADR-0014; ledger ops 20/21): by the owner through the app or
    /// the CLI (marked, ADR-0018), or by the system (`Channel::System`) when the daemon
    /// auto-locked with no app connected. The lock itself is runtime state, not an event.
    pub async fn record_lock(
        self: &Arc<Self>,
        locked: bool,
        channel: Channel,
    ) -> Result<(), DoorError> {
        let (op, what) = if locked {
            (Op::Locked, "locked")
        } else {
            (Op::Unlocked, "unlocked")
        };
        let content_hash = hash(format!("tabelion.v1/{what}").as_bytes());
        if channel == Channel::System {
            self.record_raw(Record {
                ts: self.clock.now_millis(),
                actor: ActorId {
                    kind: ActorKind::System,
                    id: [0; 16],
                },
                op,
                object_ids: Vec::new(),
                content_hash,
                charged: Vec::new(),
            })?;
            return Ok(());
        }
        let owner = self.vault().read().await.owner();
        self.owner_record(owner, op, via(Vec::new(), channel), content_hash)
    }

    /// Replace the redaction policy's flagged strings (`PolicySet "redaction"`; ledger
    /// `PolicySet` by the owner, hashing the policy, which the ledger never carries). Other
    /// keys of the policy are kept. Returns how many strings are flagged.
    /// `shown_in` (ADR-0020): labels whose emails and phone numbers are served as written;
    /// `None` keeps the current choice. Protected labels are refused.
    pub async fn owner_set_redaction(
        self: &Arc<Self>,
        flagged: Vec<String>,
        shown_in: Option<Vec<Label>>,
    ) -> Result<usize, DoorError> {
        if let Some(p) = shown_in
            .iter()
            .flatten()
            .find(|l| tabelion_core::vocabulary::is_protected(l.as_str()))
        {
            return Err(DoorError::Config(format!(
                "{} is a protected label: its emails and phone numbers stay hidden unless pii is granted",
                p.as_str()
            )));
        }
        let space = self.space();
        let mut v = self.vault().write().await;
        let owner = v.owner();
        let mut flagged: Vec<String> = flagged.into_iter().map(|f| f.trim().to_owned()).collect();
        flagged.sort();
        flagged.dedup();
        let mut policy = v
            .state(&space)
            .and_then(|s| s.space.as_ref())
            .and_then(|s| s.policies.get("redaction"))
            .cloned()
            .filter(serde_json::Value::is_object)
            .unwrap_or_else(|| json!({}));
        policy["flagged"] = json!(flagged);
        if let Some(mut shown) = shown_in {
            shown.sort();
            shown.dedup();
            policy["shown_in"] = json!(shown);
        }
        let ch = hash(&serde_json::to_vec(&policy).unwrap_or_default());
        v.set_policy(&space, "redaction", policy).await?;
        drop(v);
        self.owner_record(owner, Op::PolicySet, Vec::new(), ch)?;
        self.refresh_packs_in_background();
        Ok(flagged.len())
    }

    /// Reject a proposed memory: a `MemoryRejected` event (crypto-shred, text gone) whose
    /// normalized text is fingerprinted so imports skip it (ADR-0013).
    pub async fn owner_reject(self: &Arc<Self>, id: MemoryId) -> Result<(), DoorError> {
        let space = self.space();
        let mut v = self.vault().write().await;
        let proposed = v
            .state(&space)
            .and_then(|s| s.memories.get(&id))
            .is_some_and(|m| m.status == MemoryStatus::Proposed);
        if !proposed {
            return Err(DoorError::Config(format!("no proposed memory {id}")));
        }
        let owner = v.owner();
        v.reject_memory(&space, id).await?;
        drop(v);
        self.owner_record(
            owner,
            Op::MemoryRejected,
            vec![*id.as_bytes()],
            hash(id.to_string().as_bytes()),
        )
    }

    /// Forget every rejection fingerprint (`tabelion review clear-rejected`). Returns how many.
    pub async fn owner_clear_rejected(self: &Arc<Self>) -> Result<usize, DoorError> {
        let space = self.space();
        let mut v = self.vault().write().await;
        let owner = v.owner();
        let n = v.clear_rejected(&space).await?;
        drop(v);
        self.owner_record(
            owner,
            Op::RejectionsCleared,
            Vec::new(),
            hash(format!("tabelion.v1/rejections-cleared/{n}").as_bytes()),
        )?;
        Ok(n)
    }

    /// Stored attribution decisions for these import origins (SPEC-05b review).
    pub async fn owner_attribution_get(
        self: &Arc<Self>,
        origins: &[String],
    ) -> Result<std::collections::BTreeMap<String, attribution::Attribution>, DoorError> {
        check_origins(origins.iter().map(String::as_str))?;
        let v = self.vault().read().await;
        attribution::lookup(&v, &self.space(), origins).await
    }

    /// Save attribution decisions (replacing earlier ones for the same origins).
    pub async fn owner_attribution_set(
        self: &Arc<Self>,
        decisions: Vec<(String, attribution::Attribution)>,
    ) -> Result<usize, DoorError> {
        check_origins(decisions.iter().map(|(o, _)| o.as_str()))?;
        if decisions.iter().any(|(_, d)| !d.valid()) {
            return Err(DoorError::Config(
                "a name (≤ 64 characters) only with tag other".into(),
            ));
        }
        let v = self.vault().write().await;
        let owner = v.owner();
        let n = attribution::save(&v, &self.space(), &decisions, self.clock.now_millis()).await?;
        drop(v);
        // One owner entry per decision: the origin hash and the tag, never a name (ADR-0018).
        for (origin, d) in &decisions {
            let tag = match d.tag {
                attribution::AttributionTag::Me => ATTRIBUTION_ME_ID,
                attribution::AttributionTag::Other => ATTRIBUTION_OTHER_ID,
                attribution::AttributionTag::Roleplay => ATTRIBUTION_ROLEPLAY_ID,
            };
            self.owner_record(
                owner,
                Op::AttributionSet,
                vec![tag],
                attribution::origin_digest(origin),
            )?;
        }
        Ok(n)
    }

    /// Forget every attribution decision (`tabelion review clear-attribution`). Returns how many.
    pub async fn owner_clear_attribution(self: &Arc<Self>) -> Result<usize, DoorError> {
        let v = self.vault().write().await;
        let owner = v.owner();
        let n = attribution::clear(&v, &self.space()).await?;
        drop(v);
        self.owner_record(
            owner,
            Op::AttributionCleared,
            Vec::new(),
            hash(format!("tabelion.v1/attribution-cleared/{n}").as_bytes()),
        )?;
        Ok(n)
    }
}

fn check_origins<'a>(mut it: impl ExactSizeIterator<Item = &'a str>) -> Result<(), DoorError> {
    if it.len() > attribution::MAX_PER_CALL {
        return Err(DoorError::Config(format!(
            "at most {} origins per call",
            attribution::MAX_PER_CALL
        )));
    }
    if it.any(|o| !attribution::origin_ok(o)) {
        return Err(DoorError::Config(
            "an origin is 1–256 characters without control characters".into(),
        ));
    }
    Ok(())
}

/// One imported candidate, as the owner's CLI sends it (SPEC-05).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportItem {
    /// The sentence.
    pub content: String,
    /// Suggested labels.
    #[serde(default)]
    pub labels: Vec<Label>,
    /// `import:<vendor>`.
    pub source: String,
    /// Where in the export (conversation id; `memory` for the memory section).
    #[serde(default)]
    pub origin_ref: Option<String>,
    /// Message time (unix ms).
    pub ts: i64,
    /// 0.3–0.8 (v2 extractors: 0–1).
    pub confidence: f32,
    /// Provenance derivation (SPEC-05b; additive): default `extract_v1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derivation: Option<String>,
}

/// `import:<vendor>`, or `import:<vendor>:<part>` only together with an `origin_ref` (SPEC-05b):
/// ADR-0013's split of the v4 joined form runs only when `origin_ref` is absent, so a part
/// can never be read as a conversation id.
fn import_source_ok(source: &str, origin_ref: Option<&str>) -> bool {
    let ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 32
            && s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    };
    match source
        .strip_prefix("import:")
        .map(|r| r.split(':').collect::<Vec<_>>())
    {
        Some(v) if v.len() == 1 => ok(v[0]),
        Some(v) if v.len() == 2 => ok(v[0]) && ok(v[1]) && origin_ref.is_some(),
        _ => false,
    }
}

/// `[a-z0-9_.:/-]{1,64}`.
fn derivation_ok(d: &str) -> bool {
    (1..=64).contains(&d.len())
        && d.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | ':' | '/' | '-')
        })
}

/// What [`Door::owner_import`] did.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ImportOutcome {
    /// New proposals.
    pub proposed: Vec<MemoryId>,
    /// Dropped: identical to a known memory or to another candidate.
    pub duplicates: usize,
    /// Dropped: the owner rejected this text before.
    pub rejected: usize,
    /// One per item, in order: its proposal, or `None` when it was dropped (ADR-0024 §5).
    #[serde(default)]
    pub item_ids: Vec<Option<MemoryId>>,
}
