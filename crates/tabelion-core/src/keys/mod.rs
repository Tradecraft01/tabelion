//! Key hierarchy (SPEC-02, NEVER-BREAK §2).
//!
//! ```text
//! master_key ──HKDF "db"──────────▶ SQLCipher key
//!            ──HKDF "device-wrap"─▶ seals device identity (X25519) + signing (Ed25519) seeds
//!            ──recovery code──────▶ (wrapped copy in the key file)
//! space_key (random, per space, wrapped per member with an X25519 sealed box)
//!            ──HKDF "payload"─────▶ event + snapshot envelopes      (kid = kid(space_key))
//!            ──HKDF "object-wrap"─▶ wraps object keys               (kid = kid(space_key))
//! object_key (random, per memory) ─▶ memory body envelope           (kid = kid(object_key))
//! ```
//! SPEC-01 data stays readable through [`legacy_v0`] (decrypt-only, routed by `kid`).

use std::collections::BTreeMap;

use libsodium_rs::crypto_kdf::hkdf::sha256 as hkdf;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::error::CryptoError;

pub mod constants;
pub mod keychain;
pub mod layout;
pub mod legacy_v0;
pub mod master;
pub mod object;
pub mod recovery;
pub mod signing;
pub mod space;

pub use keychain::{
    ItemAccess, MacKeychainProvider, SecretBackend, SystemKeychain, KEYCHAIN_SERVICE,
};
pub use master::{
    change_passphrase, passphrase_kek, recover, reset_passphrase, unlock_with_passphrase,
    KdfParams, KeyFile, KeyProvider, MasterKey, Setup, SoftwareKeyProvider, KEY_FILE_V1,
    KEY_FILE_V2,
};
pub use object::{MemoryBody, ObjectKey};
pub use recovery::RecoveryCode;
pub use signing::DeviceSigningKey;
pub use space::{MemberKeyPair, SpaceKey};

/// Length of every symmetric key.
pub const KEY_LEN: usize = 32;
/// Length of a key id.
pub const KID_LEN: usize = 16;

/// A key id.
pub type Kid = [u8; KID_LEN];

pub(crate) fn sodium_init() -> Result<(), CryptoError> {
    libsodium_rs::ensure_init().map_err(|_| CryptoError::Init)
}

/// HKDF-SHA-256(salt = [`constants::HKDF_SALT`], ikm, info) → 32 bytes.
pub(crate) fn hkdf32(ikm: &[u8], info: &str) -> Result<Zeroizing<[u8; KEY_LEN]>, CryptoError> {
    sodium_init()?;
    let prk = hkdf::extract(Some(constants::HKDF_SALT), ikm).map_err(|_| CryptoError::Encrypt)?;
    let okm = Zeroizing::new(
        hkdf::expand(KEY_LEN, Some(info.as_bytes()), &prk).map_err(|_| CryptoError::Encrypt)?,
    );
    let mut out = Zeroizing::new([0u8; KEY_LEN]);
    if okm.len() != KEY_LEN {
        return Err(CryptoError::Encrypt);
    }
    out.copy_from_slice(&okm);
    Ok(out)
}

/// Public form of the v1 HKDF used throughout the hierarchy (known-answer tests, tooling).
pub fn hkdf_sha256_32(ikm: &[u8], info: &str) -> Result<Zeroizing<[u8; KEY_LEN]>, CryptoError> {
    hkdf32(ikm, info)
}

/// Key id of `key`: first 16 bytes of HKDF(key, "tabelion/v1/kid").
pub fn kid_of(key: &[u8; KEY_LEN]) -> Result<Kid, CryptoError> {
    let h = hkdf32(key, constants::INFO_KID)?;
    let mut kid = [0u8; KID_LEN];
    kid.copy_from_slice(&h[..KID_LEN]);
    Ok(kid)
}

/// Lowercase hex of any bytes (fingerprints).
pub fn kid_hex_bytes(bytes: &[u8]) -> String {
    hex(bytes)
}

/// Lowercase hex of a kid (storage keys, logs).
pub fn kid_hex(kid: &Kid) -> String {
    hex(kid)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(H[(b >> 4) as usize] as char);
        s.push(H[(b & 0x0f) as usize] as char);
    }
    s
}

