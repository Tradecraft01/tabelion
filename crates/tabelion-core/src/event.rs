//! The event log: the source of truth (NEVER-BREAK §1).
//!
//! An [`Event`] carries cleartext metadata (`seq`, `ts`, `kind`, `schema_version`) and an
//! encrypted payload. The payload's plaintext is the JSON form of the per-kind struct in
//! [`EventPayload`]. The envelope's associated data binds the payload to its space, sequence
//! number, timestamp, kind and schema version, so ciphertext cannot be moved between events.
//!
//! Schema evolution: events are never rewritten. Readers upcast old payloads through a
//! [`Migrations`] chain at replay time, then decode at [`CURRENT_SCHEMA_VERSION`].

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::envelope::Encrypted;
use crate::error::{CoreError, Result};
use crate::ids::{AgentId, GrantId, MemberId, MemoryId, SpaceId};
use crate::keys::{KeyResolver, MemoryBody, SealingKey};
use crate::model::{
    ForgetReason, GrantScope, Label, Licence, Limits, MemoryType, Ops, Provenance, Role, SpaceKind,
};

/// Schema version written by this build.
///
/// - v1 (SPEC-01): `MemoryProposed` carries `content` and `labels` inline.
/// - v2 (SPEC-02, ADR-0006): they move into `body`, sealed under the memory's object key so
///   `forget` can crypto-shred them. v1 events are upcast by [`upcast_v1_to_v2`] on replay.
/// - v3 (SPEC-04 review, ADR-0010): adds the kind `ForgetProposed`. No existing payload
///   changes; [`upcast_v2_to_v3`] is the identity.
/// - v4 (SPEC-06b review, ADR-0012): `GrantIssued` gains an optional `scope` (absent =
///   standing); [`upcast_v3_to_v4`] is the identity.
/// - v5 (SPEC-05 review, ADR-0013): provenance gains `origin_ref` and `supersedes`;
///   `MemoryForgotten` gains an optional `reason`; new kind `MemoryRejected`.
///   [`upcast_v4_to_v5`] splits the v4 `import:<vendor>:<ref>` source string.
pub const CURRENT_SCHEMA_VERSION: u16 = 5;

/// One immutable entry in a space's log. `seq` is monotonic per space, starting at 1.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// Sequence number within the space (1-based, gap-free).
    pub seq: u64,
    /// Unix time in milliseconds.
    pub ts: i64,
    /// Event kind (cleartext, used for routing).
    pub kind: EventKind,
    /// Encrypted payload.
    pub payload: Encrypted,
    /// Payload schema version.
    pub schema_version: u16,
}

/// v1 event kinds. Names are part of the stored format; add new kinds, never rename.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EventKind {
    /// A space was created.
    SpaceCreated,
    /// A member joined a space.
    MemberAdded,
    /// A member was revoked.
    MemberRevoked,
    /// A memory was proposed.
    MemoryProposed,
    /// A proposed memory was accepted.
    MemoryAccepted,
    /// A memory was forgotten (tombstoned).
    MemoryForgotten,
    /// A grant was issued.
    GrantIssued,
    /// A grant was revoked.
    GrantRevoked,
    /// A policy value was set.
    PolicySet,
    /// An agent asked to forget a memory; pending owner review (v3).
    ForgetProposed,
    /// The owner rejected a proposed memory (v5): tombstoned and crypto-shredded.
    MemoryRejected,
}

impl EventKind {
    /// All kinds.
    pub const ALL: [EventKind; 11] = [
        EventKind::SpaceCreated,
        EventKind::MemberAdded,
        EventKind::MemberRevoked,
        EventKind::MemoryProposed,
        EventKind::MemoryAccepted,
        EventKind::MemoryForgotten,
        EventKind::GrantIssued,
        EventKind::GrantRevoked,
        EventKind::PolicySet,
        EventKind::ForgetProposed,
        EventKind::MemoryRejected,
    ];

