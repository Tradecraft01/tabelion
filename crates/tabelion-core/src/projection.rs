//! Projections (read models) built by replaying a space's event log.
//!
//! [`SpaceState::apply`] is deterministic and validates before mutating, so a rejected event
//! leaves the state untouched. Rebuilding from scratch must yield identical state.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::envelope::Encrypted;
use crate::error::{ProjectionError, Result};
use crate::event::{Event, EventPayload, Migrations};
use crate::event::{MemoryBodyRef, MemoryProposed};
use crate::ids::{AgentId, GrantId, MemberId, MemoryId, SpaceId};
use crate::keys::{KeyResolver, MemoryBody};
use crate::model::{
    is_valid_name, normalize_labels, Label, Licence, Limits, MemoryType, Ops, Provenance, Role,
    SpaceKind,
};

/// A space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    /// Id.
    pub id: SpaceId,
    /// Kind.
    pub kind: SpaceKind,
    /// Licence (default private).
    pub licence: Licence,
    /// Active members, in join order.
    pub members: Vec<MemberId>,
    /// Policies by name.
    pub policies: BTreeMap<String, serde_json::Value>,
    /// Creation time (unix millis).
    pub created_at: i64,
}

/// Member lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberStatus {
    /// Active.
    Active,
    /// Revoked.
    Revoked,
}

/// A member of a space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// Id.
    pub id: MemberId,
    /// Space.
    pub space_id: SpaceId,
    /// Role.
    pub role: Role,
    /// Public key (SPEC-02).
    pub pubkey: Option<Vec<u8>>,
    /// Wrapped space key (SPEC-02).
    pub wrapped_space_key: Option<Vec<u8>>,
    /// Status.
    pub status: MemberStatus,
    /// When added.
    pub added_at: i64,
    /// When revoked.
    pub revoked_at: Option<i64>,
}

/// Memory lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryStatus {
    /// Proposed, awaiting review.
    Proposed,
    /// Accepted.
    Accepted,
    /// Forgotten (tombstoned; content and labels dropped from the projection).
    Forgotten,
    /// Rejected at review (v5): tombstoned like a forget; it was never accepted.
    Rejected,
}

impl MemoryStatus {
    /// Forgotten or rejected: tombstoned, no content, can't change any more.
    pub fn is_gone(self) -> bool {
        matches!(self, MemoryStatus::Forgotten | MemoryStatus::Rejected)
    }
}

/// A memory.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    /// Id.
    pub id: MemoryId,
    /// Space.
    pub space_id: SpaceId,
    /// Type.
    pub memory_type: MemoryType,
    /// Text. `None` once forgotten.
    pub content: Option<String>,
    /// Labels. Empty once forgotten.
    pub labels: Vec<Label>,
    /// Provenance.
    pub provenance: Provenance,
    /// Confidence in `[0, 1]`.
    pub confidence: f32,
    /// Status.
    pub status: MemoryStatus,
    /// Schema version of the proposing event.
    pub schema_version: u16,
    /// When proposed.
    pub proposed_at: i64,
    /// When accepted.
    pub accepted_at: Option<i64>,
    /// When forgotten.
    pub forgotten_at: Option<i64>,
    /// Pending agent request to forget this memory (owner review), if any.
    #[serde(default)]
    pub forget_proposed: Option<ForgetProposal>,
    /// Why it was forgotten, when not a plain forget (v5).
    #[serde(default)]
    pub forget_reason: Option<crate::model::ForgetReason>,
}

/// A pending agent request to forget a memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgetProposal {
    /// Requesting agent.
    pub by: AgentId,
    /// When (unix ms).
    pub at: i64,
}

/// Grant lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantStatus {
    /// Active (subject to `expires_at`).
    Active,
    /// Revoked.
    Revoked,
}

