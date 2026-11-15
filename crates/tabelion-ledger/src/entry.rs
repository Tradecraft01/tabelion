//! Ledger entries and their canonical serialization — FROZEN FORMAT, NEVER-BREAK §3.
//!
//! An entry is a CBOR map with unsigned-integer keys (RFC 8949 §4.2 deterministic encoding):
//!
//! | key | field          | CBOR type                         |
//! |-----|----------------|-----------------------------------|
//! | 0   | `seq`          | uint                              |
//! | 1   | `ts`           | int (unix milliseconds)           |
//! | 2   | `actor`        | array `[kind: uint, id: bstr(16)]`|
//! | 3   | `op`           | uint (op code)                    |
//! | 4   | `object_ids`   | array of bstr(16)                 |
//! | 5   | `content_hash` | bstr(32)                          |
//! | 6   | `prev_hash`    | bstr(32)                          |
//! | 7   | `sig`          | bstr(64)                          |
//!
//! `hash(entry) = SHA-256(canonical CBOR of keys 0..=6)`; `sig = Ed25519(hash)`;
//! `entry[n].prev_hash = hash(entry[n-1])`. Codes are append-only: never renumber.
//! `tests/fixtures/ledger_v1*.{tlc,jsonl}` pin this format; CI fails on any change.

use libsodium_rs::crypto_hash::sha256;

use crate::cbor::{self, DecodeError, Decoder, Value};

/// 16-byte object/actor id (UUID bytes). The ledger stores ids only, never content or labels.
pub type Id = [u8; 16];
/// SHA-256 digest.
pub type Hash = [u8; 32];
/// Ed25519 signature.
pub type Sig = [u8; 64];
/// Ed25519 public key.
pub type PublicKey = [u8; 32];

/// Reserved object id marking `clock_adjusted = true` when it is the last element of
/// `object_ids`: the writer raised `ts` so timestamps never decrease (ADR-0008 §9). Frozen.
/// Not an RFC 9562 UUID (byte 8 lacks the variant bits), so no real id collides with it.
pub const CLOCK_ADJUSTED_ID: Id = *b"tabelion:clk-adj";

/// Reserved object id: the owner's entry was made through the desktop app (ADR-0018). Placed
/// after the entry's real ids and before [`CLOCK_ADJUSTED_ID`]. Frozen; same non-UUID form.
pub const VIA_APP_ID: Id = *b"tabelion:via-app";
/// Reserved object id: the owner's entry was made through the CLI (ADR-0018). Frozen.
pub const VIA_CLI_ID: Id = *b"tabelion:via-cli";
/// Reserved object id: a fact Tabelion placed during quick setup, accepted on the owner's
/// choice of quick setup (ADR-0024). Frozen; same non-UUID form.
pub const VIA_QUICK_ID: Id = *b"tabelion:via-qck";

/// Reserved object ids carrying an `AttributionSet` tag (ADR-0018). Frozen.
pub const ATTRIBUTION_ME_ID: Id = *b"tabelion:attr-me";
/// Another person's (the name is never recorded).
pub const ATTRIBUTION_OTHER_ID: Id = *b"tabelion:attr-ot";
/// Role-play.
pub const ATTRIBUTION_ROLEPLAY_ID: Id = *b"tabelion:attr-rp";

/// Where an owner's entry was made (from its channel marker).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Via {
    /// The desktop app.
    App,
    /// The CLI.
    Cli,
    /// Placed by Tabelion during quick setup (ADR-0024).
    Quick,
}

impl Via {
    /// The reserved id that marks it.
    pub fn marker(self) -> Id {
        match self {
            Via::App => VIA_APP_ID,
            Via::Cli => VIA_CLI_ID,
            Via::Quick => VIA_QUICK_ID,
        }
    }

    /// Display name (`app`, `cli`, `quick`).
    pub fn name(self) -> &'static str {
        match self {
            Via::App => "app",
            Via::Cli => "cli",
            Via::Quick => "quick",
        }
    }
}