    /// Stable storage name.
    pub fn as_str(&self) -> &'static str {
        match self {
            EventKind::SpaceCreated => "SpaceCreated",
            EventKind::MemberAdded => "MemberAdded",
            EventKind::MemberRevoked => "MemberRevoked",
            EventKind::MemoryProposed => "MemoryProposed",
            EventKind::MemoryAccepted => "MemoryAccepted",
            EventKind::MemoryForgotten => "MemoryForgotten",
            EventKind::GrantIssued => "GrantIssued",
            EventKind::GrantRevoked => "GrantRevoked",
            EventKind::PolicySet => "PolicySet",
            EventKind::ForgetProposed => "ForgetProposed",
            EventKind::MemoryRejected => "MemoryRejected",
        }
    }

    /// Parse a stable storage name.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// Payload of `SpaceCreated`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceCreated {
    /// The new space's id (must equal the log's space).
    pub space_id: SpaceId,
    /// Kind of space.
    pub kind: SpaceKind,
    /// Licence (default private).
    #[serde(default)]
    pub licence: Licence,
}

/// Payload of `MemberAdded`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberAdded {
    /// New member id.
    pub member_id: MemberId,
    /// Role.
    pub role: Role,
    /// Member public key (populated from SPEC-02).
    #[serde(default)]
    pub pubkey: Option<Vec<u8>>,
    /// Space key wrapped for this member (populated from SPEC-02).
    #[serde(default)]
    pub wrapped_space_key: Option<Vec<u8>>,
}

/// Payload of `MemberRevoked`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberRevoked {
    /// Revoked member.
    pub member_id: MemberId,
}

/// Where a memory's body lives.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryBodyRef {
    /// Inline body: only produced by upcasting v1 events. Cannot be crypto-shredded.
    Inline(MemoryBody),
    /// Body sealed under the memory's object key (v2).
    Sealed(Encrypted),
}

/// Payload of `MemoryProposed` (v2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryProposed {
    /// New memory id.
    pub memory_id: MemoryId,
    /// Memory type.
    pub memory_type: MemoryType,
    /// Provenance (NEVER-BREAK §9; kept outside the shreddable body).
    pub provenance: Provenance,
    /// Confidence in `[0, 1]`.
    pub confidence: f32,
    /// Content and labels.
    pub body: MemoryBodyRef,
}

/// Payload of `MemoryAccepted`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryAccepted {
    /// Accepted memory.
    pub memory_id: MemoryId,
}

/// Payload of `MemoryForgotten`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryForgotten {
    /// Forgotten memory.
    pub memory_id: MemoryId,
    /// Why, when not a plain forget (v5; absent before).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ForgetReason>,
}

/// Payload of `MemoryRejected` (v5): the owner rejected a proposed memory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryRejected {
    /// Rejected (proposed) memory.
    pub memory_id: MemoryId,
}

/// Payload of `ForgetProposed` (v3): an agent asked to forget a memory it did not create under
/// its current grant. The owner approves by forgetting it (`MemoryForgotten`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgetProposed {
    /// Memory to forget.
    pub memory_id: MemoryId,
    /// Requesting agent.
    pub proposed_by: AgentId,
}

/// Payload of `GrantIssued`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantIssued {
    /// New grant id.
    pub grant_id: GrantId,
    /// Agent the grant is for.
    pub agent_id: AgentId,
    /// Labels in scope (non-empty, sorted, de-duplicated).
    pub labels: Vec<Label>,
    /// Permitted operations (at least one).
    pub ops: Ops,
    /// Time to live in seconds (> 0).
    pub ttl_secs: u64,
    /// Limits.
    pub limits: Limits,
    /// Member who issued it (active owner or admin).
    pub issued_by: MemberId,
    /// Standing (absent before v4) or session ("allow once").
    #[serde(default, skip_serializing_if = "GrantScope::is_standing")]
    pub scope: GrantScope,
}

/// Payload of `GrantRevoked`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantRevoked {
    /// Revoked grant.
    pub grant_id: GrantId,
}

/// Payload of `PolicySet`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicySet {
    /// Policy name (label charset).
    pub name: String,
    /// Policy value (opaque JSON; interpreted by the door's policy engine).
    pub value: serde_json::Value,
}

