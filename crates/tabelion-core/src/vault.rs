//! The vault: commands become events, events become projections.
//!
//! Every mutation goes through [`Vault::commit`]: validate against the projection → seal → append
//! → apply → update the search index. Nothing writes projection tables directly.
//!
//! Keys (SPEC-02): event payloads are sealed under the space's current payload key; memory
//! bodies under a per-memory object key whose wrapped copy lives in the [`KeyStore`]. Forgetting
//! a memory deletes that wrapped key (crypto-shred). Revoking a member rotates the space key.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::envelope::Encrypted;
use crate::error::{CoreError, CryptoError, Result};
use crate::event::*;
use crate::ids::{AgentId, GrantId, MemberId, MemoryId, SpaceId};
use crate::keys::constants::{AD_DEVICE_ED25519, AD_DEVICE_X25519};
use crate::keys::layout::*;
use crate::keys::{
    legacy_v0, space, DecryptOnlyKey, DeviceSigningKey, KeyRing, Kid, MasterKey, MemberKeyPair,
    MemoryBody, ObjectKey, SealingKey, Setup, SpaceKey,
};
use crate::model::{
    normalize_labels, ForgetReason, GrantScope, Label, Licence, Limits, MemoryType, Ops,
    Provenance, Role, SpaceKind, SESSION_MAX_TTL_SECS,
};
use crate::projection::{MemberStatus, Memory, MemoryStatus, SpaceState};
use crate::store::{AtomicStore, KeyStore, KvOp, Snapshot, Store};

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

/// Associated data of an auxiliary record: binds it to (space, namespace, key) so a sealed
/// record copied to another slot fails to open.
fn record_ad(space: &SpaceId, ns: &str, key: &str) -> Vec<u8> {
    let mut ad = Vec::with_capacity(64 + ns.len() + key.len());
    ad.extend_from_slice(b"tabelion.record\x00\x01");
    ad.extend_from_slice(space.as_bytes());
    for part in [ns, key] {
        ad.extend_from_slice(&(part.len() as u32).to_be_bytes());
        ad.extend_from_slice(part.as_bytes());
    }
    ad
}

/// `HMAC-SHA-256(key, normalized text)`, hex (ADR-0013).
fn reject_fingerprint(key: &[u8; 32], normalized: &str) -> Result<String> {
    use libsodium_rs::crypto_auth::hmacsha256;
    crate::keys::sodium_init()?;
    let k =
        hmacsha256::Key::from_bytes(key).map_err(|_| CoreError::Crypto(CryptoError::Encrypt))?;
    let tag = hmacsha256::auth(normalized.as_bytes(), &k)
        .map_err(|_| CoreError::Crypto(CryptoError::Encrypt))?;
    Ok(crate::keys::kid_hex_bytes(&tag))
}

fn rejected_name(space: &SpaceId, kid: &Kid, fingerprint: &str) -> String {
    format!("{space}/{}/{fingerprint}", crate::keys::kid_hex(kid))
}

/// Device identity record (sealed seeds; public keys in the clear).
#[derive(Serialize, Deserialize)]
struct IdentityRecord {
    v: u8,
    x25519_pk: [u8; 32],
    x25519_seed: Encrypted,
    ed25519_pk: [u8; 32],
    ed25519_seed: Encrypted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum KeyStatus {
    Active,
    Retired,
}

/// Status of one space-key generation.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct SpaceKeyRecord {
    status: KeyStatus,
    generation: u32,
}

fn corrupt() -> CoreError {
    CoreError::Crypto(CryptoError::Decrypt)
}

fn to_json<T: Serialize>(v: &T) -> Result<Vec<u8>> {
    serde_json::to_vec(v).map_err(|_| CoreError::Crypto(CryptoError::Encrypt))
}

fn parse_kid_hex(s: &str) -> Option<Kid> {
    if s.len() != 32 {
        return None;
    }
    let mut kid = [0u8; 16];
    for (i, b) in kid.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(kid)
}

fn pk32(p: &[u8]) -> Option<[u8; 32]> {
    <[u8; 32]>::try_from(p).ok()
}

/// Per-space keys this device holds.
#[derive(Clone)]
struct SpaceCrypto {
    /// Payload keys of every generation held, plus the SPEC-01 key (decrypt-only).
    payload: KeyRing,
    /// Object-wrap keys of every generation held.
    object_wrap: KeyRing,
    /// Current generation: key and number.
    current: Option<(SpaceKey, u32)>,
    /// Rejected-text HMAC keys of every generation held (ADR-0013).
    reject: BTreeMap<Kid, Zeroizing<[u8; 32]>>,
}

impl SpaceCrypto {
    fn new(legacy: &DecryptOnlyKey) -> Self {
        let mut payload = KeyRing::new();
        payload.insert_decrypt_only(legacy.clone());
        Self {
            payload,
            object_wrap: KeyRing::new(),
            current: None,
            reject: BTreeMap::new(),
        }
    }

    fn add(&mut self, key: &SpaceKey) -> Result<()> {
        self.payload.insert(key.payload_key()?);
        self.object_wrap.insert(key.object_wrap_key()?);
        self.reject.insert(key.kid(), key.reject_hash_key()?);
        Ok(())
    }

    fn make_current(&mut self, key: SpaceKey, generation: u32) -> Result<()> {
        self.add(&key)?;
        self.payload.set_current(key.kid())?;
        self.object_wrap.set_current(key.kid())?;
        self.current = Some((key, generation));
        Ok(())
    }

    fn current_key(&self) -> Result<&SpaceKey> {
        self.current
            .as_ref()
            .map(|(k, _)| k)
            .ok_or(CoreError::NoSpaceKey)
    }

    fn generation(&self) -> u32 {
        self.current.as_ref().map(|(_, g)| *g).unwrap_or(0)
    }

    fn payload_key(&self) -> Result<&SealingKey> {
        self.payload.current().ok_or(CoreError::NoSpaceKey)
    }

    fn object_wrap_key(&self) -> Result<&SealingKey> {
        self.object_wrap.current().ok_or(CoreError::NoSpaceKey)
    }
}

// ---- key-store helpers (free functions so they borrow only the store) ----

async fn create_identity<S: KeyStore>(
    store: &mut S,
    master: &MasterKey,
) -> Result<(MemberKeyPair, DeviceSigningKey)> {
    let wrap = master.device_wrap_key()?;
    let identity = MemberKeyPair::generate()?;
    let signer = DeviceSigningKey::generate()?;
    let rec = IdentityRecord {
        v: 1,
        x25519_pk: identity.public_key(),
        x25519_seed: Encrypted::seal(&wrap, identity.seed(), AD_DEVICE_X25519)?,
        ed25519_pk: signer.public_key(),
        ed25519_seed: Encrypted::seal(&wrap, signer.seed(), AD_DEVICE_ED25519)?,
    };
    store
        .kv_put(NS_DEVICE, DEVICE_IDENTITY, &to_json(&rec)?)
        .await?;
    tracing::info!("device identity created");
    Ok((identity, signer))
}