pub(crate) fn random32() -> Result<[u8; KEY_LEN], CryptoError> {
    sodium_init()?;
    let mut b = [0u8; KEY_LEN];
    libsodium_rs::random::fill_bytes(&mut b);
    Ok(b)
}

/// A symmetric key that may seal and open envelopes.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SealingKey {
    key: [u8; KEY_LEN],
    kid: Kid,
}

impl SealingKey {
    /// Wrap raw key material; the kid is derived from the key.
    pub fn new(key: [u8; KEY_LEN]) -> Result<Self, CryptoError> {
        let kid = kid_of(&key)?;
        Ok(Self { key, kid })
    }

    /// `HKDF(parent, info)` with an explicit kid (derived keys share their parent's kid).
    pub(crate) fn derived(
        parent: &[u8; KEY_LEN],
        info: &str,
        kid: Kid,
    ) -> Result<Self, CryptoError> {
        Ok(Self {
            key: *hkdf32(parent, info)?,
            kid,
        })
    }

    /// The key id carried in envelopes sealed with this key.
    pub fn kid(&self) -> Kid {
        self.kid
    }

    pub(crate) fn bytes(&self) -> &[u8; KEY_LEN] {
        &self.key
    }
}

impl std::fmt::Debug for SealingKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SealingKey(kid={})", kid_hex(&self.kid))
    }
}

/// A key that can only open envelopes (legacy formats). [`crate::Encrypted::seal`] does not
/// accept it, so it can never be used for new encryption.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct DecryptOnlyKey {
    key: [u8; KEY_LEN],
    kid: Kid,
}

impl DecryptOnlyKey {
    pub(crate) fn new(key: [u8; KEY_LEN], kid: Kid) -> Self {
        Self { key, kid }
    }

    /// Key id.
    pub fn kid(&self) -> Kid {
        self.kid
    }
}

impl std::fmt::Debug for DecryptOnlyKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DecryptOnlyKey(kid={})", kid_hex(&self.kid))
    }
}

/// Opaque handle to key bytes, returned by resolvers.
pub struct KeyRef<'a>(pub(crate) &'a [u8; KEY_LEN]);

/// Finds the key for an envelope's `kid`.
pub trait KeyResolver {
    /// Key with id `kid`, if known.
    fn key_for(&self, kid: &Kid) -> Option<KeyRef<'_>>;
}

impl KeyResolver for SealingKey {
    fn key_for(&self, kid: &Kid) -> Option<KeyRef<'_>> {
        (*kid == self.kid).then_some(KeyRef(&self.key))
    }
}

impl KeyResolver for DecryptOnlyKey {
    fn key_for(&self, kid: &Kid) -> Option<KeyRef<'_>> {
        (*kid == self.kid).then_some(KeyRef(&self.key))
    }
}

#[derive(Clone)]
enum RingKey {
    Seal(SealingKey),
    Open(DecryptOnlyKey),
}

/// A set of keys addressed by kid, with one current sealing key.
#[derive(Clone, Default)]
pub struct KeyRing {
    keys: BTreeMap<Kid, RingKey>,
    current: Option<Kid>,
}

impl std::fmt::Debug for KeyRing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyRing")
            .field("kids", &self.keys.keys().map(kid_hex).collect::<Vec<_>>())
            .field("current", &self.current.as_ref().map(kid_hex))
            .finish()
    }
}

impl KeyRing {
    /// Empty ring.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a sealing key (does not change the current key).
    pub fn insert(&mut self, key: SealingKey) {
        self.keys.insert(key.kid(), RingKey::Seal(key));
    }

    /// Add a decrypt-only key.
    pub fn insert_decrypt_only(&mut self, key: DecryptOnlyKey) {
        self.keys.entry(key.kid()).or_insert(RingKey::Open(key));
    }

    /// Make `kid` the current sealing key. Fails if absent or decrypt-only.
    pub fn set_current(&mut self, kid: Kid) -> Result<(), CryptoError> {
        match self.keys.get(&kid) {
            Some(RingKey::Seal(_)) => {
                self.current = Some(kid);
                Ok(())
            }
            _ => Err(CryptoError::KeyMismatch),
        }
    }