/// Decrypted, decoded event payload.
#[derive(Clone, Debug, PartialEq)]
pub enum EventPayload {
    /// See [`SpaceCreated`].
    SpaceCreated(SpaceCreated),
    /// See [`MemberAdded`].
    MemberAdded(MemberAdded),
    /// See [`MemberRevoked`].
    MemberRevoked(MemberRevoked),
    /// See [`MemoryProposed`].
    MemoryProposed(MemoryProposed),
    /// See [`MemoryAccepted`].
    MemoryAccepted(MemoryAccepted),
    /// See [`MemoryForgotten`].
    MemoryForgotten(MemoryForgotten),
    /// See [`GrantIssued`].
    GrantIssued(GrantIssued),
    /// See [`GrantRevoked`].
    GrantRevoked(GrantRevoked),
    /// See [`PolicySet`].
    PolicySet(PolicySet),
    /// See [`ForgetProposed`].
    ForgetProposed(ForgetProposed),
    /// See [`MemoryRejected`].
    MemoryRejected(MemoryRejected),
}

impl EventPayload {
    /// Kind of this payload.
    pub fn kind(&self) -> EventKind {
        match self {
            EventPayload::SpaceCreated(_) => EventKind::SpaceCreated,
            EventPayload::MemberAdded(_) => EventKind::MemberAdded,
            EventPayload::MemberRevoked(_) => EventKind::MemberRevoked,
            EventPayload::MemoryProposed(_) => EventKind::MemoryProposed,
            EventPayload::MemoryAccepted(_) => EventKind::MemoryAccepted,
            EventPayload::MemoryForgotten(_) => EventKind::MemoryForgotten,
            EventPayload::GrantIssued(_) => EventKind::GrantIssued,
            EventPayload::GrantRevoked(_) => EventKind::GrantRevoked,
            EventPayload::PolicySet(_) => EventKind::PolicySet,
            EventPayload::ForgetProposed(_) => EventKind::ForgetProposed,
            EventPayload::MemoryRejected(_) => EventKind::MemoryRejected,
        }
    }

    fn to_json(&self) -> serde_json::Result<Vec<u8>> {
        match self {
            EventPayload::SpaceCreated(p) => serde_json::to_vec(p),
            EventPayload::MemberAdded(p) => serde_json::to_vec(p),
            EventPayload::MemberRevoked(p) => serde_json::to_vec(p),
            EventPayload::MemoryProposed(p) => serde_json::to_vec(p),
            EventPayload::MemoryAccepted(p) => serde_json::to_vec(p),
            EventPayload::MemoryForgotten(p) => serde_json::to_vec(p),
            EventPayload::GrantIssued(p) => serde_json::to_vec(p),
            EventPayload::GrantRevoked(p) => serde_json::to_vec(p),
            EventPayload::PolicySet(p) => serde_json::to_vec(p),
            EventPayload::ForgetProposed(p) => serde_json::to_vec(p),
            EventPayload::MemoryRejected(p) => serde_json::to_vec(p),
        }
    }

    /// Decode a payload already upcast to [`CURRENT_SCHEMA_VERSION`].
    pub fn from_value(kind: EventKind, v: serde_json::Value) -> serde_json::Result<Self> {
        fn d<T: DeserializeOwned>(v: serde_json::Value) -> serde_json::Result<T> {
            serde_json::from_value(v)
        }
        Ok(match kind {
            EventKind::SpaceCreated => EventPayload::SpaceCreated(d(v)?),
            EventKind::MemberAdded => EventPayload::MemberAdded(d(v)?),
            EventKind::MemberRevoked => EventPayload::MemberRevoked(d(v)?),
            EventKind::MemoryProposed => EventPayload::MemoryProposed(d(v)?),
            EventKind::MemoryAccepted => EventPayload::MemoryAccepted(d(v)?),
            EventKind::MemoryForgotten => EventPayload::MemoryForgotten(d(v)?),
            EventKind::GrantIssued => EventPayload::GrantIssued(d(v)?),
            EventKind::GrantRevoked => EventPayload::GrantRevoked(d(v)?),
            EventKind::PolicySet => EventPayload::PolicySet(d(v)?),
            EventKind::ForgetProposed => EventPayload::ForgetProposed(d(v)?),
            EventKind::MemoryRejected => EventPayload::MemoryRejected(d(v)?),
        })
    }
}