fn open_identity(raw: &[u8], master: &MasterKey) -> Result<(MemberKeyPair, DeviceSigningKey)> {
    let rec: IdentityRecord = serde_json::from_slice(raw).map_err(|_| CoreError::Identity)?;
    let wrap = master.device_wrap_key()?;
    let seed32 = |e: &Encrypted, ad: &[u8]| -> Result<[u8; 32]> {
        let pt = e.open(&wrap, ad).map_err(|_| CoreError::Identity)?;
        pt.as_slice().try_into().map_err(|_| CoreError::Identity)
    };
    let identity = MemberKeyPair::from_seed(seed32(&rec.x25519_seed, AD_DEVICE_X25519)?)?;
    let signer = DeviceSigningKey::from_seed(seed32(&rec.ed25519_seed, AD_DEVICE_ED25519)?)?;
    if identity.public_key() != rec.x25519_pk || signer.public_key() != rec.ed25519_pk {
        return Err(CoreError::Identity);
    }
    Ok((identity, signer))
}

/// Wrap `key` for every public key, then record the generation as active.
async fn install_space_key<S: KeyStore>(
    store: &mut S,
    space: &SpaceId,
    key: &SpaceKey,
    generation: u32,
    pks: &BTreeSet<[u8; 32]>,
) -> Result<()> {
    for pk in pks {
        let w = space::wrap_for(space, key, pk)?;
        store
            .kv_put(NS_SPACE_WRAPS, &space_wrap_name(space, &key.kid(), pk), &w)
            .await?;
    }
    let rec = SpaceKeyRecord {
        status: KeyStatus::Active,
        generation,
    };
    store
        .kv_put(
            NS_SPACE_KEYS,
            &space_key_name(space, &key.kid()),
            &to_json(&rec)?,
        )
        .await?;
    Ok(())
}

/// Space-key generations of `space`.
async fn space_key_records<S: KeyStore>(
    store: &S,
    space: &SpaceId,
) -> Result<Vec<(Kid, SpaceKeyRecord)>> {
    let prefix = space_prefix(space);
    let mut out = Vec::new();
    for (name, raw) in store.kv_list(NS_SPACE_KEYS, &prefix).await? {
        let kid = name
            .strip_prefix(&prefix)
            .and_then(parse_kid_hex)
            .ok_or_else(corrupt)?;
        let rec: SpaceKeyRecord = serde_json::from_slice(&raw).map_err(|_| corrupt())?;
        out.push((kid, rec));
    }
    Ok(out)
}

/// Load every space-key generation wrapped for `identity`. `None` if it holds none.
async fn load_space_crypto<S: KeyStore>(
    store: &S,
    space: &SpaceId,
    identity: &MemberKeyPair,
    legacy: &DecryptOnlyKey,
) -> Result<Option<SpaceCrypto>> {
    let mut crypto = SpaceCrypto::new(legacy);
    let mut best: Option<(u32, SpaceKey)> = None;
    for (kid, rec) in space_key_records(store, space).await? {
        let name = space_wrap_name(space, &kid, &identity.public_key());
        let Some(wrap) = store.kv_get(NS_SPACE_WRAPS, &name).await? else {
            continue;
        };
        let key = identity.unwrap_space_key(space, &wrap)?;
        if key.kid() != kid {
            return Err(corrupt());
        }
        crypto.add(&key)?;
        let newer = best.as_ref().is_none_or(|(g, _)| rec.generation > *g);
        if rec.status == KeyStatus::Active && newer {
            best = Some((rec.generation, key));
        }
    }
    match best {
        Some((generation, key)) => {
            crypto.make_current(key, generation)?;
            Ok(Some(crypto))
        }
        None => Ok(None),
    }
}

/// Wrapped object keys of `space`, by memory id.
async fn load_object_wraps<S: KeyStore>(
    store: &S,
    space: &SpaceId,
) -> Result<HashMap<MemoryId, Encrypted>> {
    let prefix = space_prefix(space);
    let mut out = HashMap::new();
    for (name, raw) in store.kv_list(NS_OBJECT_KEYS, &prefix).await? {
        let id: MemoryId = name
            .strip_prefix(&prefix)
            .and_then(|s| s.parse().ok())
            .ok_or_else(corrupt)?;
        out.insert(id, serde_json::from_slice(&raw).map_err(|_| corrupt())?);
    }
    Ok(out)
}

fn body_resolver<'a>(
    space: SpaceId,
    wraps: &'a HashMap<MemoryId, Encrypted>,
    ring: &'a KeyRing,
) -> impl Fn(&MemoryId, &Encrypted) -> Option<MemoryBody> + 'a {
    move |id, sealed| {
        let w = wraps.get(id)?;
        let ok = ObjectKey::unwrap(ring, w, &space, id).ok()?;
        ok.open_body(sealed, &space, id).ok()
    }
}

/// An open vault over a [`Store`] + [`KeyStore`].
pub struct Vault<S: Store + KeyStore> {
    store: S,
    migrations: Migrations,
    identity: MemberKeyPair,
    signer: DeviceSigningKey,
    legacy: DecryptOnlyKey,
    crypto: BTreeMap<SpaceId, SpaceCrypto>,
    personal: SpaceId,
    owner: MemberId,
    spaces: BTreeMap<SpaceId, SpaceState>,
    /// Opened with [`Vault::open_reader`]: never writes (ADR-0011).
    reader: bool,
}

impl<S: Store + KeyStore> std::fmt::Debug for Vault<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vault")
            .field("personal", &self.personal)
            .field("spaces", &self.spaces.len())
            .finish_non_exhaustive()
    }
}

impl<S: Store + KeyStore> Vault<S> {
    fn empty(
        store: S,
        migrations: Migrations,
        identity: MemberKeyPair,
        signer: DeviceSigningKey,
        legacy: DecryptOnlyKey,
    ) -> Self {
        Self {
            store,
            migrations,
            identity,
            signer,
            legacy,
            crypto: BTreeMap::new(),
            personal: SpaceId::new(),
            owner: MemberId::new(),
            spaces: BTreeMap::new(),
            reader: false,
        }
    }

