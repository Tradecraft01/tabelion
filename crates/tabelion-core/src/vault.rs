//! The vault: commands become events, events become projections.
//!
//! Every mutation goes through [`Vault::commit`]: validate against the projection → seal → append
//! → apply → update the search index. Nothing writes projection tables directly.

use std::collections::BTreeMap;
use std::path::Path;

use zeroize::Zeroizing;

use crate::envelope::Encrypted;
use crate::error::{CoreError, Result};
use crate::event::*;
use crate::ids::{AgentId, GrantId, MemberId, MemoryId, SpaceId};
use crate::key::{PayloadKey, VaultKey};
use crate::model::{
    normalize_labels, Label, Licence, Limits, MemoryType, Ops, Provenance, Role, SpaceKind,
};
use crate::projection::{Memory, MemoryStatus, SpaceState};
use crate::store::{Snapshot, Store};

/// Input for [`Vault::propose_memory`].
#[derive(Clone, Debug)]
pub struct NewMemory {
    /// Type.
    pub memory_type: MemoryType,
    /// Text.
    pub content: String,
    /// Labels (normalised on write).
    pub labels: Vec<Label>,
    /// Provenance.
    pub provenance: Provenance,
    /// Confidence in `[0, 1]`.
    pub confidence: f32,
}

/// Input for [`Vault::issue_grant`].
#[derive(Clone, Debug)]
pub struct NewGrant {
    /// Agent.
    pub agent_id: AgentId,
    /// Labels (non-empty; normalised on write).
    pub labels: Vec<Label>,
    /// Operations.
    pub ops: Ops,
    /// Time to live in seconds.
    pub ttl_secs: u64,
    /// Limits.
    pub limits: Limits,
    /// Issuing member (owner or admin).
    pub issued_by: MemberId,
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn snapshot_ad(space: &SpaceId, seq: u64) -> Vec<u8> {
    let mut ad = Vec::with_capacity(48);
    ad.extend_from_slice(b"tabelion.snapshot\x00\x01");
    ad.extend_from_slice(space.as_bytes());
    ad.extend_from_slice(&seq.to_be_bytes());
    ad
}

/// An open vault over a [`Store`].
pub struct Vault<S: Store> {
    store: S,
    key: PayloadKey,
    migrations: Migrations,
    personal: SpaceId,
    owner: MemberId,
    spaces: BTreeMap<SpaceId, SpaceState>,
}

impl<S: Store> std::fmt::Debug for Vault<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vault")
            .field("personal", &self.personal)
            .field("spaces", &self.spaces.len())
            .finish_non_exhaustive()
    }
}

impl<S: Store> Vault<S> {
    /// Initialise an empty store: creates the personal space with one owner member.
    pub async fn init(mut store: S, key: &VaultKey) -> Result<Self> {
        if !store.spaces().await?.is_empty() {
            return Err(CoreError::AlreadyInitialised);
        }
        let pk = key.payload_key()?;
        let space = SpaceId::new();
        let owner = MemberId::new();
        let ts = now_millis();
        let payloads = [
            EventPayload::SpaceCreated(SpaceCreated {
                space_id: space,
                kind: SpaceKind::Personal,
                licence: Licence::Private,
            }),
            EventPayload::MemberAdded(MemberAdded {
                member_id: owner,
                role: Role::Owner,
                pubkey: None,
                wrapped_space_key: None,
            }),
        ];
        let mut state = SpaceState::new(space);
        let mut events = Vec::with_capacity(payloads.len());
        for p in &payloads {
            let seq = state.head + 1;
            state.apply(seq, ts, CURRENT_SCHEMA_VERSION, p)?;
            events.push(Event::seal(&space, seq, ts, p, &pk)?);
        }
        store.append(&space, &events).await?;
        store.apply_index(&space, state.head, &[]).await?;
        tracing::info!(space = %space, "vault initialised");
        let mut spaces = BTreeMap::new();
        spaces.insert(space, state);
        Ok(Self {
            store,
            key: pk,
            migrations: Migrations::current(),
            personal: space,
            owner,
            spaces,
        })
    }

    /// Open an initialised store: load snapshots, replay the tail, repair a stale index.
    pub async fn open(store: S, key: &VaultKey) -> Result<Self> {
        Self::open_with_migrations(store, key, Migrations::current()).await
    }