/// Associated data binding a payload to its position in the log.
fn event_ad(space: &SpaceId, seq: u64, ts: i64, kind: EventKind, schema_version: u16) -> Vec<u8> {
    let name = kind.as_str().as_bytes();
    let mut ad = Vec::with_capacity(16 + 16 + 8 + 8 + 2 + name.len() + 2);
    ad.extend_from_slice(b"tabelion.event\x00\x01");
    ad.extend_from_slice(space.as_bytes());
    ad.extend_from_slice(&seq.to_be_bytes());
    ad.extend_from_slice(&ts.to_be_bytes());
    ad.extend_from_slice(&schema_version.to_be_bytes());
    // Name length is bounded by EventKind; `as` is lossless here.
    ad.extend_from_slice(&(name.len() as u16).to_be_bytes());
    ad.extend_from_slice(name);
    ad
}

impl Event {
    /// Encrypt `payload` into a new event at `seq` for `space` using the current schema version.
    pub fn seal(
        space: &SpaceId,
        seq: u64,
        ts: i64,
        payload: &EventPayload,
        key: &SealingKey,
    ) -> Result<Self> {
        let kind = payload.kind();
        let schema_version = CURRENT_SCHEMA_VERSION;
        let pt = Zeroizing::new(payload.to_json().map_err(|_| CoreError::Codec {
            kind,
            schema_version,
        })?);
        let ad = event_ad(space, seq, ts, kind, schema_version);
        let payload = Encrypted::seal(key, &pt, &ad)?;
        Ok(Self {
            seq,
            ts,
            kind,
            payload,
            schema_version,
        })
    }

    /// Decrypt the payload to its raw JSON value at the event's own schema version.
    pub fn open_raw(
        &self,
        space: &SpaceId,
        keys: &(impl KeyResolver + ?Sized),
    ) -> Result<serde_json::Value> {
        let ad = event_ad(space, self.seq, self.ts, self.kind, self.schema_version);
        let pt = self.payload.open(keys, &ad)?;
        serde_json::from_slice(&pt).map_err(|_| CoreError::Codec {
            kind: self.kind,
            schema_version: self.schema_version,
        })
    }

    /// Decrypt, upcast through `migrations`, and decode the payload.
    pub fn open(
        &self,
        space: &SpaceId,
        keys: &(impl KeyResolver + ?Sized),
        migrations: &Migrations,
    ) -> Result<EventPayload> {
        let raw = self.open_raw(space, keys)?;
        let v = migrations.upcast(self.kind, self.schema_version, raw)?;
        EventPayload::from_value(self.kind, v).map_err(|_| CoreError::Codec {
            kind: self.kind,
            schema_version: migrations.target(),
        })
    }
}

/// A single upcast step from `from` to `from + 1`.
pub type MigrationFn = fn(EventKind, serde_json::Value) -> Result<serde_json::Value>;

/// Ordered chain of payload migrations. Replays are the only migration mechanism (NEVER-BREAK §1).
#[derive(Clone, Debug)]
pub struct Migrations {
    target: u16,
    steps: Vec<(u16, MigrationFn)>,
}

impl Default for Migrations {
    fn default() -> Self {
        Self::current()
    }
}

impl Migrations {
    /// The chain used by this build: v1 → v2 → v3 → v4 → v5.
    pub fn current() -> Self {
        Self::new(CURRENT_SCHEMA_VERSION)
            .with_step(1, upcast_v1_to_v2)
            .with_step(2, upcast_v2_to_v3)
            .with_step(3, upcast_v3_to_v4)
            .with_step(4, upcast_v4_to_v5)
    }

