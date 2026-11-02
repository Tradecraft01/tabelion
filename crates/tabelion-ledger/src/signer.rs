//! Signing interface. The ledger never sees private keys of the core: the core's device key
//! implements [`Signer`]. [`Ed25519Signer`] is a software signer for tools and tests.

use libsodium_rs::{crypto_hash::sha256, crypto_sign};
use zeroize::Zeroizing;

use crate::entry::{Hash, Id, PublicKey, Sig};
use crate::LedgerError;

/// Produces Ed25519 signatures over entry hashes.
pub trait Signer: Sync {
    /// Public key that verifies this signer's signatures.
    fn public_key(&self) -> PublicKey;
    /// Ed25519 signature over `hash`.
    fn sign_hash(&self, hash: &Hash) -> Result<Sig, LedgerError>;
}

fn init() -> Result<(), LedgerError> {
    libsodium_rs::ensure_init().map_err(|_| LedgerError::Crypto)
}

/// Software Ed25519 signer.
pub struct Ed25519Signer {
    seed: Zeroizing<[u8; 32]>,
    pk: PublicKey,
}

impl Ed25519Signer {
    /// Deterministic signer from a 32-byte seed.
    pub fn from_seed(seed: [u8; 32]) -> Result<Self, LedgerError> {
        init()?;
        let kp = crypto_sign::keypair_from_seed(&seed).map_err(|_| LedgerError::Crypto)?;
        Ok(Self {
            seed: Zeroizing::new(seed),
            pk: *kp.public_key.as_bytes(),
        })
    }
}

impl Signer for Ed25519Signer {
    fn public_key(&self) -> PublicKey {
        self.pk
    }

    fn sign_hash(&self, hash: &Hash) -> Result<Sig, LedgerError> {
        let kp = crypto_sign::keypair_from_seed(&self.seed).map_err(|_| LedgerError::Crypto)?;
        crypto_sign::sign_detached(hash, &kp.secret_key).map_err(|_| LedgerError::Crypto)
    }
}

impl std::fmt::Debug for Ed25519Signer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Ed25519Signer(pk={})", crate::hex::encode(&self.pk))
    }
}

/// Verify an Ed25519 signature over `hash`.
pub fn verify_sig(pk: &PublicKey, hash: &Hash, sig: &Sig) -> bool {
    if init().is_err() {
        return false;
    }
    crypto_sign::PublicKey::from_bytes(pk)
        .map(|pk| crypto_sign::verify_detached(sig, hash, &pk))
        .unwrap_or(false)
}

/// Device actor id derived from a signing key: first 16 bytes of SHA-256(pk).
pub fn device_id(pk: &PublicKey) -> Id {
    let h = sha256::hash(pk);
    let mut id = [0u8; 16];
    id.copy_from_slice(&h[..16]);
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify() {
        let s = Ed25519Signer::from_seed([1; 32]).expect("signer");
        let sig = s.sign_hash(&[9; 32]).expect("sign");
        assert!(verify_sig(&s.public_key(), &[9; 32], &sig));
        assert!(!verify_sig(&s.public_key(), &[8; 32], &sig));
        assert!(!verify_sig(&[0; 32], &[9; 32], &sig));
        assert!(!format!("{s:?}").contains("0101"));
    }
}
