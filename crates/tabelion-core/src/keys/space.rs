//! space_key (per space) and member X25519 identities. Member access = space_key wrapped for
//! the member's public key with an X25519 sealed box (NEVER-BREAK §2).

use libsodium_rs::crypto_box;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::constants::{INFO_OBJECT_WRAP, INFO_PAYLOAD, INFO_REJECT_HASH};
use super::{kid_of, random32, sodium_init, Kid, SealingKey, KEY_LEN};
use crate::error::CryptoError;
use crate::ids::SpaceId;

/// A space key. Never stored in the clear: only as sealed boxes per member.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SpaceKey {
    key: [u8; KEY_LEN],
    kid: Kid,
}

impl SpaceKey {
    /// Fresh random space key.
    pub fn generate() -> Result<Self, CryptoError> {
        Self::from_bytes(random32()?)
    }

    fn from_bytes(key: [u8; KEY_LEN]) -> Result<Self, CryptoError> {
        let kid = kid_of(&key)?;
        Ok(Self { key, kid })
    }

    /// Generation id of this space key; shared by its derived keys.
    pub fn kid(&self) -> Kid {
        self.kid
    }

    /// Event/snapshot payload key: `HKDF(space_key, "tabelion/v1/payload")`, kid = space kid.
    pub fn payload_key(&self) -> Result<SealingKey, CryptoError> {
        SealingKey::derived(&self.key, INFO_PAYLOAD, self.kid)
    }

    /// Object-key wrapping key: `HKDF(space_key, "tabelion/v1/object-wrap")`, kid = space kid.
    pub fn object_wrap_key(&self) -> Result<SealingKey, CryptoError> {
        SealingKey::derived(&self.key, INFO_OBJECT_WRAP, self.kid)
    }

    /// HMAC-SHA-256 key for rejected-text fingerprints: `HKDF(space_key,
    /// "tabelion/v1/reject-hash")` (ADR-0013).
    pub fn reject_hash_key(&self) -> Result<Zeroizing<[u8; KEY_LEN]>, CryptoError> {
        super::hkdf32(&self.key, INFO_REJECT_HASH)
    }
}

impl std::fmt::Debug for SpaceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SpaceKey(kid={})", super::kid_hex(&self.kid))
    }
}

/// Sealed-box plaintext: space id || key, so a wrap cannot be replayed into another space.
fn wrap_plaintext(space: &SpaceId, key: &SpaceKey) -> Zeroizing<Vec<u8>> {
    let mut pt = Zeroizing::new(Vec::with_capacity(16 + KEY_LEN));
    pt.extend_from_slice(space.as_bytes());
    pt.extend_from_slice(&key.key);
    pt
}

/// Wrap `key` for a member public key (anyone can wrap; only the member can unwrap).
pub fn wrap_for(
    space: &SpaceId,
    key: &SpaceKey,
    member_pk: &[u8; 32],
) -> Result<Vec<u8>, CryptoError> {
    sodium_init()?;
    let pk = crypto_box::PublicKey::from_bytes(member_pk).map_err(|_| CryptoError::Encrypt)?;
    crypto_box::seal_box(&wrap_plaintext(space, key), &pk).map_err(|_| CryptoError::Encrypt)
}

/// An X25519 identity keypair (member key). Stored as a seed sealed under the device key.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct MemberKeyPair {
    seed: [u8; 32],
    pk: [u8; 32],
}

impl MemberKeyPair {
    /// Fresh keypair.
    pub fn generate() -> Result<Self, CryptoError> {
        Self::from_seed(random32()?)
    }

    /// Deterministic keypair from a 32-byte seed.
    pub fn from_seed(seed: [u8; 32]) -> Result<Self, CryptoError> {
        sodium_init()?;
        let kp = crypto_box::KeyPair::from_seed(&seed).map_err(|_| CryptoError::Encrypt)?;
        Ok(Self {
            seed,
            pk: *kp.public_key.as_bytes(),
        })
    }

    /// Public key (shared in `MemberAdded`).
    pub fn public_key(&self) -> [u8; 32] {
        self.pk
    }

    pub(crate) fn seed(&self) -> &[u8; 32] {
        &self.seed
    }

    /// Open a sealed-box wrap of `space`'s key.
    pub fn unwrap_space_key(
        &self,
        space: &SpaceId,
        sealed: &[u8],
    ) -> Result<SpaceKey, CryptoError> {
        sodium_init()?;
        let kp = crypto_box::KeyPair::from_seed(&self.seed).map_err(|_| CryptoError::Decrypt)?;
        let pt = Zeroizing::new(
            crypto_box::open_sealed_box(sealed, &kp.public_key, &kp.secret_key)
                .map_err(|_| CryptoError::Decrypt)?,
        );
        if pt.len() != 16 + KEY_LEN || pt[..16] != space.as_bytes()[..] {
            return Err(CryptoError::Decrypt);
        }
        let mut k = [0u8; KEY_LEN];
        k.copy_from_slice(&pt[16..]);
        SpaceKey::from_bytes(k)
    }
}

impl std::fmt::Debug for MemberKeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MemberKeyPair(pk={})", super::hex(&self.pk))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_unwrap_and_isolation() {
        let space = SpaceId::new();
        let key = SpaceKey::generate().expect("key");
        let alice = MemberKeyPair::generate().expect("a");
        let bob = MemberKeyPair::generate().expect("b");
        let w = wrap_for(&space, &key, &alice.public_key()).expect("wrap");
        assert_eq!(
            alice.unwrap_space_key(&space, &w).expect("unwrap").kid(),
            key.kid()
        );
        assert!(
            bob.unwrap_space_key(&space, &w).is_err(),
            "other member cannot unwrap"
        );
        assert!(
            alice.unwrap_space_key(&SpaceId::new(), &w).is_err(),
            "bound to space"
        );
        let mut t = w.clone();
        t[40] ^= 1;
        assert!(alice.unwrap_space_key(&space, &t).is_err(), "tamper");
    }

    #[test]
    fn keypair_from_seed_is_deterministic() {
        let a = MemberKeyPair::from_seed([5; 32]).expect("a");
        assert_eq!(
            a.public_key(),
            MemberKeyPair::from_seed([5; 32]).expect("a").public_key()
        );
    }

    #[test]
    fn derived_keys_share_generation_kid() {
        let k = SpaceKey::generate().expect("k");
        assert_eq!(k.payload_key().expect("p").kid(), k.kid());
        assert_eq!(k.object_wrap_key().expect("o").kid(), k.kid());
        assert_ne!(
            k.payload_key().expect("p").bytes(),
            k.object_wrap_key().expect("o").bytes()
        );
    }
}