    /// Build a chain targeting `target`. Used by future schema bumps and fixture tests.
    pub fn new(target: u16) -> Self {
        Self {
            target,
            steps: Vec::new(),
        }
    }

    /// Register a step upgrading payloads from version `from` to `from + 1`.
    pub fn with_step(mut self, from: u16, f: MigrationFn) -> Self {
        self.steps.retain(|(v, _)| *v != from);
        self.steps.push((from, f));
        self
    }

    /// Target schema version.
    pub fn target(&self) -> u16 {
        self.target
    }

    /// Upcast `v` (at `version`) to the target version.
    pub fn upcast(
        &self,
        kind: EventKind,
        version: u16,
        mut v: serde_json::Value,
    ) -> Result<serde_json::Value> {
        if version == 0 || version > self.target {
            return Err(CoreError::UnsupportedSchemaVersion {
                found: version,
                supported: self.target,
            });
        }
        let mut cur = version;
        while cur < self.target {
            let step = self
                .steps
                .iter()
                .find(|(from, _)| *from == cur)
                .map(|(_, f)| *f)
                .ok_or(CoreError::UnsupportedSchemaVersion {
                    found: version,
                    supported: self.target,
                })?;
            v = step(kind, v)?;
            cur += 1;
        }
        Ok(v)
    }
}

/// v4 → v5: a `MemoryProposed` whose provenance source is `import:<vendor>:<ref>` (SPEC-05 on
/// a v4 build) gets `source: import:<vendor>` and `origin_ref: <ref>`. Everything else is
/// unchanged (the new fields are optional).
pub fn upcast_v4_to_v5(kind: EventKind, mut v: serde_json::Value) -> Result<serde_json::Value> {
    if kind != EventKind::MemoryProposed {
        return Ok(v);
    }
    let Some(p) = v.get_mut("provenance") else {
        return Ok(v);
    };
    let Ok(mut prov) = serde_json::from_value::<Provenance>(p.clone()) else {
        return Ok(v);
    };
    if prov.split_legacy_import() {
        *p = serde_json::to_value(&prov).map_err(|_| CoreError::Codec {
            kind,
            schema_version: 4,
        })?;
    }
    Ok(v)
}

/// v3 → v4: identity. v4 only adds the optional `GrantIssued.scope` (absent = standing).
pub fn upcast_v3_to_v4(_kind: EventKind, v: serde_json::Value) -> Result<serde_json::Value> {
    Ok(v)
}

/// v2 → v3: identity. v3 only adds the kind `ForgetProposed`; no v2 payload changes.
pub fn upcast_v2_to_v3(_kind: EventKind, v: serde_json::Value) -> Result<serde_json::Value> {
    Ok(v)
}