/// A grant: the permission unit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    /// Id.
    pub id: GrantId,
    /// Agent.
    pub agent_id: AgentId,
    /// Space.
    pub space_id: SpaceId,
    /// Labels in scope.
    pub labels: Vec<Label>,
    /// Permitted operations.
    pub ops: Ops,
    /// Time to live in seconds.
    pub ttl_secs: u64,
    /// Expiry (unix millis).
    pub expires_at: i64,
    /// Limits.
    pub limits: Limits,
    /// Issuer.
    pub issued_by: MemberId,
    /// Status.
    pub status: GrantStatus,
    /// When issued.
    pub issued_at: i64,
    /// When revoked.
    pub revoked_at: Option<i64>,
    /// Standing or session (schema v4; snapshots before v4 load as standing).
    #[serde(default)]
    pub scope: crate::model::GrantScope,
}

impl Grant {
    /// True if active and not expired at `now` (unix millis).
    pub fn is_live(&self, now: i64) -> bool {
        self.status == GrantStatus::Active && now < self.expires_at
    }
}

/// A change to the search index derived from applying an event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexOp {
    /// Insert or replace a searchable memory.
    Upsert {
        /// Memory id.
        memory_id: MemoryId,
        /// Labels.
        labels: Vec<Label>,
        /// Text.
        text: String,
    },
    /// Remove a memory from the index.
    Remove {
        /// Memory id.
        memory_id: MemoryId,
    },
}

/// The projected state of one space.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpaceState {
    /// The space whose log this projects.
    pub space_id: SpaceId,
    /// Last applied sequence number (0 = empty).
    pub head: u64,
    /// The space, once created.
    pub space: Option<Space>,
    /// Members (including revoked).
    pub members: BTreeMap<MemberId, Member>,
    /// Memories (including tombstones).
    pub memories: BTreeMap<MemoryId, Memory>,
    /// Grants (including revoked).
    pub grants: BTreeMap<GrantId, Grant>,
}

fn require(cond: bool, e: ProjectionError) -> Result<(), ProjectionError> {
    if cond {
        Ok(())
    } else {
        Err(e)
    }
}

impl SpaceState {
    /// Empty state for `space_id`.
    pub fn new(space_id: SpaceId) -> Self {
        Self {
            space_id,
            head: 0,
            space: None,
            members: BTreeMap::new(),
            memories: BTreeMap::new(),
            grants: BTreeMap::new(),
        }
    }

    /// Memories that are accepted (the searchable set).
    pub fn accepted_memories(&self) -> impl Iterator<Item = &Memory> {
        self.memories
            .values()
            .filter(|m| m.status == MemoryStatus::Accepted)
    }

    /// Index operations that rebuild the search index from this state.
    pub fn index_ops(&self) -> Vec<IndexOp> {
        self.accepted_memories()
            .filter_map(|m| {
                m.content.as_ref().map(|c| IndexOp::Upsert {
                    memory_id: m.id,
                    labels: m.labels.clone(),
                    text: c.clone(),
                })
            })
            .collect()
    }

    fn active_member(&self, id: &MemberId) -> Option<&Member> {
        self.members
            .get(id)
            .filter(|m| m.status == MemberStatus::Active)
    }

    /// Check that `payload` may be applied as the next event. Does not mutate.
    pub fn validate(&self, payload: &EventPayload) -> Result<(), ProjectionError> {
        self.validate_with_body(payload, None)
    }