    /// [`Vault::open`] with an explicit migration chain (schema upgrades, fixture tests).
    pub async fn open_with_migrations(
        mut store: S,
        key: &VaultKey,
        migrations: Migrations,
    ) -> Result<Self> {
        let pk = key.payload_key()?;
        let mut spaces = BTreeMap::new();
        for space in store.spaces().await? {
            let mut state = match store.load_snapshot(&space).await? {
                Some(snap) => Self::decode_snapshot(&space, &snap, &pk).unwrap_or_else(|e| {
                    tracing::warn!(space = %space, error = %e, "snapshot unusable; replaying from scratch");
                    SpaceState::new(space)
                }),
                None => SpaceState::new(space),
            };
            for e in store.read_from(&space, state.head + 1).await? {
                state.apply_event(&e, &pk, &migrations)?;
            }
            if store.index_seq(&space).await? != state.head {
                tracing::info!(space = %space, "search index stale; rebuilding");
                store.reset_index(&space).await?;
                store
                    .apply_index(&space, state.head, &state.index_ops())
                    .await?;
            }
            spaces.insert(space, state);
        }
        let (personal, owner) = spaces
            .values()
            .find_map(|st| {
                let s = st
                    .space
                    .as_ref()
                    .filter(|s| s.kind == SpaceKind::Personal)?;
                let owner = s
                    .members
                    .iter()
                    .find(|m| st.members.get(m).is_some_and(|m| m.role == Role::Owner))?;
                Some((s.id, *owner))
            })
            .ok_or(CoreError::NotInitialised)?;
        Ok(Self {
            store,
            key: pk,
            migrations,
            personal,
            owner,
            spaces,
        })
    }

    fn decode_snapshot(space: &SpaceId, snap: &Snapshot, pk: &PayloadKey) -> Result<SpaceState> {
        let pt = snap.state.open(pk, &snapshot_ad(space, snap.seq))?;
        let st: SpaceState = serde_json::from_slice(&pt).map_err(|_| CoreError::SnapshotCodec)?;
        if st.space_id != *space || st.head != snap.seq {
            return Err(CoreError::SnapshotCodec);
        }
        Ok(st)
    }

    /// The personal space created at `init()`.
    pub fn personal_space(&self) -> SpaceId {
        self.personal
    }

    /// The owner member of the personal space.
    pub fn owner(&self) -> MemberId {
        self.owner
    }

    /// Projected state of `space`.
    pub fn state(&self, space: &SpaceId) -> Option<&SpaceState> {
        self.spaces.get(space)
    }

    /// All loaded space states.
    pub fn states(&self) -> impl Iterator<Item = &SpaceState> {
        self.spaces.values()
    }

    /// Borrow the underlying store.
    pub fn store(&self) -> &S {
        &self.store
    }

    /// Consume the vault, returning the store.
    pub fn into_store(self) -> S {
        self.store
    }

    /// Validate, seal, append, project and index one event. Returns its `seq`.
    async fn commit(&mut self, space: &SpaceId, payload: EventPayload) -> Result<u64> {
        let state = self.spaces.get_mut(space).ok_or(CoreError::UnknownSpace)?;
        state.validate(&payload)?;
        let seq = state.head + 1;
        let ts = now_millis();
        let event = Event::seal(space, seq, ts, &payload, &self.key)?;
        self.store
            .append(space, std::slice::from_ref(&event))
            .await?;
        let ops = state.apply(seq, ts, event.schema_version, &payload)?;
        // A failure here leaves the index behind the log; `open()` detects and repairs it.
        self.store.apply_index(space, seq, &ops).await?;
        tracing::debug!(space = %space, seq, kind = event.kind.as_str(), "event committed");
        Ok(seq)
    }

    /// Add a member to `space`. Personal spaces accept exactly one member (the owner).
    pub async fn add_member(
        &mut self,
        space: &SpaceId,
        role: Role,
        pubkey: Option<Vec<u8>>,
    ) -> Result<MemberId> {
        let id = MemberId::new();
        self.commit(
            space,
            EventPayload::MemberAdded(MemberAdded {
                member_id: id,
                role,
                pubkey,
                wrapped_space_key: None,
            }),
        )
        .await?;
        Ok(id)
    }

    /// Revoke a member.
    pub async fn revoke_member(&mut self, space: &SpaceId, member_id: MemberId) -> Result<u64> {
        self.commit(
            space,
            EventPayload::MemberRevoked(MemberRevoked { member_id }),
        )
        .await
    }