/// v1 → v2: move `content` and `labels` of `MemoryProposed` into `body.inline`.
pub fn upcast_v1_to_v2(kind: EventKind, mut v: serde_json::Value) -> Result<serde_json::Value> {
    if kind != EventKind::MemoryProposed {
        return Ok(v);
    }
    let codec = || CoreError::Codec {
        kind,
        schema_version: 1,
    };
    let obj = v.as_object_mut().ok_or_else(codec)?;
    let content = obj.remove("content").ok_or_else(codec)?;
    let labels = obj.remove("labels").ok_or_else(codec)?;
    obj.insert(
        "body".into(),
        serde_json::json!({ "inline": { "content": content, "labels": labels } }),
    );
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> SealingKey {
        SealingKey::new([3u8; 32]).expect("key")
    }

    fn payload() -> EventPayload {
        EventPayload::MemoryAccepted(MemoryAccepted {
            memory_id: MemoryId::new(),
        })
    }

    #[test]
    fn kind_names_roundtrip() {
        for k in EventKind::ALL {
            assert_eq!(EventKind::parse(k.as_str()), Some(k));
        }
        assert_eq!(EventKind::parse("Nope"), None);
    }

    #[test]
    fn seal_open_roundtrip() {
        let s = SpaceId::new();
        let p = payload();
        let e = Event::seal(&s, 1, 42, &p, &key()).expect("seal");
        assert_eq!(e.kind, EventKind::MemoryAccepted);
        assert_eq!(e.schema_version, CURRENT_SCHEMA_VERSION);
        assert_eq!(e.open(&s, &key(), &Migrations::current()).expect("open"), p);
    }

    #[test]
    fn payload_is_bound_to_position() {
        let s = SpaceId::new();
        let e = Event::seal(&s, 1, 42, &payload(), &key()).expect("seal");
        let m = Migrations::current();
        let mut moved = e.clone();
        moved.seq = 2;
        assert!(moved.open(&s, &key(), &m).is_err());
        let mut retimed = e.clone();
        retimed.ts = 43;
        assert!(retimed.open(&s, &key(), &m).is_err());
        let mut rekinded = e.clone();
        rekinded.kind = EventKind::MemoryForgotten;
        assert!(rekinded.open(&s, &key(), &m).is_err());
        assert!(e.open(&SpaceId::new(), &key(), &m).is_err());
    }

    #[test]
    fn newer_schema_is_rejected() {
        let s = SpaceId::new();
        let mut e = Event::seal(&s, 1, 0, &payload(), &key()).expect("seal");
        e.schema_version = CURRENT_SCHEMA_VERSION + 1;
        // AD mismatch fires first; check upcast directly too.
        assert!(e.open(&s, &key(), &Migrations::current()).is_err());
        let err = Migrations::current()
            .upcast(
                EventKind::PolicySet,
                CURRENT_SCHEMA_VERSION + 1,
                serde_json::Value::Null,
            )
            .expect_err("must fail");
        assert!(matches!(
            err,
            CoreError::UnsupportedSchemaVersion { found, supported }
                if found == CURRENT_SCHEMA_VERSION + 1 && supported == CURRENT_SCHEMA_VERSION
        ));
    }

    #[test]
    fn missing_step_is_an_error() {
        let m = Migrations::new(3).with_step(1, |_, v| Ok(v));
        assert!(m
            .upcast(EventKind::PolicySet, 1, serde_json::Value::Null)
            .is_err());
        let m = m.with_step(2, |_, v| Ok(v));
        assert!(m
            .upcast(EventKind::PolicySet, 1, serde_json::Value::Null)
            .is_ok());
        assert_eq!(m.target(), 3);
        assert_eq!(Migrations::default().target(), CURRENT_SCHEMA_VERSION);
    }

    #[test]
    fn v1_memory_proposed_upcasts_to_inline_body() {
        let id = MemoryId::new();
        let v1 = serde_json::json!({
            "memory_id": id, "memory_type": "fact", "content": "tea", "labels": ["food"],
            "provenance": {"source": "s", "actor": "a", "ts": 1, "derivation": "verbatim"},
            "confidence": 0.5
        });
        let v2 = Migrations::current()
            .upcast(EventKind::MemoryProposed, 1, v1)
            .expect("upcast");
        let p = EventPayload::from_value(EventKind::MemoryProposed, v2).expect("decode");
        let EventPayload::MemoryProposed(p) = p else {
            panic!("kind")
        };
        assert_eq!(p.memory_id, id);
        assert_eq!(
            p.body,
            MemoryBodyRef::Inline(MemoryBody {
                content: "tea".into(),
                labels: vec![Label::new("food").expect("l")]
            })
        );
        assert!(upcast_v1_to_v2(EventKind::MemoryProposed, serde_json::json!({})).is_err());
        assert_eq!(
            upcast_v1_to_v2(EventKind::PolicySet, serde_json::json!(1)).expect("noop"),
            serde_json::json!(1)
        );
    }

    #[test]
    fn member_added_accepts_missing_optional_fields() {
        let id = MemberId::new();
        let v = serde_json::json!({"member_id": id, "role": "owner"});
        let p = EventPayload::from_value(EventKind::MemberAdded, v).expect("decode");
        assert_eq!(
            p,
            EventPayload::MemberAdded(MemberAdded {
                member_id: id,
                role: Role::Owner,
                pubkey: None,
                wrapped_space_key: None
            })
        );
    }
}