/// Kind of actor. Unknown codes are preserved (`Other`) so old verifiers accept new chains.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ActorKind {
    /// A space member.
    Member,
    /// An AI agent (door client).
    Agent,
    /// A device (signing key holder).
    Device,
    /// The system itself (maintenance, migrations).
    System,
    /// A kind added after this build.
    Other(u64),
}

impl ActorKind {
    /// Frozen code.
    pub fn code(self) -> u64 {
        match self {
            ActorKind::Member => 0,
            ActorKind::Agent => 1,
            ActorKind::Device => 2,
            ActorKind::System => 3,
            ActorKind::Other(c) => c,
        }
    }

    /// From code.
    pub fn from_code(c: u64) -> Self {
        match c {
            0 => ActorKind::Member,
            1 => ActorKind::Agent,
            2 => ActorKind::Device,
            3 => ActorKind::System,
            c => ActorKind::Other(c),
        }
    }

    /// Display name (exports).
    pub fn name(self) -> String {
        match self {
            ActorKind::Member => "member".into(),
            ActorKind::Agent => "agent".into(),
            ActorKind::Device => "device".into(),
            ActorKind::System => "system".into(),
            ActorKind::Other(c) => format!("other:{c}"),
        }
    }
}

/// Who performed the operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ActorId {
    /// Kind.
    pub kind: ActorKind,
    /// Id.
    pub id: Id,
}

