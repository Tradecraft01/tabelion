//! Versioned envelope `{v, alg, kid, nonce, ct}` (NEVER-BREAK §2).
//!
//! v1 alg 0x01 = XChaCha20-Poly1305 (IETF), via libsodium. Decrypt dispatches on `alg` so new
//! algorithms are added as new ids and old ciphertext stays readable. Unknown `v`/`alg` is an
//! explicit error, never a panic.

use libsodium_rs::crypto_aead::xchacha20poly1305 as aead;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::error::CryptoError;
use crate::keys::{sodium_init, KeyResolver, Kid, SealingKey};

/// Envelope format version 1.
pub const ENVELOPE_V1: u8 = 1;
/// Algorithm id 0x01: XChaCha20-Poly1305 (IETF construction, 24-byte nonce).
pub const ALG_XCHACHA20POLY1305: u8 = 0x01;
/// Nonce length for [`ALG_XCHACHA20POLY1305`].
pub const XCHACHA_NONCE_LEN: usize = 24;

/// An encrypted payload. The field set is frozen by NEVER-BREAK §2.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Encrypted {
    /// Envelope format version.
    pub v: u8,
    /// Algorithm id.
    pub alg: u8,
    /// Id of the key that sealed this envelope.
    pub kid: Kid,
    /// Nonce (length depends on `alg`).
    pub nonce: Vec<u8>,
    /// Ciphertext including the authentication tag.
    pub ct: Vec<u8>,
}

impl Encrypted {
    /// Seal `plaintext` with the current default algorithm, binding `ad` as associated data.
    /// Only [`SealingKey`] is accepted: decrypt-only (legacy) keys can never seal.
    pub fn seal(key: &SealingKey, plaintext: &[u8], ad: &[u8]) -> Result<Self, CryptoError> {
        sodium_init()?;
        let nonce = aead::Nonce::generate();
        let k = aead::Key::from_bytes(key.bytes()).map_err(|_| CryptoError::Encrypt)?;
        let ct =
            aead::encrypt(plaintext, Some(ad), &nonce, &k).map_err(|_| CryptoError::Encrypt)?;
        Ok(Self {
            v: ENVELOPE_V1,
            alg: ALG_XCHACHA20POLY1305,
            kid: key.kid(),
            nonce: nonce.as_bytes().to_vec(),
            ct,
        })
    }

    /// Open the envelope with the key `keys` holds for its `kid`. Fails on unknown
    /// version/algorithm, unknown kid, or tampering.
    pub fn open(
        &self,
        keys: &(impl KeyResolver + ?Sized),
        ad: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
        if self.v != ENVELOPE_V1 {
            return Err(CryptoError::UnknownVersion(self.v));
        }
        match self.alg {
            ALG_XCHACHA20POLY1305 => {
                let key = keys.key_for(&self.kid).ok_or(CryptoError::KeyMismatch)?;
                sodium_init()?;
                let nonce =
                    aead::Nonce::try_from_slice(&self.nonce).map_err(|_| CryptoError::Decrypt)?;
                let k = aead::Key::from_bytes(key.0).map_err(|_| CryptoError::Decrypt)?;
                aead::decrypt(&self.ct, Some(ad), &nonce, &k)
                    .map(Zeroizing::new)
                    .map_err(|_| CryptoError::Decrypt)
            }
            other => Err(CryptoError::UnknownAlgorithm(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(b: u8) -> SealingKey {
        SealingKey::new([b; 32]).expect("key")
    }

    #[test]
    fn roundtrip() {
        let k = key(1);
        let e = Encrypted::seal(&k, b"hello", b"ad").expect("seal");
        assert_eq!(e.v, ENVELOPE_V1);
        assert_eq!(e.alg, ALG_XCHACHA20POLY1305);
        assert_eq!(e.nonce.len(), XCHACHA_NONCE_LEN);
        assert_eq!(e.open(&k, b"ad").expect("open").as_slice(), b"hello");
    }

    #[test]
    fn nonces_are_fresh() {
        let k = key(1);
        let a = Encrypted::seal(&k, b"x", b"").expect("seal");
        let b = Encrypted::seal(&k, b"x", b"").expect("seal");
        assert_ne!(a.nonce, b.nonce);
        assert_ne!(a.ct, b.ct);
    }

    #[test]
    fn tamper_is_detected() {
        let k = key(1);
        let mut e = Encrypted::seal(&k, b"hello", b"ad").expect("seal");
        e.ct[0] ^= 1;
        assert_eq!(e.open(&k, b"ad"), Err(CryptoError::Decrypt));
    }

    #[test]
    fn wrong_ad_is_detected() {
        let k = key(1);
        let e = Encrypted::seal(&k, b"hello", b"ad").expect("seal");
        assert_eq!(e.open(&k, b"other"), Err(CryptoError::Decrypt));
    }

    #[test]
    fn wrong_key_is_rejected() {
        let e = Encrypted::seal(&key(1), b"hello", b"").expect("seal");
        assert_eq!(e.open(&key(2), b""), Err(CryptoError::KeyMismatch));
    }

    #[test]
    fn unknown_alg_and_version_are_explicit_errors() {
        let k = key(1);
        let mut e = Encrypted::seal(&k, b"hello", b"").expect("seal");
        e.alg = 0x7f;
        assert_eq!(e.open(&k, b""), Err(CryptoError::UnknownAlgorithm(0x7f)));
        e.alg = ALG_XCHACHA20POLY1305;
        e.v = 9;
        assert_eq!(e.open(&k, b""), Err(CryptoError::UnknownVersion(9)));
    }

    #[test]
    fn decrypt_only_key_opens_its_kid() {
        let k = key(1);
        let e = Encrypted::seal(&k, b"hello", b"").expect("seal");
        let legacy = crate::keys::DecryptOnlyKey::new([1; 32], k.kid());
        assert_eq!(e.open(&legacy, b"").expect("open").as_slice(), b"hello");
    }

    #[test]
    fn bad_nonce_length_is_an_error_not_a_panic() {
        let k = key(1);
        let mut e = Encrypted::seal(&k, b"hello", b"").expect("seal");
        e.nonce.truncate(3);
        assert_eq!(e.open(&k, b""), Err(CryptoError::Decrypt));
    }
}