    /// [`SpaceState::validate`] with a decrypted body for a sealed `MemoryProposed`.
    pub fn validate_with_body(
        &self,
        payload: &EventPayload,
        resolved: Option<&MemoryBody>,
    ) -> Result<(), ProjectionError> {
        use EventPayload as P;
        use ProjectionError as E;
        let space = match (payload, &self.space) {
            (P::SpaceCreated(p), None) => {
                require(p.space_id == self.space_id, E::NoSpace)?;
                require(self.head == 0, E::SpaceExists)?;
                return Ok(());
            }
            (P::SpaceCreated(_), Some(_)) => return Err(E::SpaceExists),
            (_, None) => return Err(E::NoSpace),
            (_, Some(s)) => s,
        };
        match payload {
            P::SpaceCreated(_) => Err(E::SpaceExists),
            P::MemberAdded(p) => {
                require(
                    !self.members.contains_key(&p.member_id),
                    E::Duplicate("member"),
                )?;
                if space.members.is_empty() {
                    require(
                        p.role == Role::Owner,
                        E::Invalid("first member must be owner"),
                    )?;
                }
                if space.kind == SpaceKind::Personal {
                    require(
                        space.members.is_empty(),
                        E::Invalid("personal space has one member"),
                    )?;
                }
                Ok(())
            }
            P::MemberRevoked(p) => {
                let m = self
                    .active_member(&p.member_id)
                    .ok_or(E::Unknown("member"))?;
                if m.role == Role::Owner {
                    let owners = space
                        .members
                        .iter()
                        .filter_map(|id| self.active_member(id))
                        .filter(|m| m.role == Role::Owner)
                        .count();
                    require(owners > 1, E::Invalid("cannot revoke last owner"))?;
                }
                Ok(())
            }
            P::MemoryProposed(p) => {
                require(
                    !self.memories.contains_key(&p.memory_id),
                    E::Duplicate("memory"),
                )?;
                if let Some(b) = body_of(p, resolved) {
                    b.validate()?;
                }
                p.provenance.validate()?;
                require(
                    p.confidence.is_finite() && (0.0..=1.0).contains(&p.confidence),
                    E::Invalid("confidence"),
                )
            }
            P::MemoryAccepted(p) => {
                let m = self
                    .memories
                    .get(&p.memory_id)
                    .ok_or(E::Unknown("memory"))?;
                require(
                    m.status == MemoryStatus::Proposed,
                    E::InvalidTransition("memory"),
                )
            }
            P::MemoryForgotten(p) => {
                let m = self
                    .memories
                    .get(&p.memory_id)
                    .ok_or(E::Unknown("memory"))?;
                require(!m.status.is_gone(), E::InvalidTransition("memory"))
            }
            P::GrantIssued(p) => {
                require(
                    !self.grants.contains_key(&p.grant_id),
                    E::Duplicate("grant"),
                )?;
                require(!p.labels.is_empty(), E::Invalid("grant needs labels"))?;
                require(
                    p.labels == normalize_labels(p.labels.clone()),
                    E::Invalid("labels not normalized"),
                )?;
                require(
                    p.ops.read || p.ops.write || p.ops.act,
                    E::Invalid("grant needs ops"),
                )?;
                require(p.ttl_secs > 0, E::Invalid("grant needs ttl"))?;
                let issuer = self
                    .active_member(&p.issued_by)
                    .ok_or(E::Unknown("member"))?;
                require(
                    matches!(issuer.role, Role::Owner | Role::Admin),
                    E::Invalid("issuer must be owner or admin"),
                )
            }
            P::GrantRevoked(p) => {
                let g = self.grants.get(&p.grant_id).ok_or(E::Unknown("grant"))?;
                require(
                    g.status == GrantStatus::Active,
                    E::InvalidTransition("grant"),
                )
            }
            P::PolicySet(p) => require(is_valid_name(&p.name), E::Invalid("policy name")),
            P::MemoryRejected(p) => {
                let m = self
                    .memories
                    .get(&p.memory_id)
                    .ok_or(E::Unknown("memory"))?;
                require(
                    m.status == MemoryStatus::Proposed,
                    E::InvalidTransition("memory"),
                )
            }
            P::ForgetProposed(p) => {
                let m = self
                    .memories
                    .get(&p.memory_id)
                    .ok_or(E::Unknown("memory"))?;
                require(
                    !m.status.is_gone() && m.forget_proposed.is_none(),
                    E::InvalidTransition("memory"),
                )
            }
        }
    }