    /// Initialise an empty store from a [`Setup`] (which always carries a recovery code):
    /// creates the device identity and signing key, then the personal space with one owner.
    pub async fn init(mut store: S, setup: &Setup) -> Result<Self> {
        if !store.spaces().await?.is_empty() {
            return Err(CoreError::AlreadyInitialised);
        }
        let master = &setup.master_key;
        let legacy = legacy_v0::payload_key(master)?;
        let (identity, signer) = create_identity(&mut store, master).await?;
        let mut v = Self::empty(store, Migrations::current(), identity, signer, legacy);
        let (space, owner) = v.create_space_inner(SpaceKind::Personal).await?;
        v.personal = space;
        v.owner = owner;
        tracing::info!(space = %space, "vault initialised");
        Ok(v)
    }

    /// Open an initialised store with its master key: load keys and snapshots, replay the
    /// tail, upgrade SPEC-01 data, and repair interrupted operations.
    pub async fn open(store: S, master: &MasterKey) -> Result<Self> {
        Self::open_with_migrations(store, master, Migrations::current()).await
    }

    /// Open for reading while another process is the writer (ADR-0011: the daemon). Nothing is
    /// written: no open-time repairs (they are left to the writer) and every mutation fails
    /// with [`CoreError::ReadOnly`].
    pub async fn open_reader(store: S, master: &MasterKey) -> Result<Self> {
        let legacy = legacy_v0::payload_key(master)?;
        let space_ids = store.spaces().await?;
        let (identity, signer) = match store.kv_get(NS_DEVICE, DEVICE_IDENTITY).await? {
            Some(raw) => open_identity(&raw, master)?,
            None => return Err(CoreError::NotInitialised),
        };
        let mut v = Self::empty(store, Migrations::current(), identity, signer, legacy);
        v.reader = true;
        for space in space_ids {
            v.load_space(space).await?;
        }
        let (personal, owner) = v.find_personal().ok_or(CoreError::NotInitialised)?;
        v.personal = personal;
        v.owner = owner;
        Ok(v)
    }

    /// True if opened with [`Vault::open_reader`].
    pub fn is_reader(&self) -> bool {
        self.reader
    }

    fn writable(&self) -> Result<()> {
        if self.reader {
            Err(CoreError::ReadOnly)
        } else {
            Ok(())
        }
    }

    /// [`Vault::open`] with an explicit migration chain (schema upgrades, fixture tests).
    pub async fn open_with_migrations(
        mut store: S,
        master: &MasterKey,
        migrations: Migrations,
    ) -> Result<Self> {
        let legacy = legacy_v0::payload_key(master)?;
        let space_ids = store.spaces().await?;
        let (identity, signer) = match store.kv_get(NS_DEVICE, DEVICE_IDENTITY).await? {
            Some(raw) => open_identity(&raw, master)?,
            None if space_ids.is_empty() => return Err(CoreError::NotInitialised),
            // SPEC-01 vault: no key records yet.
            None => create_identity(&mut store, master).await?,
        };
        let mut v = Self::empty(store, migrations, identity, signer, legacy);
        for space in space_ids {
            v.load_space(space).await?;
        }
        let (personal, owner) = v.find_personal().ok_or(CoreError::NotInitialised)?;
        v.personal = personal;
        v.owner = owner;
        Ok(v)
    }

    async fn load_space(&mut self, space: SpaceId) -> Result<()> {
        let loaded = load_space_crypto(&self.store, &space, &self.identity, &self.legacy).await?;
        let is_legacy = loaded.is_none();
        let mut crypto = loaded.unwrap_or_else(|| SpaceCrypto::new(&self.legacy));
        let wraps = load_object_wraps(&self.store, &space).await?;
        let mut state = match self.store.load_snapshot(&space).await? {
            Some(snap) => Self::decode_snapshot(&space, &snap, &crypto.payload).unwrap_or_else(|e| {
                tracing::warn!(space = %space, error = %e, "snapshot unusable; replaying from scratch");
                SpaceState::new(space)
            }),
            None => SpaceState::new(space),
        };
        let events = self.store.read_from(&space, state.head + 1).await?;
        {
            let bodies = body_resolver(space, &wraps, &crypto.object_wrap);
            for e in &events {
                state.apply_event(e, &crypto.payload, &self.migrations, &bodies)?;
            }
        }

        if self.reader {
            // Repairs below write; the writer process makes them.
            self.crypto.insert(space, crypto);
            self.spaces.insert(space, state);
            return Ok(());
        }
        if is_legacy {
            // SPEC-01 space (everything under the legacy key): give it a space key.
            let key = SpaceKey::generate()?;
            let pks = self.member_pks(&state);
            install_space_key(&mut self.store, &space, &key, 1, &pks).await?;
            crypto.make_current(key, 1)?;
            tracing::info!(space = %space, "space key created for legacy space");
        }

        // Repair: shred object keys of forgotten memories (forget interrupted after its event).
        let mut shredded = false;
        for m in state.memories.values().filter(|m| m.status.is_gone()) {
            if wraps.contains_key(&m.id) {
                shredded |= self
                    .store
                    .kv_delete(NS_OBJECT_KEYS, &object_key_name(&space, &m.id))
                    .await?;
            }
        }
        if shredded {
            self.store.purge().await?;
        }
        // Repair: active members with a public key but no wrap of the current key.
        let current = crypto.current_key()?.clone();
        for pk in self.member_pks(&state) {
            let name = space_wrap_name(&space, &current.kid(), &pk);
            if self.store.kv_get(NS_SPACE_WRAPS, &name).await?.is_none() {
                let w = space::wrap_for(&space, &current, &pk)?;
                self.store.kv_put(NS_SPACE_WRAPS, &name, &w).await?;
            }
        }
        // Repair: search index behind the log.
        if self.store.index_seq(&space).await? != state.head {
            tracing::info!(space = %space, "search index stale; rebuilding");
            self.store.reset_index(&space).await?;
            self.store
                .apply_index(&space, state.head, &state.index_ops())
                .await?;
        }
        self.crypto.insert(space, crypto);
        self.spaces.insert(space, state);
        Ok(())
    }

    /// Public keys a space key is wrapped for: active members with a key, plus this device.
    fn member_pks(&self, state: &SpaceState) -> BTreeSet<[u8; 32]> {
        let mut pks: BTreeSet<[u8; 32]> = state
            .space
            .iter()
            .flat_map(|s| s.members.iter())
            .filter_map(|id| state.members.get(id))
            .filter_map(|m| m.pubkey.as_deref().and_then(pk32))
            .collect();
        pks.insert(self.identity.public_key());
        pks
    }