    /// Current sealing key.
    pub fn current(&self) -> Option<&SealingKey> {
        match self.current.and_then(|k| self.keys.get(&k)) {
            Some(RingKey::Seal(k)) => Some(k),
            _ => None,
        }
    }

    /// Whether the ring holds `kid`.
    pub fn contains(&self, kid: &Kid) -> bool {
        self.keys.contains_key(kid)
    }
}

impl KeyResolver for KeyRing {
    fn key_for(&self, kid: &Kid) -> Option<KeyRef<'_>> {
        self.keys.get(kid).map(|k| match k {
            RingKey::Seal(k) => KeyRef(&k.key),
            RingKey::Open(k) => KeyRef(&k.key),
        })
    }
}

/// Raw 32-byte SQLCipher key (`PRAGMA key = "x'…'"`, no PBKDF).
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct DbKey([u8; KEY_LEN]);

impl DbKey {
    /// Wrap 32 bytes of key material directly.
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// Hex form for the SQLCipher raw-key pragma. Zeroised on drop.
    pub(crate) fn to_hex(&self) -> Zeroizing<String> {
        Zeroizing::new(hex(&self.0))
    }

    #[cfg(test)]
    pub(crate) fn bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

impl std::fmt::Debug for DbKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DbKey(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hkdf_is_rfc5869() {
        // RFC 5869 Appendix A.1, test case 1.
        let ikm = [0x0bu8; 22];
        let salt: Vec<u8> = (0x00..=0x0c).collect();
        let info: Vec<u8> = (0xf0..=0xf9).collect();
        let prk = hkdf::extract(Some(&salt), &ikm).expect("extract");
        let okm = hkdf::expand(42, Some(&info), &prk).expect("expand");
        assert_eq!(
            hex(&okm),
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
        );
    }

    #[test]
    fn kid_is_deterministic_and_key_specific() {
        assert_eq!(kid_of(&[1; 32]).expect("k"), kid_of(&[1; 32]).expect("k"));
        assert_ne!(kid_of(&[1; 32]).expect("k"), kid_of(&[2; 32]).expect("k"));
    }

    #[test]
    fn derived_keys_differ_by_info_and_share_kid() {
        let parent = [9u8; 32];
        let kid = kid_of(&parent).expect("kid");
        let a = SealingKey::derived(&parent, constants::INFO_PAYLOAD, kid).expect("a");
        let b = SealingKey::derived(&parent, constants::INFO_OBJECT_WRAP, kid).expect("b");
        assert_ne!(a.bytes(), b.bytes());
        assert_ne!(a.bytes(), &parent);
        assert_eq!(a.kid(), b.kid());
    }

    #[test]
    fn ring_resolves_by_kid_and_refuses_decrypt_only_as_current() {
        let mut ring = KeyRing::new();
        let s = SealingKey::new([3; 32]).expect("s");
        let legacy = DecryptOnlyKey::new([4; 32], [7; 16]);
        ring.insert(s.clone());
        ring.insert_decrypt_only(legacy);
        assert!(ring.current().is_none());
        assert!(ring.set_current([7; 16]).is_err());
        ring.set_current(s.kid()).expect("current");
        assert_eq!(ring.current().map(SealingKey::kid), Some(s.kid()));
        assert!(ring.key_for(&[7; 16]).is_some());
        assert!(ring.key_for(&[8; 16]).is_none());
        assert!(ring.contains(&s.kid()));
    }

    #[test]
    fn debug_never_prints_key_material() {
        let k = SealingKey::new([0xAB; 32]).expect("k");
        assert!(!format!("{k:?}").contains("abab"));
        assert_eq!(format!("{:?}", DbKey::from_bytes([1; 32])), "DbKey(..)");
    }

    #[test]
    fn hex_encoding() {
        assert_eq!(hex(&[0x0f, 0xa0]), "0fa0");
        assert_eq!(
            DbKey::from_bytes([0x0f; 32]).to_hex().as_str(),
            "0f".repeat(32)
        );
    }
}