    /// Apply the event at `seq`. Validates first; on error the state is unchanged.
    /// Returns the search-index changes implied by the event.
    pub fn apply(
        &mut self,
        seq: u64,
        ts: i64,
        schema_version: u16,
        payload: &EventPayload,
    ) -> Result<Vec<IndexOp>, ProjectionError> {
        self.apply_with_body(seq, ts, schema_version, payload, None)
    }

    /// [`SpaceState::apply`] with the decrypted body of a sealed `MemoryProposed`. `None` for a
    /// sealed body means it is unrecoverable (object key shredded): the memory is projected
    /// without content or labels.
    pub fn apply_with_body(
        &mut self,
        seq: u64,
        ts: i64,
        schema_version: u16,
        payload: &EventPayload,
        resolved: Option<&MemoryBody>,
    ) -> Result<Vec<IndexOp>, ProjectionError> {
        require(
            seq == self.head.saturating_add(1),
            ProjectionError::Invalid("sequence gap"),
        )?;
        self.validate_with_body(payload, resolved)?;
        let space_id = self.space_id;
        let mut ops = Vec::new();
        match payload {
            EventPayload::SpaceCreated(p) => {
                self.space = Some(Space {
                    id: p.space_id,
                    kind: p.kind,
                    licence: p.licence,
                    members: Vec::new(),
                    policies: BTreeMap::new(),
                    created_at: ts,
                });
            }
            EventPayload::MemberAdded(p) => {
                self.members.insert(
                    p.member_id,
                    Member {
                        id: p.member_id,
                        space_id,
                        role: p.role,
                        pubkey: p.pubkey.clone(),
                        wrapped_space_key: p.wrapped_space_key.clone(),
                        status: MemberStatus::Active,
                        added_at: ts,
                        revoked_at: None,
                    },
                );
                if let Some(s) = self.space.as_mut() {
                    s.members.push(p.member_id);
                }
            }
            EventPayload::MemberRevoked(p) => {
                if let Some(m) = self.members.get_mut(&p.member_id) {
                    m.status = MemberStatus::Revoked;
                    m.revoked_at = Some(ts);
                }
                if let Some(s) = self.space.as_mut() {
                    s.members.retain(|id| *id != p.member_id);
                }
            }
            EventPayload::MemoryProposed(p) => {
                let body = body_of(p, resolved);
                self.memories.insert(
                    p.memory_id,
                    Memory {
                        id: p.memory_id,
                        space_id,
                        memory_type: p.memory_type,
                        content: body.map(|b| b.content.clone()),
                        labels: body.map(|b| b.labels.clone()).unwrap_or_default(),
                        provenance: p.provenance.clone(),
                        confidence: p.confidence,
                        status: MemoryStatus::Proposed,
                        schema_version,
                        proposed_at: ts,
                        accepted_at: None,
                        forgotten_at: None,
                        forget_proposed: None,
                        forget_reason: None,
                    },
                );
            }
            EventPayload::MemoryAccepted(p) => {
                if let Some(m) = self.memories.get_mut(&p.memory_id) {
                    m.status = MemoryStatus::Accepted;
                    m.accepted_at = Some(ts);
                    if let Some(c) = &m.content {
                        ops.push(IndexOp::Upsert {
                            memory_id: m.id,
                            labels: m.labels.clone(),
                            text: c.clone(),
                        });
                    }
                }
            }
            EventPayload::MemoryForgotten(p) => {
                if let Some(m) = self.memories.get_mut(&p.memory_id) {
                    if m.status == MemoryStatus::Accepted {
                        ops.push(IndexOp::Remove { memory_id: m.id });
                    }
                    m.status = MemoryStatus::Forgotten;
                    m.forgotten_at = Some(ts);
                    m.forget_reason = p.reason;
                    m.content = None;
                    m.labels.clear();
                }
            }
            EventPayload::MemoryRejected(p) => {
                if let Some(m) = self.memories.get_mut(&p.memory_id) {
                    m.status = MemoryStatus::Rejected;
                    m.forgotten_at = Some(ts);
                    m.content = None;
                    m.labels.clear();
                }
            }
            EventPayload::GrantIssued(p) => {
                let ttl_ms = i64::try_from(p.ttl_secs)
                    .unwrap_or(i64::MAX)
                    .saturating_mul(1000);
                self.grants.insert(
                    p.grant_id,
                    Grant {
                        id: p.grant_id,
                        agent_id: p.agent_id,
                        space_id,
                        labels: p.labels.clone(),
                        ops: p.ops,
                        ttl_secs: p.ttl_secs,
                        expires_at: ts.saturating_add(ttl_ms),
                        limits: p.limits,
                        issued_by: p.issued_by,
                        status: GrantStatus::Active,
                        issued_at: ts,
                        revoked_at: None,
                        scope: p.scope,
                    },
                );
            }
            EventPayload::GrantRevoked(p) => {
                if let Some(g) = self.grants.get_mut(&p.grant_id) {
                    g.status = GrantStatus::Revoked;
                    g.revoked_at = Some(ts);
                }
            }
            EventPayload::PolicySet(p) => {
                if let Some(s) = self.space.as_mut() {
                    s.policies.insert(p.name.clone(), p.value.clone());
                }
            }
            EventPayload::ForgetProposed(p) => {
                if let Some(m) = self.memories.get_mut(&p.memory_id) {
                    m.forget_proposed = Some(ForgetProposal {
                        by: p.proposed_by,
                        at: ts,
                    });
                }
            }
        }
        self.head = seq;
        Ok(ops)
    }