    fn find_personal(&self) -> Option<(SpaceId, MemberId)> {
        let me = self.identity.public_key();
        self.spaces.values().find_map(|st| {
            let s = st
                .space
                .as_ref()
                .filter(|s| s.kind == SpaceKind::Personal)?;
            let owners: Vec<_> = s
                .members
                .iter()
                .filter_map(|id| st.members.get(id))
                .filter(|m| m.role == Role::Owner)
                .collect();
            let mine = owners.iter().find(|m| m.pubkey.as_deref() == Some(&me[..]));
            // SPEC-01 owners have no public key; a personal space has exactly one owner.
            let owner = mine.or(owners.first())?;
            Some((s.id, owner.id))
        })
    }

    fn decode_snapshot(space: &SpaceId, snap: &Snapshot, ring: &KeyRing) -> Result<SpaceState> {
        let pt = snap.state.open(ring, &snapshot_ad(space, snap.seq))?;
        let mut st: SpaceState =
            serde_json::from_slice(&pt).map_err(|_| CoreError::SnapshotCodec)?;
        if st.space_id != *space || st.head != snap.seq {
            return Err(CoreError::SnapshotCodec);
        }
        // Snapshots written before v5 hold the v4 `import:<vendor>:<ref>` source string.
        for m in st.memories.values_mut() {
            m.provenance.split_legacy_import();
        }
        Ok(st)
    }

    async fn create_space_inner(&mut self, kind: SpaceKind) -> Result<(SpaceId, MemberId)> {
        let space = SpaceId::new();
        let owner = MemberId::new();
        let key = SpaceKey::generate()?;
        let me = self.identity.public_key();
        install_space_key(&mut self.store, &space, &key, 1, &BTreeSet::from([me])).await?;
        let mut crypto = SpaceCrypto::new(&self.legacy);
        crypto.make_current(key, 1)?;
        let ts = now_millis();
        let payloads = [
            EventPayload::SpaceCreated(SpaceCreated {
                space_id: space,
                kind,
                licence: Licence::Private,
            }),
            EventPayload::MemberAdded(MemberAdded {
                member_id: owner,
                role: Role::Owner,
                pubkey: Some(me.to_vec()),
                wrapped_space_key: None,
            }),
        ];
        let mut state = SpaceState::new(space);
        let mut events = Vec::with_capacity(payloads.len());
        for p in &payloads {
            let seq = state.head + 1;
            state.apply(seq, ts, CURRENT_SCHEMA_VERSION, p)?;
            events.push(Event::seal(&space, seq, ts, p, crypto.payload_key()?)?);
        }
        self.store.append(&space, &events).await?;
        self.store.apply_index(&space, state.head, &[]).await?;
        self.crypto.insert(space, crypto);
        self.spaces.insert(space, state);
        Ok((space, owner))
    }

    /// Create a family or team space owned by this device's identity.
    pub async fn create_space(&mut self, kind: SpaceKind) -> Result<SpaceId> {
        self.writable()?;
        if kind == SpaceKind::Personal {
            return Err(CoreError::Invalid("only one personal space"));
        }
        Ok(self.create_space_inner(kind).await?.0)
    }

    /// The personal space created at `init()`.
    pub fn personal_space(&self) -> SpaceId {
        self.personal
    }

    /// The owner member of the personal space.
    pub fn owner(&self) -> MemberId {
        self.owner
    }

    /// This device's X25519 identity public key (used as member `pubkey`).
    pub fn identity_public_key(&self) -> [u8; 32] {
        self.identity.public_key()
    }

    /// Device signing key (Ed25519). Its public key is exportable for ledger verification.
    pub fn signer(&self) -> &DeviceSigningKey {
        &self.signer
    }

    /// Kid of `space`'s current key generation.
    pub fn current_kid(&self, space: &SpaceId) -> Option<Kid> {
        self.crypto
            .get(space)
            .and_then(|c| c.current_key().ok())
            .map(SpaceKey::kid)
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
        self.commit_with_body(space, payload, None).await
    }

    async fn commit_with_body(
        &mut self,
        space: &SpaceId,
        payload: EventPayload,
        body: Option<&MemoryBody>,
    ) -> Result<u64> {
        self.writable()?;
        let state = self.spaces.get_mut(space).ok_or(CoreError::UnknownSpace)?;
        let key = self
            .crypto
            .get(space)
            .ok_or(CoreError::NoSpaceKey)?
            .payload_key()?;
        state.validate_with_body(&payload, body)?;
        let seq = state.head + 1;
        let ts = now_millis();
        let event = Event::seal(space, seq, ts, &payload, key)?;
        self.store
            .append(space, std::slice::from_ref(&event))
            .await?;
        let ops = state.apply_with_body(seq, ts, event.schema_version, &payload, body)?;
        // A failure here leaves the index behind the log; `open()` detects and repairs it.
        self.store.apply_index(space, seq, &ops).await?;
        tracing::debug!(space = %space, seq, kind = event.kind.as_str(), "event committed");
        Ok(seq)
    }

    /// Add a member. If `pubkey` is given, the *current* space key is wrapped for it; earlier
    /// generations are not shared.
    pub async fn add_member(
        &mut self,
        space: &SpaceId,
        role: Role,
        pubkey: Option<[u8; 32]>,
    ) -> Result<MemberId> {
        self.writable()?;
        let id = MemberId::new();
        let added = MemberAdded {
            member_id: id,
            role,
            pubkey: pubkey.map(|p| p.to_vec()),
            wrapped_space_key: None,
        };
        self.commit(space, EventPayload::MemberAdded(added)).await?;
        if let Some(pk) = pubkey {
            let current = self
                .crypto
                .get(space)
                .ok_or(CoreError::NoSpaceKey)?
                .current_key()?;
            let w = space::wrap_for(space, current, &pk)?;
            let name = space_wrap_name(space, &current.kid(), &pk);
            self.store.kv_put(NS_SPACE_WRAPS, &name, &w).await?;
        }
        Ok(id)
    }

    /// Revoke a member, then rotate the space key (revocation = rotate + rewrap).
    pub async fn revoke_member(&mut self, space: &SpaceId, member_id: MemberId) -> Result<u64> {
        self.writable()?;
        let seq = self
            .commit(
                space,
                EventPayload::MemberRevoked(MemberRevoked { member_id }),
            )
            .await?;
        self.rotate_space_key(space).await?;
        Ok(seq)
    }

