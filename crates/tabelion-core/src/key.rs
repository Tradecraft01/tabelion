//! The 32-byte key supplied to the vault.
//!
//! SPEC-01 assumes "a 32-byte key is supplied"; the full master → space → object hierarchy is
//! SPEC-02. To avoid using one key with two different ciphers, the supplied key is split with
//! libsodium's `crypto_kdf` (BLAKE2b) into:
//! - a database key (SQLCipher page encryption, AES-256), and
//! - a payload key (event/snapshot envelopes, XChaCha20-Poly1305).

use libsodium_rs::{crypto_generichash, crypto_kdf};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::error::CryptoError;

/// Length of every key handled in SPEC-01.
pub const KEY_LEN: usize = 32;
/// Length of a key id in the envelope.
pub const KID_LEN: usize = 16;

const KDF_CONTEXT: &[u8; 8] = b"tabelion";
const SUBKEY_DB: u64 = 1;
const SUBKEY_PAYLOAD: u64 = 2;
const KID_DOMAIN: &[u8] = b"tabelion.kid.v1";

pub(crate) fn sodium_init() -> Result<(), CryptoError> {
    libsodium_rs::ensure_init().map_err(|_| CryptoError::Init)
}

fn derive(master: &[u8; KEY_LEN], id: u64) -> Result<[u8; KEY_LEN], CryptoError> {
    sodium_init()?;
    let k = crypto_kdf::Key::from(*master);
    let sub = Zeroizing::new(
        crypto_kdf::derive_from_key(KEY_LEN, id, KDF_CONTEXT, &k)
            .map_err(|_| CryptoError::Encrypt)?,
    );
    let mut out = [0u8; KEY_LEN];
    if sub.len() != KEY_LEN {
        return Err(CryptoError::Encrypt);
    }
    out.copy_from_slice(&sub);
    Ok(out)
}

/// The key supplied by the caller (in SPEC-02 this will come from the key hierarchy).
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct VaultKey([u8; KEY_LEN]);

impl VaultKey {
    /// Wrap 32 bytes of key material. The caller's copy should be zeroised by the caller.
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// Generate a random key (libsodium CSPRNG).
    pub fn generate() -> Result<Self, CryptoError> {
        sodium_init()?;
        let mut b = [0u8; KEY_LEN];
        libsodium_rs::random::fill_bytes(&mut b);
        Ok(Self(b))
    }

    /// Derive the SQLCipher database key.
    pub fn db_key(&self) -> Result<DbKey, CryptoError> {
        derive(&self.0, SUBKEY_DB).map(DbKey)
    }

    /// Derive the payload key used for event and snapshot envelopes.
    pub fn payload_key(&self) -> Result<PayloadKey, CryptoError> {
        PayloadKey::from_bytes(derive(&self.0, SUBKEY_PAYLOAD)?)
    }
}

impl std::fmt::Debug for VaultKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VaultKey(..)")
    }
}

/// Raw key for SQLCipher (`PRAGMA key = "x'…'"`, no PBKDF).
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct DbKey([u8; KEY_LEN]);

impl DbKey {
    /// Wrap 32 bytes of key material directly (tests and SPEC-02 providers).
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// Hex form for the SQLCipher raw-key pragma. Zeroised on drop.
    pub(crate) fn to_hex(&self) -> Zeroizing<String> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut s = Zeroizing::new(String::with_capacity(KEY_LEN * 2));
        for b in self.0.iter() {
            s.push(HEX[(b >> 4) as usize] as char);
            s.push(HEX[(b & 0x0f) as usize] as char);
        }
        s
    }
}

impl std::fmt::Debug for DbKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DbKey(..)")
    }
}

/// Symmetric key for payload envelopes, with its key id.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct PayloadKey {
    key: [u8; KEY_LEN],
    kid: [u8; KID_LEN],
}

impl PayloadKey {
    /// Wrap 32 bytes of key material; the key id is a keyed BLAKE2b hash of a fixed domain
    /// string, so it identifies the key without revealing anything about it.
    pub fn from_bytes(key: [u8; KEY_LEN]) -> Result<Self, CryptoError> {
        sodium_init()?;
        let h = crypto_generichash::generichash(KID_DOMAIN, Some(&key), KID_LEN)
            .map_err(|_| CryptoError::Encrypt)?;
        let mut kid = [0u8; KID_LEN];
        if h.len() != KID_LEN {
            return Err(CryptoError::Encrypt);
        }
        kid.copy_from_slice(&h);
        Ok(Self { key, kid })
    }

    /// The key id carried in envelopes sealed with this key.
    pub fn kid(&self) -> [u8; KID_LEN] {
        self.kid
    }

    pub(crate) fn bytes(&self) -> &[u8; KEY_LEN] {
        &self.key
    }
}

impl std::fmt::Debug for PayloadKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PayloadKey(kid={:02x?})", self.kid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subkeys_are_distinct_and_deterministic() {
        let vk = VaultKey::from_bytes([7u8; 32]);
        let db1 = vk.db_key().expect("db");
        let db2 = vk.db_key().expect("db");
        let pk = vk.payload_key().expect("pk");
        assert_eq!(db1.0, db2.0);
        assert_ne!(db1.0, *pk.bytes());
        assert_ne!(db1.0, [7u8; 32]);
    }

    #[test]
    fn kid_depends_on_key() {
        let a = PayloadKey::from_bytes([1u8; 32]).expect("a");
        let b = PayloadKey::from_bytes([2u8; 32]).expect("b");
        assert_ne!(a.kid(), b.kid());
        assert_eq!(a.kid(), PayloadKey::from_bytes([1u8; 32]).expect("a").kid());
    }

    #[test]
    fn debug_never_prints_key_material() {
        let vk = VaultKey::from_bytes([0xAB; 32]);
        assert_eq!(format!("{vk:?}"), "VaultKey(..)");
        let dbg = format!("{:?}", vk.db_key().expect("db"));
        assert_eq!(dbg, "DbKey(..)");
        assert!(!format!("{:?}", vk.payload_key().expect("pk")).contains("ab, ab"));
    }

    #[test]
    fn generate_produces_distinct_keys() {
        let a = VaultKey::generate().expect("gen");
        let b = VaultKey::generate().expect("gen");
        assert_ne!(a.0, b.0);
    }

    #[test]
    fn hex_encoding() {
        let k = DbKey::from_bytes([0x0f; 32]);
        assert_eq!(k.to_hex().as_str(), "0f".repeat(32));
    }
}