    /// Decrypt and apply a stored event. `bodies` opens sealed memory bodies.
    pub fn apply_event(
        &mut self,
        event: &Event,
        keys: &(impl KeyResolver + ?Sized),
        migrations: &Migrations,
        bodies: &BodyResolver<'_>,
    ) -> Result<Vec<IndexOp>> {
        let payload = event.open(&self.space_id, keys, migrations)?;
        let resolved = match &payload {
            EventPayload::MemoryProposed(MemoryProposed {
                memory_id,
                body: MemoryBodyRef::Sealed(env),
                ..
            }) => bodies(memory_id, env),
            _ => None,
        };
        Ok(self.apply_with_body(
            event.seq,
            event.ts,
            event.schema_version,
            &payload,
            resolved.as_ref(),
        )?)
    }
}

/// Opens a sealed memory body; `None` if its object key is gone.
pub type BodyResolver<'a> = dyn Fn(&MemoryId, &Encrypted) -> Option<MemoryBody> + 'a;

/// A resolver for when no object keys are available.
pub fn no_bodies(_: &MemoryId, _: &Encrypted) -> Option<MemoryBody> {
    None
}

fn body_of<'a>(p: &'a MemoryProposed, resolved: Option<&'a MemoryBody>) -> Option<&'a MemoryBody> {
    match &p.body {
        MemoryBodyRef::Inline(b) => Some(b),
        MemoryBodyRef::Sealed(_) => resolved,
    }
}