    /// Issue a new space key, wrap it for all active members, retire the old generation and
    /// drop revoked members' wraps. Old data stays readable through the retired key until
    /// re-wrapped ([`Vault::reencrypt_retired`]). Returns the new kid.
    pub async fn rotate_space_key(&mut self, space: &SpaceId) -> Result<Kid> {
        self.writable()?;
        let state = self.spaces.get(space).ok_or(CoreError::UnknownSpace)?;
        let pks = self.member_pks(state);
        let revoked: Vec<[u8; 32]> = state
            .members
            .values()
            .filter(|m| m.status == MemberStatus::Revoked)
            .filter_map(|m| m.pubkey.as_deref().and_then(pk32))
            .filter(|pk| !pks.contains(pk))
            .collect();
        let crypto = self.crypto.get(space).ok_or(CoreError::NoSpaceKey)?;
        let old_kid = crypto.current_key()?.kid();
        let old_gen = crypto.generation();
        let key = SpaceKey::generate()?;
        let new_kid = key.kid();
        let generation = old_gen + 1;
        install_space_key(&mut self.store, space, &key, generation, &pks).await?;
        let retired = SpaceKeyRecord {
            status: KeyStatus::Retired,
            generation: old_gen,
        };
        self.store
            .kv_put(
                NS_SPACE_KEYS,
                &space_key_name(space, &old_kid),
                &to_json(&retired)?,
            )
            .await?;
        for (kid, _) in space_key_records(&self.store, space).await? {
            for pk in &revoked {
                self.store
                    .kv_delete(NS_SPACE_WRAPS, &space_wrap_name(space, &kid, pk))
                    .await?;
            }
        }
        if let Some(c) = self.crypto.get_mut(space) {
            c.make_current(key, generation)?;
        }
        self.store.purge().await?;
        tracing::info!(space = %space, generation, "space key rotated");
        Ok(new_kid)
    }

    /// Re-wrap object keys still wrapped under retired generations with the current one.
    /// Returns how many were re-wrapped. Safe to run at any time (lazy re-encryption).
    pub async fn reencrypt_retired(&mut self, space: &SpaceId) -> Result<usize> {
        self.writable()?;
        let wraps = load_object_wraps(&self.store, space).await?;
        let crypto = self.crypto.get(space).ok_or(CoreError::NoSpaceKey)?;
        let current = crypto.object_wrap_key()?;
        let mut rewrapped = Vec::new();
        for (id, wrapped) in wraps {
            if wrapped.kid != current.kid() {
                let ok = ObjectKey::unwrap(&crypto.object_wrap, &wrapped, space, &id)?;
                rewrapped.push((id, ok.wrap(current, space, &id)?));
            }
        }
        for (id, w) in &rewrapped {
            self.store
                .kv_put(NS_OBJECT_KEYS, &object_key_name(space, id), &to_json(w)?)
                .await?;
        }
        Ok(rewrapped.len())
    }

