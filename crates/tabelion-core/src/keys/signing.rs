//! Device signing key (Ed25519), generated at init; public key exported for the ledger
//! verifier (SPEC-03).

use libsodium_rs::crypto_sign;
use zeroize::{Zeroize, ZeroizeOnDrop};

use super::{random32, sodium_init};
use crate::error::CryptoError;

/// Ed25519 signing key, stored as a seed sealed under the device key.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct DeviceSigningKey {
    seed: [u8; 32],
    pk: [u8; 32],
}

impl DeviceSigningKey {
    /// Fresh key.
    pub fn generate() -> Result<Self, CryptoError> {
        Self::from_seed(random32()?)
    }

    /// Deterministic key from a seed.
    pub fn from_seed(seed: [u8; 32]) -> Result<Self, CryptoError> {
        sodium_init()?;
        let kp = crypto_sign::keypair_from_seed(&seed).map_err(|_| CryptoError::Encrypt)?;
        Ok(Self {
            seed,
            pk: *kp.public_key.as_bytes(),
        })
    }

    /// Public key (exportable).
    pub fn public_key(&self) -> [u8; 32] {
        self.pk
    }

    pub(crate) fn seed(&self) -> &[u8; 32] {
        &self.seed
    }

    /// Detached Ed25519 signature over `msg`.
    pub fn sign(&self, msg: &[u8]) -> Result<[u8; 64], CryptoError> {
        let kp = crypto_sign::keypair_from_seed(&self.seed).map_err(|_| CryptoError::Encrypt)?;
        crypto_sign::sign_detached(msg, &kp.secret_key).map_err(|_| CryptoError::Encrypt)
    }

    /// Verify a detached signature.
    pub fn verify(pk: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> bool {
        if sodium_init().is_err() {
            return false;
        }
        crypto_sign::PublicKey::from_bytes(pk)
            .map(|pk| crypto_sign::verify_detached(sig, msg, &pk))
            .unwrap_or(false)
    }
}

impl std::fmt::Debug for DeviceSigningKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DeviceSigningKey(pk={})", super::hex(&self.pk))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_verify() {
        let k = DeviceSigningKey::generate().expect("k");
        let sig = k.sign(b"entry").expect("sign");
        assert!(DeviceSigningKey::verify(&k.public_key(), b"entry", &sig));
        assert!(!DeviceSigningKey::verify(&k.public_key(), b"other", &sig));
        let other = DeviceSigningKey::generate().expect("o");
        assert!(!DeviceSigningKey::verify(
            &other.public_key(),
            b"entry",
            &sig
        ));
        assert_eq!(
            DeviceSigningKey::from_seed([1; 32])
                .expect("a")
                .public_key(),
            DeviceSigningKey::from_seed([1; 32])
                .expect("b")
                .public_key()
        );
    }
}