/// Rebuild the state of `space` from scratch by replaying `events` (must start at seq 1).
pub fn replay<'a>(
    space: SpaceId,
    events: impl IntoIterator<Item = &'a Event>,
    keys: &(impl KeyResolver + ?Sized),
    migrations: &Migrations,
    bodies: &BodyResolver<'_>,
) -> Result<SpaceState> {
    let mut st = SpaceState::new(space);
    for e in events {
        st.apply_event(e, keys, migrations, bodies)?;
    }
    Ok(st)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::*;

    fn l(s: &str) -> Label {
        Label::new(s).expect("label")
    }

    fn created(space_id: SpaceId, kind: SpaceKind) -> EventPayload {
        EventPayload::SpaceCreated(SpaceCreated {
            space_id,
            kind,
            licence: Licence::Private,
        })
    }

    fn add(id: MemberId, role: Role) -> EventPayload {
        EventPayload::MemberAdded(MemberAdded {
            member_id: id,
            role,
            pubkey: None,
            wrapped_space_key: None,
        })
    }

    fn propose(id: MemoryId) -> EventPayload {
        EventPayload::MemoryProposed(MemoryProposed {
            memory_id: id,
            memory_type: MemoryType::Fact,
            body: MemoryBodyRef::Inline(MemoryBody {
                content: "likes tea".into(),
                labels: vec![l("food"), l("health")],
            }),
            provenance: Provenance {
                source: "manual".into(),
                actor: "me".into(),
                ts: 1,
                derivation: "verbatim".into(),
                origin_ref: None,
                supersedes: None,
            },
            confidence: 0.5,
        })
    }

    fn step(st: &mut SpaceState, p: EventPayload) -> Result<Vec<IndexOp>, ProjectionError> {
        let seq = st.head + 1;
        st.apply(seq, 1000 + seq as i64, 1, &p)
    }

    fn personal() -> (SpaceState, MemberId) {
        let mut st = SpaceState::new(SpaceId::new());
        let owner = MemberId::new();
        let c = created(st.space_id, SpaceKind::Personal);
        step(&mut st, c).expect("create");
        step(&mut st, add(owner, Role::Owner)).expect("owner");
        (st, owner)
    }

    #[test]
    fn space_lifecycle() {
        let (st, owner) = personal();
        let s = st.space.as_ref().expect("space");
        assert_eq!(s.licence, Licence::Private);
        assert_eq!(s.members, vec![owner]);
        assert_eq!(st.head, 2);
    }

    #[test]
    fn events_before_space_are_rejected() {
        let mut st = SpaceState::new(SpaceId::new());
        assert_eq!(
            step(&mut st, add(MemberId::new(), Role::Owner)),
            Err(ProjectionError::NoSpace)
        );
        let other = EventPayload::SpaceCreated(SpaceCreated {
            space_id: SpaceId::new(),
            kind: SpaceKind::Team,
            licence: Licence::Private,
        });
        assert_eq!(step(&mut st, other), Err(ProjectionError::NoSpace));
    }

    #[test]
    fn personal_space_has_one_member() {
        let (mut st, _) = personal();
        assert!(step(&mut st, add(MemberId::new(), Role::Member)).is_err());
        let c = created(st.space_id, SpaceKind::Personal);
        assert!(step(&mut st, c).is_err());
    }

    #[test]
    fn first_member_must_be_owner_and_last_owner_stays() {
        let mut st = SpaceState::new(SpaceId::new());
        let c = created(st.space_id, SpaceKind::Team);
        step(&mut st, c).expect("create");
        assert!(step(&mut st, add(MemberId::new(), Role::Member)).is_err());
        let o = MemberId::new();
        step(&mut st, add(o, Role::Owner)).expect("owner");
        let m = MemberId::new();
        step(&mut st, add(m, Role::Member)).expect("member");
        assert!(step(
            &mut st,
            EventPayload::MemberRevoked(MemberRevoked { member_id: o })
        )
        .is_err());
        step(
            &mut st,
            EventPayload::MemberRevoked(MemberRevoked { member_id: m }),
        )
        .expect("revoke");
        assert_eq!(st.members[&m].status, MemberStatus::Revoked);
        assert_eq!(st.space.as_ref().expect("s").members, vec![o]);
        assert!(step(
            &mut st,
            EventPayload::MemberRevoked(MemberRevoked { member_id: m })
        )
        .is_err());
    }

    #[test]
    fn memory_lifecycle_and_index_ops() {
        let (mut st, _) = personal();
        let id = MemoryId::new();
        assert!(step(&mut st, propose(id)).expect("propose").is_empty());
        assert!(step(&mut st, propose(id)).is_err());
        let ops = step(
            &mut st,
            EventPayload::MemoryAccepted(MemoryAccepted { memory_id: id }),
        )
        .expect("accept");
        assert!(matches!(&ops[..], [IndexOp::Upsert { memory_id, .. }] if *memory_id == id));
        assert_eq!(st.index_ops(), ops);
        assert!(step(
            &mut st,
            EventPayload::MemoryAccepted(MemoryAccepted { memory_id: id })
        )
        .is_err());
        let ops = step(
            &mut st,
            EventPayload::MemoryForgotten(MemoryForgotten {
                memory_id: id,
                reason: None,
            }),
        )
        .expect("forget");
        assert_eq!(ops, vec![IndexOp::Remove { memory_id: id }]);
        let m = &st.memories[&id];
        assert_eq!(m.status, MemoryStatus::Forgotten);
        assert!(m.content.is_none() && m.labels.is_empty());
        assert!(st.index_ops().is_empty());
        assert!(step(
            &mut st,
            EventPayload::MemoryForgotten(MemoryForgotten {
                memory_id: id,
                reason: None
            })
        )
        .is_err());
    }

    #[test]
    fn forgetting_a_proposed_memory_emits_no_index_op() {
        let (mut st, _) = personal();
        let id = MemoryId::new();
        step(&mut st, propose(id)).expect("propose");
        assert!(step(
            &mut st,
            EventPayload::MemoryForgotten(MemoryForgotten {
                memory_id: id,
                reason: None
            })
        )
        .expect("f")
        .is_empty());
    }

    #[test]
    fn memory_validation() {
        let (mut st, _) = personal();
        let bad = |f: &dyn Fn(&mut MemoryProposed)| {
            let mut p = match propose(MemoryId::new()) {
                EventPayload::MemoryProposed(p) => p,
                _ => unreachable!(),
            };
            f(&mut p);
            EventPayload::MemoryProposed(p)
        };
        assert!(step(&mut st, bad(&|p| p.confidence = 1.5)).is_err());
        assert!(step(&mut st, bad(&|p| p.confidence = f32::NAN)).is_err());
        let with_body =
            |b: MemoryBody| move |p: &mut MemoryProposed| p.body = MemoryBodyRef::Inline(b.clone());
        let l2 = vec![l("b"), l("a")];
        assert!(step(
            &mut st,
            bad(&with_body(MemoryBody {
                content: String::new(),
                labels: vec![]
            }))
        )
        .is_err());
        assert!(step(
            &mut st,
            bad(&with_body(MemoryBody {
                content: "x".into(),
                labels: l2
            }))
        )
        .is_err());
        assert!(step(&mut st, bad(&|p| p.provenance.actor.clear())).is_err());
        assert_eq!(st.head, 2, "rejected events must not advance head");
    }

    #[test]
    fn grant_lifecycle_and_validation() {
        let (mut st, owner) = personal();
        let g = GrantIssued {
            grant_id: GrantId::new(),
            agent_id: AgentId::new(),
            labels: vec![l("work")],
            ops: Ops {
                read: true,
                write: false,
                act: false,
            },
            ttl_secs: 60,
            limits: Limits::default(),
            issued_by: owner,
            scope: crate::model::GrantScope::Standing,
        };
        assert!(step(
            &mut st,
            EventPayload::GrantIssued(GrantIssued {
                labels: vec![],
                ..g.clone()
            })
        )
        .is_err());
        assert!(step(
            &mut st,
            EventPayload::GrantIssued(GrantIssued {
                ops: Ops::default(),
                ..g.clone()
            })
        )
        .is_err());
        assert!(step(
            &mut st,
            EventPayload::GrantIssued(GrantIssued {
                ttl_secs: 0,
                ..g.clone()
            })
        )
        .is_err());
        assert!(step(
            &mut st,
            EventPayload::GrantIssued(GrantIssued {
                issued_by: MemberId::new(),
                ..g.clone()
            })
        )
        .is_err());
        step(&mut st, EventPayload::GrantIssued(g.clone())).expect("issue");
        let gr = &st.grants[&g.grant_id];
        assert_eq!(gr.expires_at, gr.issued_at + 60_000);
        assert!(gr.is_live(gr.issued_at));
        assert!(!gr.is_live(gr.expires_at));
        step(
            &mut st,
            EventPayload::GrantRevoked(GrantRevoked {
                grant_id: g.grant_id,
            }),
        )
        .expect("revoke");
        assert!(!st.grants[&g.grant_id].is_live(0));
        assert!(step(
            &mut st,
            EventPayload::GrantRevoked(GrantRevoked {
                grant_id: g.grant_id
            })
        )
        .is_err());
    }

    #[test]
    fn huge_ttl_saturates() {
        let (mut st, owner) = personal();
        let g = GrantIssued {
            grant_id: GrantId::new(),
            agent_id: AgentId::new(),
            labels: vec![l("work")],
            ops: Ops {
                read: true,
                ..Ops::default()
            },
            ttl_secs: u64::MAX,
            limits: Limits::default(),
            issued_by: owner,
            scope: crate::model::GrantScope::Standing,
        };
        step(&mut st, EventPayload::GrantIssued(g.clone())).expect("issue");
        assert_eq!(st.grants[&g.grant_id].expires_at, i64::MAX);
    }

    #[test]
    fn policies() {
        let (mut st, _) = personal();
        let p = |n: &str| {
            EventPayload::PolicySet(PolicySet {
                name: n.into(),
                value: serde_json::json!({"auto_accept": false}),
            })
        };
        assert!(step(&mut st, p("Bad Name")).is_err());
        step(&mut st, p("review")).expect("policy");
        assert!(st
            .space
            .as_ref()
            .expect("s")
            .policies
            .contains_key("review"));
    }

    #[test]
    fn sequence_gaps_are_rejected() {
        let (mut st, _) = personal();
        assert!(st.apply(10, 0, 1, &propose(MemoryId::new())).is_err());
    }

    #[test]
    fn replay_matches_incremental() {
        let key = crate::keys::SealingKey::new([5u8; 32]).expect("k");
        let mut st = SpaceState::new(SpaceId::new());
        let mut events = Vec::new();
        let id = MemoryId::new();
        for p in [
            created(st.space_id, SpaceKind::Personal),
            add(MemberId::new(), Role::Owner),
            propose(id),
            EventPayload::MemoryAccepted(MemoryAccepted { memory_id: id }),
        ] {
            let seq = st.head + 1;
            let e = Event::seal(&st.space_id, seq, seq as i64, &p, &key).expect("seal");
            st.apply_event(&e, &key, &Migrations::current(), &no_bodies)
                .expect("apply");
            events.push(e);
        }
        let rebuilt = replay(
            st.space_id,
            &events,
            &key,
            &Migrations::current(),
            &no_bodies,
        )
        .expect("replay");
        assert_eq!(rebuilt, st);
    }

    #[test]
    fn sealed_body_is_projected_only_when_resolved() {
        let (mut st, _) = personal();
        let id = MemoryId::new();
        let mut p = match propose(id) {
            EventPayload::MemoryProposed(p) => p,
            _ => unreachable!(),
        };
        p.body = MemoryBodyRef::Sealed(Encrypted {
            v: 1,
            alg: 1,
            kid: [0; 16],
            nonce: vec![],
            ct: vec![],
        });
        let body = MemoryBody {
            content: "secret".into(),
            labels: vec![l("x")],
        };
        let mut shredded = st.clone();
        st.apply_with_body(
            3,
            0,
            2,
            &EventPayload::MemoryProposed(p.clone()),
            Some(&body),
        )
        .expect("resolved");
        assert_eq!(st.memories[&id].content.as_deref(), Some("secret"));
        shredded
            .apply(3, 0, 2, &EventPayload::MemoryProposed(p))
            .expect("unresolved");
        assert!(shredded.memories[&id].content.is_none());
        assert!(shredded.memories[&id].labels.is_empty());
    }
}