    /// Propose a memory. Its body is sealed under a fresh object key.
    pub async fn propose_memory(&mut self, space: &SpaceId, m: NewMemory) -> Result<MemoryId> {
        let id = MemoryId::new();
        let body = MemoryBody {
            content: m.content,
            labels: normalize_labels(m.labels),
        };
        let crypto = self.crypto.get(space).ok_or(CoreError::NoSpaceKey)?;
        let ok = ObjectKey::generate()?;
        let payload = EventPayload::MemoryProposed(MemoryProposed {
            memory_id: id,
            memory_type: m.memory_type,
            provenance: m.provenance,
            confidence: m.confidence,
            body: MemoryBodyRef::Sealed(ok.seal_body(&body, space, &id)?),
        });
        let wrapped = to_json(&ok.wrap(crypto.object_wrap_key()?, space, &id)?)?;
        self.spaces
            .get(space)
            .ok_or(CoreError::UnknownSpace)?
            .validate_with_body(&payload, Some(&body))?;
        let name = object_key_name(space, &id);
        // Key first: an event whose key is missing would be unreadable.
        self.store.kv_put(NS_OBJECT_KEYS, &name, &wrapped).await?;
        if let Err(e) = self.commit_with_body(space, payload, Some(&body)).await {
            let _ = self.store.kv_delete(NS_OBJECT_KEYS, &name).await;
            return Err(e);
        }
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

    /// Forget a memory: tombstone event, then crypto-shred — destroy its object key,
    /// re-snapshot the space if a snapshot captured the content, and purge the store.
    pub async fn forget_memory(&mut self, space: &SpaceId, memory_id: MemoryId) -> Result<u64> {
        self.forget_memory_with(space, memory_id, None).await
    }

    /// [`Vault::forget_memory`] recording why (schema v5), e.g. [`ForgetReason::Relabel`].
    pub async fn forget_memory_with(
        &mut self,
        space: &SpaceId,
        memory_id: MemoryId,
        reason: Option<ForgetReason>,
    ) -> Result<u64> {
        let seq = self
            .commit(
                space,
                EventPayload::MemoryForgotten(MemoryForgotten { memory_id, reason }),
            )
            .await?;
        self.store
            .kv_delete(NS_OBJECT_KEYS, &object_key_name(space, &memory_id))
            .await?;
        if self.store.load_snapshot(space).await?.is_some() {
            self.snapshot_space(space).await?;
        }
        self.store.purge().await?;
        tracing::info!(space = %space, memory = %memory_id, "memory forgotten and shredded");
        Ok(seq)
    }

    /// Record an agent's request to forget a memory, pending owner review. The owner approves
    /// with [`Vault::forget_memory`]. Fails if the memory is forgotten or already pending.
    pub async fn propose_forget(
        &mut self,
        space: &SpaceId,
        memory_id: MemoryId,
        by: AgentId,
    ) -> Result<u64> {
        self.commit(
            space,
            EventPayload::ForgetProposed(ForgetProposed {
                memory_id,
                proposed_by: by,
            }),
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
                scope: GrantScope::Standing,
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
            let wraps = load_object_wraps(&self.store, &space).await?;
            let crypto = self.crypto.get(&space).ok_or(CoreError::NoSpaceKey)?;
            let state = {
                let bodies = body_resolver(space, &wraps, &crypto.object_wrap);
                crate::projection::replay(
                    space,
                    &events,
                    &crypto.payload,
                    &self.migrations,
                    &bodies,
                )?
            };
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

    async fn snapshot_space(&mut self, space: &SpaceId) -> Result<()> {
        self.writable()?;
        let state = self.spaces.get(space).ok_or(CoreError::UnknownSpace)?;
        let key = self
            .crypto
            .get(space)
            .ok_or(CoreError::NoSpaceKey)?
            .payload_key()?;
        let pt = Zeroizing::new(serde_json::to_vec(state).map_err(|_| CoreError::SnapshotCodec)?);
        let enc = Encrypted::seal(key, &pt, &snapshot_ad(space, state.head))?;
        let snap = Snapshot {
            seq: state.head,
            state: enc,
        };
        self.store.save_snapshot(space, &snap).await?;
        Ok(())
    }

    /// True if `text` matches a rejected memory of `space` (normalized, under any key
    /// generation this device holds).
    pub async fn is_rejected(&self, space: &SpaceId, text: &str) -> Result<bool> {
        let crypto = self.crypto.get(space).ok_or(CoreError::UnknownSpace)?;
        let norm = crate::import::normalize(text);
        for (kid, key) in &crypto.reject {
            let name = rejected_name(space, kid, &reject_fingerprint(key, &norm)?);
            if self.store.kv_get(NS_REJECTED, &name).await?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Forget every rejection fingerprint of `space` (re-imports may propose those texts
    /// again). Returns how many were removed.
    pub async fn clear_rejected(&mut self, space: &SpaceId) -> Result<usize> {
        self.writable()?;
        let names: Vec<String> = self
            .store
            .kv_list(NS_REJECTED, &space_prefix(space))
            .await?
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        let ops = names
            .iter()
            .map(|k| KvOp::Delete {
                ns: NS_REJECTED.into(),
                key: k.clone(),
            })
            .collect();
        self.store.kv_batch(ops).await?;
        Ok(names.len())
    }

    /// Seal an auxiliary record (door/CLI bookkeeping kept in the [`KeyStore`], e.g. pending
    /// grant requests) under `space`'s current payload key, bound to `(space, ns, key)`.
    /// KeyStore values stay ciphertext (ADR-0006).
    pub fn seal_record(
        &self,
        space: &SpaceId,
        ns: &str,
        key: &str,
        plaintext: &[u8],
    ) -> Result<Encrypted> {
        let k = self
            .crypto
            .get(space)
            .ok_or(CoreError::UnknownSpace)?
            .payload_key()?;
        Ok(Encrypted::seal(k, plaintext, &record_ad(space, ns, key))?)
    }

    /// Open a record sealed by [`Vault::seal_record`] for the same `(space, ns, key)`. Any
    /// generation of the space key this device holds can open it.
    pub fn open_record(
        &self,
        space: &SpaceId,
        ns: &str,
        key: &str,
        sealed: &Encrypted,
    ) -> Result<Zeroizing<Vec<u8>>> {
        let c = self.crypto.get(space).ok_or(CoreError::UnknownSpace)?;
        Ok(sealed.open(&c.payload, &record_ad(space, ns, key))?)
    }

    /// Persist an encrypted snapshot of every space's projection.
    pub async fn snapshot(&mut self) -> Result<()> {
        let ids: Vec<SpaceId> = self.spaces.keys().copied().collect();
        for space in ids {
            self.snapshot_space(&space).await?;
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

impl<S: AtomicStore> Vault<S> {
    /// Reject a proposed memory (schema v5, ADR-0013): a `MemoryRejected` event, the deletion
    /// of its object key (crypto-shred) and a fingerprint of its normalized text —
    /// `HMAC-SHA-256(reject-hash key, normalize(text))` — commit in one transaction, so a later
    /// import can skip it ([`Vault::is_rejected`]) without the text being kept.
    pub async fn reject_memory(&mut self, space: &SpaceId, memory_id: MemoryId) -> Result<u64> {
        self.writable()?;
        let m = self
            .spaces
            .get(space)
            .ok_or(CoreError::UnknownSpace)?
            .memories
            .get(&memory_id)
            .filter(|m| m.status == MemoryStatus::Proposed)
            .ok_or(CoreError::Projection(
                crate::error::ProjectionError::InvalidTransition("memory"),
            ))?;
        let text = crate::import::normalize(m.content.as_deref().unwrap_or_default());
        let crypto = self.crypto.get(space).ok_or(CoreError::NoSpaceKey)?;
        let kid = crypto.current_key()?.kid();
        let key = crypto.reject.get(&kid).ok_or(CoreError::NoSpaceKey)?;
        let fp = reject_fingerprint(key, &text)?;
        let kv = vec![
            KvOp::Delete {
                ns: NS_OBJECT_KEYS.into(),
                key: object_key_name(space, &memory_id),
            },
            KvOp::Put {
                ns: NS_REJECTED.into(),
                key: rejected_name(space, &kid, &fp),
                value: Vec::new(),
            },
        ];
        let seq = self
            .commit_with_kv(
                space,
                EventPayload::MemoryRejected(MemoryRejected { memory_id }),
                kv,
            )
            .await?;
        if self.store.load_snapshot(space).await?.is_some() {
            self.snapshot_space(space).await?;
        }
        self.store.purge().await?;
        tracing::info!(space = %space, memory = %memory_id, "memory rejected and shredded");
        Ok(seq)
    }

    /// [`Vault::issue_grant`], with `kv` KeyStore operations committed in the **same**
    /// transaction as the `GrantIssued` event (ADR-0011: approving a request issues the grant
    /// and moves the request record together, or does neither).
    ///
    /// The caller picks `id` (e.g. [`GrantId::new`]) so the records can name the grant.
    pub async fn issue_grant_with(
        &mut self,
        space: &SpaceId,
        id: GrantId,
        g: NewGrant,
        scope: GrantScope,
        kv: Vec<KvOp>,
    ) -> Result<GrantId> {
        self.writable()?;
        if scope == GrantScope::Session && g.ttl_secs > SESSION_MAX_TTL_SECS {
            return Err(CoreError::Invalid("session grants last at most 3600 s"));
        }
        let payload = EventPayload::GrantIssued(GrantIssued {
            grant_id: id,
            agent_id: g.agent_id,
            labels: normalize_labels(g.labels),
            ops: g.ops,
            ttl_secs: g.ttl_secs,
            limits: g.limits,
            issued_by: g.issued_by,
            scope,
        });
        let seq = self.commit_with_kv(space, payload, kv).await?;
        tracing::debug!(space = %space, seq, "grant issued with records");
        Ok(id)
    }

    /// Validate, seal, and append one event together with `kv` in one transaction; apply it
    /// in memory only once committed.
    async fn commit_with_kv(
        &mut self,
        space: &SpaceId,
        payload: EventPayload,
        kv: Vec<KvOp>,
    ) -> Result<u64> {
        self.writable()?;
        let state = self.spaces.get_mut(space).ok_or(CoreError::UnknownSpace)?;
        let key = self
            .crypto
            .get(space)
            .ok_or(CoreError::NoSpaceKey)?
            .payload_key()?;
        state.validate_with_body(&payload, None)?;
        let seq = state.head + 1;
        let ts = now_millis();
        let event = Event::seal(space, seq, ts, &payload, key)?;
        self.store
            .append_with_kv(space, std::slice::from_ref(&event), kv)
            .await?;
        let ops = state.apply_with_body(seq, ts, event.schema_version, &payload, None)?;
        self.store.apply_index(space, seq, &ops).await?;
        Ok(seq)
    }
}

#[cfg(test)]
mod shred_tests {
    //! SPEC-02 (a): forget crypto-shreds. With the store file, the full event log, every
    //! snapshot and the space key in hand, the forgotten body cannot be recovered.

    use super::*;
    use crate::store::SqliteStore;

    fn mem(content: &str, label: &str) -> NewMemory {
        NewMemory {
            memory_type: MemoryType::Fact,
            content: content.into(),
            labels: vec![Label::new(label).expect("label")],
            provenance: Provenance {
                source: "manual".into(),
                actor: "o".into(),
                ts: 1,
                derivation: "verbatim".into(),
                origin_ref: None,
                supersedes: None,
            },
            confidence: 1.0,
        }
    }

    fn files_contain(dir: &Path, needle: &[u8]) -> bool {
        std::fs::read_dir(dir).expect("ls").any(|e| {
            let bytes = std::fs::read(e.expect("entry").path()).expect("read");
            bytes.windows(needle.len()).any(|w| w == needle)
        })
    }

    #[tokio::test]
    async fn forget_makes_the_body_unrecoverable() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("vault.db");
        let setup = Setup::with_master_key(MasterKey::from_bytes([0x33; 32])).expect("setup");
        let master = setup.master_key.clone();
        let marker = "shred-marker-4c1d9e";
        let label = "shredlabel";
        let keep = "keep-marker-77aa01";

        let mut v = Vault::init(
            SqliteStore::open_with_master(&path, &master).expect("open"),
            &setup,
        )
        .await
        .expect("init");
        let sp = v.personal_space();
        let id = v
            .propose_memory(&sp, mem(marker, label))
            .await
            .expect("propose");
        v.accept_memory(&sp, id).await.expect("accept");
        let kept = v
            .propose_memory(&sp, mem(keep, "other"))
            .await
            .expect("propose");
        v.accept_memory(&sp, kept).await.expect("accept");
        v.snapshot().await.expect("snapshot captures the content");
        // The logical scan is meaningful: before forget, the marker is readable with the keys.
        assert!(
            v.store().any_value_contains(marker.as_bytes()),
            "scan sanity check"
        );

        v.forget_memory(&sp, id).await.expect("forget");
        let keys_in_hand = v.crypto.get(&sp).cloned().expect("space keys");
        drop(v);

        // 1. Raw bytes of every file on disk (db, WAL, SHM): no marker.
        assert!(!files_contain(dir.path(), marker.as_bytes()));

        // 2. Every table, read *with* the database key: no marker, no label.
        let store = SqliteStore::open_with_master(&path, &master).expect("reopen store");
        assert!(
            !store.any_value_contains(marker.as_bytes()),
            "content survives in some table"
        );
        assert!(
            !store.any_value_contains(label.as_bytes()),
            "label survives in some table"
        );
        assert!(
            store.any_value_contains(keep.as_bytes()),
            "unrelated memory intact"
        );

        // 3. The event log still holds the sealed body; nothing in hand opens it.
        assert!(store
            .kv_get(NS_OBJECT_KEYS, &object_key_name(&sp, &id))
            .await
            .expect("kv")
            .is_none());
        let events = store.read_from(&sp, 1).await.expect("events");
        let mut found = false;
        for e in events
            .iter()
            .filter(|e| e.kind == EventKind::MemoryProposed)
        {
            let p = e
                .open(&sp, &keys_in_hand.payload, &Migrations::current())
                .expect("payload opens with space key");
            let EventPayload::MemoryProposed(p) = p else {
                continue;
            };
            if p.memory_id != id {
                continue;
            }
            found = true;
            let MemoryBodyRef::Sealed(body) = p.body else {
                panic!("v2 bodies are sealed")
            };
            assert!(!String::from_utf8_lossy(&body.ct).contains(marker));
            assert!(
                body.open(&keys_in_hand.payload, b"").is_err(),
                "space payload key cannot open it"
            );
            assert!(
                body.open(&keys_in_hand.object_wrap, b"").is_err(),
                "object-wrap key cannot open it"
            );
            assert!(
                !keys_in_hand.payload.contains(&body.kid)
                    && !keys_in_hand.object_wrap.contains(&body.kid)
            );
        }
        assert!(
            found,
            "proposal event still in the log (events are never deleted)"
        );

        // 4. Snapshots: the current snapshot no longer holds the content.
        let snap = store
            .load_snapshot(&sp)
            .await
            .expect("snap")
            .expect("present");
        let pt = snap
            .state
            .open(&keys_in_hand.payload, &snapshot_ad(&sp, snap.seq))
            .expect("opens");
        assert!(!pt.windows(marker.len()).any(|w| w == marker.as_bytes()));

        // 5. Reopen and full rebuild agree: tombstone without content.
        let mut v = Vault::open(store, &master).await.expect("open");
        let check = |v: &Vault<SqliteStore>| {
            let m = &v.state(&sp).expect("s").memories[&id];
            assert_eq!(m.status, MemoryStatus::Forgotten);
            assert!(m.content.is_none() && m.labels.is_empty());
        };
        check(&v);
        v.rebuild().await.expect("rebuild");
        check(&v);
        assert_eq!(
            v.state(&sp).expect("s").memories[&kept].content.as_deref(),
            Some(keep)
        );
    }

    #[tokio::test]
    async fn interrupted_forget_is_completed_on_open() {
        let setup = Setup::with_master_key(MasterKey::from_bytes([0x34; 32])).expect("setup");
        let mut v = Vault::init(
            SqliteStore::open_in_memory(&setup.master_key.db_key().expect("db")).expect("open"),
            &setup,
        )
        .await
        .expect("init");
        let sp = v.personal_space();
        let id = v
            .propose_memory(&sp, mem("half-forgotten", "x"))
            .await
            .expect("p");
        // Simulate a crash after the tombstone event but before the key is destroyed.
        v.commit(
            &sp,
            EventPayload::MemoryForgotten(MemoryForgotten {
                memory_id: id,
                reason: None,
            }),
        )
        .await
        .expect("tombstone");
        let name = object_key_name(&sp, &id);
        assert!(v
            .store()
            .kv_get(NS_OBJECT_KEYS, &name)
            .await
            .expect("kv")
            .is_some());
        let v = Vault::open(v.into_store(), &setup.master_key)
            .await
            .expect("reopen");
        assert!(
            v.store()
                .kv_get(NS_OBJECT_KEYS, &name)
                .await
                .expect("kv")
                .is_none(),
            "shred completed on open"
        );
    }
}

#[cfg(test)]
mod atomic_tests {
    //! ADR-0011 §7: the grant event and the KeyStore records commit together or not at all.
    use super::*;
    use crate::store::SqliteStore;

    fn put(k: &str) -> KvOp {
        KvOp::Put {
            ns: "requests".into(),
            key: k.into(),
            value: b"sealed".to_vec(),
        }
    }

    async fn vault() -> Vault<SqliteStore> {
        let setup = Setup::with_master_key(MasterKey::from_bytes([7; 32])).expect("setup");
        let store = SqliteStore::open_in_memory(&setup.master_key.db_key().expect("db key"))
            .expect("store");
        Vault::init(store, &setup).await.expect("init")
    }

    fn grant(v: &Vault<SqliteStore>) -> NewGrant {
        NewGrant {
            agent_id: AgentId::new(),
            labels: vec![Label::new("food").expect("label")],
            ops: Ops {
                read: true,
                write: false,
                act: false,
            },
            ttl_secs: 60,
            limits: Default::default(),
            issued_by: v.owner(),
        }
    }

    #[tokio::test]
    async fn grant_and_records_commit_together() {
        let mut v = vault().await;
        let sp = v.personal_space();
        v.store
            .kv_put("requests", "pending/1", b"x")
            .await
            .expect("seed");
        let id = v
            .issue_grant_with(
                &sp,
                GrantId::new(),
                grant(&v),
                GrantScope::Standing,
                vec![
                    KvOp::Delete {
                        ns: "requests".into(),
                        key: "pending/1".into(),
                    },
                    put("decided/1"),
                ],
            )
            .await
            .expect("issue");
        assert!(v.state(&sp).expect("s").grants.contains_key(&id));
        assert_eq!(
            v.store.kv_get("requests", "pending/1").await.expect("g"),
            None
        );
        assert!(v
            .store
            .kv_get("requests", "decided/1")
            .await
            .expect("g")
            .is_some());
    }

    #[tokio::test]
    async fn crash_between_event_and_records_leaves_neither() {
        let mut v = vault().await;
        let sp = v.personal_space();
        let head = v.state(&sp).expect("s").head;
        v.store
            .kv_put("requests", "pending/1", b"x")
            .await
            .expect("seed");
        // Fault injected *after* the event row is inserted, inside the same transaction.
        v.store
            .exec_test_sql(
                "CREATE TEMP TRIGGER crash BEFORE INSERT ON key_records WHEN NEW.k = 'decided/1'
                 BEGIN SELECT RAISE(ABORT, 'crash'); END;",
            )
            .expect("trigger");
        let err = v
            .issue_grant_with(
                &sp,
                GrantId::new(),
                grant(&v),
                GrantScope::Standing,
                vec![
                    KvOp::Delete {
                        ns: "requests".into(),
                        key: "pending/1".into(),
                    },
                    put("decided/1"),
                ],
            )
            .await;
        assert!(err.is_err());
        assert_eq!(
            v.store.head(&sp).await.expect("head"),
            head,
            "no event stored"
        );
        assert_eq!(
            v.state(&sp).expect("s").head,
            head,
            "nothing applied in memory"
        );
        assert!(v.state(&sp).expect("s").grants.is_empty());
        assert!(
            v.store
                .kv_get("requests", "pending/1")
                .await
                .expect("g")
                .is_some(),
            "request still pending"
        );
        // The vault keeps working: the next commit gets the same seq.
        v.store.exec_test_sql("DROP TRIGGER crash;").expect("drop");
        let id = v
            .issue_grant_with(
                &sp,
                GrantId::new(),
                grant(&v),
                GrantScope::Standing,
                vec![put("decided/1")],
            )
            .await
            .expect("retry");
        assert_eq!(v.state(&sp).expect("s").head, head + 1);
        assert!(v.state(&sp).expect("s").grants.contains_key(&id));
    }
}

#[cfg(test)]
mod reject_tests {
    //! ADR-0013: rejection = event + shred + keyed fingerprint, in one transaction.
    use super::*;
    use crate::store::SqliteStore;

    fn memory(text: &str) -> NewMemory {
        NewMemory {
            memory_type: MemoryType::Fact,
            content: text.into(),
            labels: vec![Label::new("food").expect("l")],
            provenance: Provenance::new("import:chatgpt", "owner-import", 1, "extract_v1"),
            confidence: 0.6,
        }
    }

    async fn vault() -> Vault<SqliteStore> {
        let setup = Setup::with_master_key(MasterKey::from_bytes([9; 32])).expect("setup");
        let store =
            SqliteStore::open_in_memory(&setup.master_key.db_key().expect("db")).expect("store");
        Vault::init(store, &setup).await.expect("init")
    }

    #[tokio::test]
    async fn reject_stores_only_a_keyed_fingerprint_and_survives_rotation() {
        let mut v = vault().await;
        let sp = v.personal_space();
        let id = v
            .propose_memory(&sp, memory("I prefer GREEN tea!"))
            .await
            .expect("p");
        v.reject_memory(&sp, id).await.expect("reject");
        let m = &v.state(&sp).expect("s").memories[&id];
        assert_eq!(
            (m.status, m.content.clone()),
            (MemoryStatus::Rejected, None)
        );
        assert!(
            v.store
                .kv_get(NS_OBJECT_KEYS, &object_key_name(&sp, &id))
                .await
                .expect("g")
                .is_none(),
            "object key shredded in the same transaction"
        );
        // The record name is exactly HMAC(reject key of the current generation, normalized).
        let crypto = v.crypto.get(&sp).expect("c");
        let kid = crypto.current_key().expect("k").kid();
        let want = rejected_name(
            &sp,
            &kid,
            &reject_fingerprint(&crypto.reject[&kid], "i prefer green tea").expect("fp"),
        );
        let names: Vec<String> = v
            .store
            .kv_list(NS_REJECTED, "")
            .await
            .expect("l")
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(names, vec![want]);
        assert!(v.is_rejected(&sp, "i prefer green tea.").await.expect("r"));
        assert!(!v.is_rejected(&sp, "I prefer black tea").await.expect("r"));
        // After a key rotation the old generation's fingerprint still matches.
        v.rotate_space_key(&sp).await.expect("rotate");
        assert!(v.is_rejected(&sp, "I prefer green tea").await.expect("r"));
        // Only proposals can be rejected.
        let ok = v
            .propose_memory(&sp, memory("Accepted one"))
            .await
            .expect("p");
        v.accept_memory(&sp, ok).await.expect("a");
        assert!(v.reject_memory(&sp, ok).await.is_err());
        assert_eq!(v.clear_rejected(&sp).await.expect("clear"), 1);
        assert!(!v.is_rejected(&sp, "I prefer green tea").await.expect("r"));
        // Reopened: still consistent (the event replays).
        let store = v.into_store();
        let v = Vault::open(store, &MasterKey::from_bytes([9; 32]))
            .await
            .expect("reopen");
        assert_eq!(
            v.state(&sp).expect("s").memories[&id].status,
            MemoryStatus::Rejected
        );
    }
}