macro_rules! ops {
    ($($(#[$m:meta])* $name:ident = $code:literal, $label:literal;)*) => {
        /// Recorded operation. Codes are frozen; add new ones at the end.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Op {
            $($(#[$m])* $name,)*
            /// An op added after this build (still verifiable).
            Other(u64),
        }

        impl Op {
            /// Frozen code.
            pub fn code(self) -> u64 {
                match self { $(Op::$name => $code,)* Op::Other(c) => c }
            }

            /// From code.
            pub fn from_code(c: u64) -> Self {
                match c { $($code => Op::$name,)* c => Op::Other(c) }
            }

            /// Display name (exports).
            pub fn name(self) -> String {
                match self { $(Op::$name => $label.into(),)* Op::Other(c) => format!("other:{c}") }
            }
        }
    };
}

ops! {
    /// First entry of a chain; binds it to its space and signing key.
    Genesis = 0, "genesis";
    /// Door: `search_context` served.
    ContextSearched = 1, "context_searched";
    /// Door: `get_context_pack` served.
    ContextPackServed = 2, "context_pack_served";
    /// A memory was proposed.
    MemoryProposed = 3, "memory_proposed";
    /// A memory was accepted.
    MemoryAccepted = 4, "memory_accepted";
    /// A memory was forgotten.
    MemoryForgotten = 5, "memory_forgotten";
    /// Door: an agent declared an action (`log_action`).
    ActionLogged = 6, "action_logged";
    /// Door: an agent requested a grant.
    GrantRequested = 7, "grant_requested";
    /// A grant was issued.
    GrantIssued = 8, "grant_issued";
    /// A grant was revoked.
    GrantRevoked = 9, "grant_revoked";
    /// A member was added.
    MemberAdded = 10, "member_added";
    /// A member was revoked.
    MemberRevoked = 11, "member_revoked";
    /// A space key was rotated.
    SpaceKeyRotated = 12, "space_key_rotated";
    /// A policy was set.
    PolicySet = 13, "policy_set";
    /// Door: a call was denied (default deny).
    AccessDenied = 14, "access_denied";
    /// The device signing key was rotated: `content_hash` carries the new public key,
    /// signed by the previous key (ADR-0008 §8, [`crate::keys`]).
    KeyRotated = 15, "key_rotated";
    /// Door: an agent asked to forget a memory; pending owner review.
    ForgetProposed = 16, "forget_proposed";
    /// The owner refused an agent's grant request (ADR-0011).
    GrantDenied = 17, "grant_denied";
    /// The owner rejected a proposed memory at review (ADR-0013).
    MemoryRejected = 18, "memory_rejected";
    /// The owner cleared the rejected-text fingerprints (ADR-0013).
    RejectionsCleared = 19, "rejections_cleared";
    /// The owner locked Tabelion: every door call is refused until unlocked (ADR-0014).
    Locked = 20, "locked";
    /// The owner unlocked Tabelion (ADR-0014).
    Unlocked = 21, "unlocked";
    /// The owner decided whose an import origin is (ADR-0018): `content_hash` = the origin
    /// hash, `object_ids = [ATTRIBUTION_*_ID]` (the tag). Never a name.
    AttributionSet = 22, "attribution_set";
    /// The owner cleared every attribution decision (ADR-0018).
    AttributionCleared = 23, "attribution_cleared";
    /// A newer request from the same agent replaced a pending one (ADR-0019): actor
    /// `System`, `object_ids = [old request, new request]`.
    RequestSuperseded = 24, "request_superseded";
    /// Door: an agent's `remember` stored nothing because the fact is already held (ADR-0023):
    /// `object_ids = [existing memory]`.
    MemoryAlreadyHeld = 25, "memory_already_held";
    /// The owner changed their names (ADR-0023): `content_hash` = the sealed record's hash,
    /// never a name; `object_ids = [channel marker]`.
    OwnerNamesSet = 26, "owner_names_set";
    /// The owner chose quick setup for an import (ADR-0024): `content_hash` over the counts
    /// placed, `object_ids = [channel marker]`.
    QuickSetup = 27, "quick_setup";
}

/// One ledger entry. Field set frozen by NEVER-BREAK §3.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerEntry {
    /// Position in the chain (genesis = 0, gap-free).
    pub seq: u64,
    /// Unix time in milliseconds.
    pub ts: i64,
    /// Who.
    pub actor: ActorId,
    /// What.
    pub op: Op,
    /// Which objects (ids only).
    pub object_ids: Vec<Id>,
    /// SHA-256 of the content involved (computed by the caller; content never enters the ledger).
    pub content_hash: Hash,
    /// Hash of the previous entry (zeros for genesis).
    pub prev_hash: Hash,
    /// Ed25519 signature over `hash()`.
    pub sig: Sig,
}

const K_SEQ: u64 = 0;
const K_TS: u64 = 1;
const K_ACTOR: u64 = 2;
const K_OP: u64 = 3;
const K_OBJECTS: u64 = 4;
const K_CONTENT: u64 = 5;
const K_PREV: u64 = 6;
const K_SIG: u64 = 7;

impl LedgerEntry {
    /// True iff the writer clamped `ts` upward (last object id is [`CLOCK_ADJUSTED_ID`]).
    pub fn clock_adjusted(&self) -> bool {
        self.object_ids.last() == Some(&CLOCK_ADJUSTED_ID)
    }

    /// The ids before the clock-adjusted marker.
    fn before_clock(&self) -> &[Id] {
        if self.clock_adjusted() {
            &self.object_ids[..self.object_ids.len() - 1]
        } else {
            &self.object_ids
        }
    }

    /// Where the owner made this entry: its channel marker, the last id before the
    /// clock-adjusted marker (ADR-0018). `None` for entries without one.
    pub fn via(&self) -> Option<Via> {
        match self.before_clock().last() {
            Some(id) if *id == VIA_APP_ID => Some(Via::App),
            Some(id) if *id == VIA_CLI_ID => Some(Via::Cli),
            Some(id) if *id == VIA_QUICK_ID => Some(Via::Quick),
            _ => None,
        }
    }

    /// Object ids without the channel and clock-adjusted markers.
    pub fn objects(&self) -> &[Id] {
        let ids = self.before_clock();
        if self.via().is_some() {
            &ids[..ids.len() - 1]
        } else {
            ids
        }
    }

    #[cfg(test)]
    fn fields(&self) -> Vec<(Value, Value)> {
        vec![
            (Value::Uint(K_SEQ), Value::Uint(self.seq)),
            (Value::Uint(K_TS), Value::int(self.ts)),
            (
                Value::Uint(K_ACTOR),
                Value::Array(vec![
                    Value::Uint(self.actor.kind.code()),
                    Value::Bytes(self.actor.id.to_vec()),
                ]),
            ),
            (Value::Uint(K_OP), Value::Uint(self.op.code())),
            (
                Value::Uint(K_OBJECTS),
                Value::Array(
                    self.object_ids
                        .iter()
                        .map(|i| Value::Bytes(i.to_vec()))
                        .collect(),
                ),
            ),
            (
                Value::Uint(K_CONTENT),
                Value::Bytes(self.content_hash.to_vec()),
            ),
            (Value::Uint(K_PREV), Value::Bytes(self.prev_hash.to_vec())),
        ]
    }

    /// Direct canonical encoding (no intermediate `Value` tree). Keys 0..=7 are single-byte
    /// uints, so ascending numeric order is canonical order. Must stay byte-identical to
    /// `cbor::encode(Value::Map(fields))` — pinned by a test and the fixture.
    fn encode_direct(&self, with_sig: bool) -> Vec<u8> {
        let mut o = Vec::with_capacity(
            64 + 17 * self.object_ids.len() + if with_sig { 66 } else { 0 } + 70,
        );
        cbor::head(&mut o, 5, if with_sig { 8 } else { 7 });
        cbor::head(&mut o, 0, K_SEQ);
        cbor::head(&mut o, 0, self.seq);
        cbor::head(&mut o, 0, K_TS);
        if self.ts >= 0 {
            cbor::head(&mut o, 0, self.ts as u64);
        } else {
            cbor::head(&mut o, 1, (-1 - self.ts) as u64);
        }
        cbor::head(&mut o, 0, K_ACTOR);
        cbor::head(&mut o, 4, 2);
        cbor::head(&mut o, 0, self.actor.kind.code());
        cbor::head(&mut o, 2, 16);
        o.extend_from_slice(&self.actor.id);
        cbor::head(&mut o, 0, K_OP);
        cbor::head(&mut o, 0, self.op.code());
        cbor::head(&mut o, 0, K_OBJECTS);
        cbor::head(&mut o, 4, self.object_ids.len() as u64);
        for id in &self.object_ids {
            cbor::head(&mut o, 2, 16);
            o.extend_from_slice(id);
        }
        cbor::head(&mut o, 0, K_CONTENT);
        cbor::head(&mut o, 2, 32);
        o.extend_from_slice(&self.content_hash);
        cbor::head(&mut o, 0, K_PREV);
        cbor::head(&mut o, 2, 32);
        o.extend_from_slice(&self.prev_hash);
        if with_sig {
            cbor::head(&mut o, 0, K_SIG);
            cbor::head(&mut o, 2, 64);
            o.extend_from_slice(&self.sig);
        }
        o
    }

    /// Canonical bytes that are hashed and signed (every field except `sig`).
    pub fn signing_bytes(&self) -> Vec<u8> {
        self.encode_direct(false)
    }

    /// `SHA-256(signing_bytes)`.
    pub fn hash(&self) -> Hash {
        sha256::hash(&self.signing_bytes())
    }

    /// Canonical bytes of the full entry (including `sig`): the storage/interchange form.
    pub fn to_cbor(&self) -> Vec<u8> {
        self.encode_direct(true)
    }

    /// Decode one entry, requiring exactly keys 0..=7 in canonical form.
    pub fn from_cbor(d: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let at = d.position();
        let bad = |what| DecodeError { at, what };
        let Value::Map(pairs) = d.value()? else {
            return Err(bad("entry is not a map"));
        };
        if pairs.len() != 8 {
            return Err(bad("entry must have exactly 8 fields"));
        }
        let mut vals = Vec::with_capacity(8);
        for (i, (k, v)) in pairs.into_iter().enumerate() {
            if k != Value::Uint(i as u64) {
                return Err(bad("unexpected field key"));
            }
            vals.push(v);
        }
        let uint = |v: &Value| match v {
            Value::Uint(n) => Ok(*n),
            _ => Err(bad("expected uint")),
        };
        let bytes = |v: &Value, n: usize| match v {
            Value::Bytes(b) if b.len() == n => Ok(b.clone()),
            _ => Err(bad("wrong byte-string length")),
        };
        let arr16 = |v: &Value| -> Result<Id, DecodeError> {
            bytes(v, 16)?
                .try_into()
                .map_err(|_| bad("wrong byte-string length"))
        };
        let ts = match &vals[1] {
            Value::Uint(n) => i64::try_from(*n).map_err(|_| bad("ts out of range"))?,
            Value::Nint(n) => i64::try_from(*n)
                .map(|n| -1 - n)
                .map_err(|_| bad("ts out of range"))?,
            _ => return Err(bad("expected int")),
        };
        let actor = match &vals[2] {
            Value::Array(a) if a.len() == 2 => ActorId {
                kind: ActorKind::from_code(uint(&a[0])?),
                id: arr16(&a[1])?,
            },
            _ => return Err(bad("actor must be [kind, id]")),
        };
        let object_ids = match &vals[4] {
            Value::Array(a) => a.iter().map(arr16).collect::<Result<_, _>>()?,
            _ => return Err(bad("object_ids must be an array")),
        };
        Ok(LedgerEntry {
            seq: uint(&vals[0])?,
            ts,
            actor,
            op: Op::from_code(uint(&vals[3])?),
            object_ids,
            content_hash: bytes(&vals[5], 32)?
                .try_into()
                .map_err(|_| bad("wrong byte-string length"))?,
            prev_hash: bytes(&vals[6], 32)?
                .try_into()
                .map_err(|_| bad("wrong byte-string length"))?,
            sig: bytes(&vals[7], 64)?
                .try_into()
                .map_err(|_| bad("wrong byte-string length"))?,
        })
    }
}

/// Encode a chain as concatenated canonical entries (the `.tlc` interchange format).
pub fn encode_chain(entries: &[LedgerEntry]) -> Vec<u8> {
    let mut out = Vec::with_capacity(entries.len() * 200);
    for e in entries {
        out.extend_from_slice(&e.to_cbor());
    }
    out
}

/// Decode a `.tlc` byte stream. On failure returns the entries decoded so far and the index
/// of the entry that failed.
pub fn decode_chain(
    bytes: &[u8],
) -> Result<Vec<LedgerEntry>, (Vec<LedgerEntry>, u64, DecodeError)> {
    let mut d = Decoder::new(bytes);
    let mut out = Vec::new();
    while !d.is_empty() {
        match LedgerEntry::from_cbor(&mut d) {
            Ok(e) => out.push(e),
            Err(err) => {
                let idx = out.len() as u64;
                return Err((out, idx, err));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn sample() -> LedgerEntry {
        LedgerEntry {
            seq: 1,
            ts: 1_793_000_000_000,
            actor: ActorId {
                kind: ActorKind::Agent,
                id: [0xa1; 16],
            },
            op: Op::ContextSearched,
            object_ids: vec![[0x01; 16], [0x02; 16]],
            content_hash: [0xcc; 32],
            prev_hash: [0xbb; 32],
            sig: [0x55; 64],
        }
    }

    #[test]
    fn direct_encoder_matches_generic_canonical_encoder() {
        let mut cases = vec![sample()];
        let mut e = sample();
        e.ts = i64::MIN;
        e.seq = u64::MAX;
        e.object_ids = (0..30).map(|i| [i; 16]).collect();
        e.op = Op::Other(u64::MAX);
        e.actor.kind = ActorKind::Other(300);
        cases.push(e);
        let mut e = sample();
        e.object_ids.clear();
        e.ts = 0;
        cases.push(e);
        for e in cases {
            assert_eq!(e.signing_bytes(), cbor::encode(&Value::Map(e.fields())));
            let mut f = e.fields();
            f.push((Value::Uint(K_SIG), Value::Bytes(e.sig.to_vec())));
            assert_eq!(e.to_cbor(), cbor::encode(&Value::Map(f)));
        }
    }

    #[test]
    fn roundtrip() {
        let e = sample();
        let enc = e.to_cbor();
        let mut d = Decoder::new(&enc);
        assert_eq!(LedgerEntry::from_cbor(&mut d).expect("decode"), e);
        assert!(d.is_empty());
    }

    #[test]
    fn signing_bytes_exclude_sig() {
        let mut a = sample();
        let h = a.hash();
        a.sig = [0; 64];
        assert_eq!(a.hash(), h);
        a.seq = 2;
        assert_ne!(a.hash(), h);
    }

    #[test]
    fn op_and_kind_codes_roundtrip_and_unknowns_survive() {
        for c in 0..20u64 {
            assert_eq!(Op::from_code(c).code(), c);
            assert_eq!(ActorKind::from_code(c).code(), c);
        }
        assert_eq!(Op::from_code(999), Op::Other(999));
        assert_eq!(Op::from_code(999).name(), "other:999");
        let mut e = sample();
        e.op = Op::Other(4242);
        e.actor.kind = ActorKind::Other(77);
        let enc = e.to_cbor();
        assert_eq!(
            LedgerEntry::from_cbor(&mut Decoder::new(&enc)).expect("decode"),
            e
        );
    }

    #[test]
    fn clock_adjusted_marker() {
        let mut e = sample();
        assert!(!e.clock_adjusted());
        assert_eq!(e.objects(), &e.object_ids[..]);
        e.object_ids.push(CLOCK_ADJUSTED_ID);
        assert!(e.clock_adjusted());
        assert_eq!(e.objects(), &[[0x01; 16], [0x02; 16]]);
        assert_eq!(
            CLOCK_ADJUSTED_ID[8] & 0xc0,
            0x00,
            "not the RFC 9562 variant"
        );
        e.object_ids = vec![CLOCK_ADJUSTED_ID, [3; 16]];
        assert!(!e.clock_adjusted(), "only as the last element");
    }

    #[test]
    fn channel_marker() {
        let mut e = sample();
        assert_eq!(e.via(), None);
        e.object_ids = vec![[1; 16], VIA_APP_ID];
        assert_eq!((e.via(), e.objects()), (Some(Via::App), &[[1; 16]][..]));
        e.object_ids.push(CLOCK_ADJUSTED_ID);
        assert_eq!(e.via(), Some(Via::App));
        assert!(e.clock_adjusted());
        assert_eq!(e.objects(), &[[1; 16]]);
        e.object_ids = vec![VIA_CLI_ID];
        assert_eq!((e.via(), e.objects()), (Some(Via::Cli), &[][..]));
        e.object_ids = vec![VIA_CLI_ID, [2; 16]];
        assert_eq!(e.via(), None, "only as the last id before the clock marker");
        e.object_ids = vec![[4; 16], VIA_QUICK_ID];
        assert_eq!((e.via(), e.objects()), (Some(Via::Quick), &[[4; 16]][..]));
        assert_eq!(Via::Quick.name(), "quick");
        for m in [
            VIA_APP_ID,
            VIA_CLI_ID,
            VIA_QUICK_ID,
            ATTRIBUTION_ME_ID,
            ATTRIBUTION_OTHER_ID,
            ATTRIBUTION_ROLEPLAY_ID,
        ] {
            assert_eq!(m[8] & 0xc0, 0x00, "not the RFC 9562 variant");
        }
    }

    #[test]
    fn negative_ts_roundtrips() {
        let mut e = sample();
        e.ts = -5;
        let enc = e.to_cbor();
        assert_eq!(
            LedgerEntry::from_cbor(&mut Decoder::new(&enc))
                .expect("decode")
                .ts,
            -5
        );
    }

    #[test]
    fn decode_rejects_missing_or_extra_fields() {
        let mut fields = sample().fields();
        let short = cbor::encode(&Value::Map(fields.clone()));
        assert!(
            LedgerEntry::from_cbor(&mut Decoder::new(&short)).is_err(),
            "no sig"
        );
        fields.push((Value::Uint(7), Value::Bytes(vec![0; 64])));
        fields.push((Value::Uint(8), Value::Uint(0)));
        let long = cbor::encode(&Value::Map(fields));
        assert!(
            LedgerEntry::from_cbor(&mut Decoder::new(&long)).is_err(),
            "extra field"
        );
    }

    #[test]
    fn chain_stream_reports_failing_index() {
        let a = sample();
        let mut b = sample();
        b.seq = 2;
        let mut bytes = encode_chain(&[a.clone(), b]);
        let cut = bytes.len() - 3;
        bytes.truncate(cut);
        let (ok, idx, _) = decode_chain(&bytes).expect_err("truncated");
        assert_eq!(ok, vec![a]);
        assert_eq!(idx, 1);
    }
}