    /// Propose a memory (enters the review queue as `Proposed`).
    pub async fn propose_memory(&mut self, space: &SpaceId, m: NewMemory) -> Result<MemoryId> {
        let id = MemoryId::new();
        self.commit(
            space,
            EventPayload::MemoryProposed(MemoryProposed {
                memory_id: id,
                memory_type: m.memory_type,
                content: m.content,
                labels: normalize_labels(m.labels),
                provenance: m.provenance,
                confidence: m.confidence,
            }),
        )
        .await?;
        Ok(id)
    }

    /// Accept a proposed memory (makes it searchable).
    pub async fn accept_memory(&mut self, space: &SpaceId, memory_id: MemoryId) -> Result<u64> {
        self.commit(
            space,
            EventPayload::MemoryAccepted(MemoryAccepted { memory_id }),
        )
        .await
    }

    /// Forget a memory: tombstone event; content and labels leave the projection and the index.
    pub async fn forget_memory(&mut self, space: &SpaceId, memory_id: MemoryId) -> Result<u64> {
        self.commit(
            space,
            EventPayload::MemoryForgotten(MemoryForgotten { memory_id }),
        )
        .await
    }

    /// Issue a grant.
    pub async fn issue_grant(&mut self, space: &SpaceId, g: NewGrant) -> Result<GrantId> {
        let id = GrantId::new();
        self.commit(
            space,
            EventPayload::GrantIssued(GrantIssued {
                grant_id: id,
                agent_id: g.agent_id,
                labels: normalize_labels(g.labels),
                ops: g.ops,
                ttl_secs: g.ttl_secs,
                limits: g.limits,
                issued_by: g.issued_by,
            }),
        )
        .await?;
        Ok(id)
    }

    /// Revoke a grant.
    pub async fn revoke_grant(&mut self, space: &SpaceId, grant_id: GrantId) -> Result<u64> {
        self.commit(space, EventPayload::GrantRevoked(GrantRevoked { grant_id }))
            .await
    }

    /// Set a policy value on `space`.
    pub async fn set_policy(
        &mut self,
        space: &SpaceId,
        name: &str,
        value: serde_json::Value,
    ) -> Result<u64> {
        self.commit(
            space,
            EventPayload::PolicySet(PolicySet {
                name: name.to_owned(),
                value,
            }),
        )
        .await
    }

    /// Discard all projections and the search index and rebuild them by replaying every log
    /// from seq 1.
    pub async fn rebuild(&mut self) -> Result<()> {
        let mut rebuilt = BTreeMap::new();
        for space in self.store.spaces().await? {
            let events = self.store.read_from(&space, 1).await?;
            let state = crate::projection::replay(space, &events, &self.key, &self.migrations)?;
            self.store.reset_index(&space).await?;
            self.store
                .apply_index(&space, state.head, &state.index_ops())
                .await?;
            rebuilt.insert(space, state);
        }
        tracing::info!(spaces = rebuilt.len(), "projections rebuilt");
        self.spaces = rebuilt;
        Ok(())
    }

    /// Persist an encrypted snapshot of every space's projection.
    pub async fn snapshot(&mut self) -> Result<()> {
        for (space, state) in &self.spaces {
            let pt =
                Zeroizing::new(serde_json::to_vec(state).map_err(|_| CoreError::SnapshotCodec)?);
            let enc = Encrypted::seal(&self.key, &pt, &snapshot_ad(space, state.head))?;
            self.store
                .save_snapshot(
                    space,
                    &Snapshot {
                        seq: state.head,
                        state: enc,
                    },
                )
                .await?;
        }
        Ok(())
    }

    /// Search accepted memories in `space` carrying all `labels` and matching `text`.
    pub async fn search(
        &self,
        space: &SpaceId,
        labels: &[Label],
        text: &str,
        limit: usize,
    ) -> Result<Vec<&Memory>> {
        let state = self.spaces.get(space).ok_or(CoreError::UnknownSpace)?;
        let ids = self.store.search(space, labels, text, limit).await?;
        Ok(ids
            .iter()
            .filter_map(|id| state.memories.get(id))
            .filter(|m| m.status == MemoryStatus::Accepted)
            .collect())
    }

    /// Export accepted memories of `space` as Markdown, one file per memory. Returns the count.
    pub fn export_markdown(&self, space: &SpaceId, dir: &Path) -> Result<usize> {
        let state = self.spaces.get(space).ok_or(CoreError::UnknownSpace)?;
        crate::export::export_markdown(state, dir)
    }
}
