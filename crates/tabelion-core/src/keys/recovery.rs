//! 12-word recovery code (BIP39 English wordlist and checksum; 128-bit entropy).

use libsodium_rs::crypto_hash::sha256;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::constants::{INFO_RECOVERY, RECOVERY_ENTROPY_LEN, RECOVERY_WORDS};
use super::{hkdf32, sodium_init, SealingKey};
use crate::error::CryptoError;

const WORDLIST_TXT: &str = include_str!("bip39_english.txt");

fn wordlist() -> Vec<&'static str> {
    WORDLIST_TXT.lines().collect()
}

/// A recovery code. Shown once at setup; never stored.
#[derive(Clone, Zeroize, ZeroizeOnDrop, PartialEq, Eq)]
pub struct RecoveryCode {
    entropy: [u8; RECOVERY_ENTROPY_LEN],
}

impl RecoveryCode {
    /// Fresh random code.
    pub fn generate() -> Result<Self, CryptoError> {
        sodium_init()?;
        let mut entropy = [0u8; RECOVERY_ENTROPY_LEN];
        libsodium_rs::random::fill_bytes(&mut entropy);
        Ok(Self { entropy })
    }

    /// Code from raw entropy (test vectors).
    pub fn from_entropy(entropy: [u8; RECOVERY_ENTROPY_LEN]) -> Self {
        Self { entropy }
    }

    fn checksum(entropy: &[u8; RECOVERY_ENTROPY_LEN]) -> u8 {
        // 128-bit entropy → 4 checksum bits (top nibble of SHA-256).
        sha256::hash(entropy)[0] >> 4
    }

    /// The 12 words, space separated.
    pub fn words(&self) -> Zeroizing<String> {
        let list = wordlist();
        // 132 bits = entropy (128) || checksum (4), read as 12 × 11-bit indices.
        let mut bits = Zeroizing::new([0u8; RECOVERY_ENTROPY_LEN + 1]);
        bits[..RECOVERY_ENTROPY_LEN].copy_from_slice(&self.entropy);
        bits[RECOVERY_ENTROPY_LEN] = Self::checksum(&self.entropy) << 4;
        let mut out = Zeroizing::new(String::new());
        for i in 0..RECOVERY_WORDS {
            let mut idx = 0usize;
            for b in 0..11 {
                let pos = i * 11 + b;
                let bit = (bits[pos / 8] >> (7 - pos % 8)) & 1;
                idx = (idx << 1) | bit as usize;
            }
            if i > 0 {
                out.push(' ');
            }
            out.push_str(list.get(idx).copied().unwrap_or_default());
        }
        out
    }

    /// Parse 12 words (case-insensitive, any whitespace). Verifies the checksum.
    pub fn parse(words: &str) -> Result<Self, CryptoError> {
        let list = wordlist();
        let ws: Vec<String> = words.split_whitespace().map(str::to_lowercase).collect();
        if ws.len() != RECOVERY_WORDS {
            return Err(CryptoError::InvalidRecoveryCode);
        }
        let mut bits = Zeroizing::new([0u8; RECOVERY_ENTROPY_LEN + 1]);
        for (i, w) in ws.iter().enumerate() {
            let idx = list
                .binary_search(&w.as_str())
                .map_err(|_| CryptoError::InvalidRecoveryCode)?;
            for b in 0..11 {
                if (idx >> (10 - b)) & 1 == 1 {
                    let pos = i * 11 + b;
                    bits[pos / 8] |= 1 << (7 - pos % 8);
                }
            }
        }
        let mut entropy = [0u8; RECOVERY_ENTROPY_LEN];
        entropy.copy_from_slice(&bits[..RECOVERY_ENTROPY_LEN]);
        let code = Self { entropy };
        if bits[RECOVERY_ENTROPY_LEN] >> 4 != Self::checksum(&code.entropy) {
            return Err(CryptoError::InvalidRecoveryCode);
        }
        Ok(code)
    }

    /// Key-encryption key that wraps master_key: `HKDF(entropy, "tabelion/v1/recovery")`.
    pub(crate) fn kek(&self) -> Result<SealingKey, CryptoError> {
        SealingKey::new(*hkdf32(&self.entropy, INFO_RECOVERY)?)
    }
}

impl std::fmt::Debug for RecoveryCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RecoveryCode(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::super::constants::BIP39_WORDLIST_SHA256;
    use super::*;

    #[test]
    fn wordlist_is_the_bip39_english_list() {
        let list = wordlist();
        assert_eq!(list.len(), 2048);
        assert!(
            list.windows(2).all(|w| w[0] < w[1]),
            "sorted (binary search relies on it)"
        );
        assert_eq!(
            super::super::hex(&sha256::hash(WORDLIST_TXT.as_bytes())),
            BIP39_WORDLIST_SHA256
        );
    }

    #[test]
    fn bip39_test_vectors() {
        // Trezor reference vectors (entropy → mnemonic).
        let zero = RecoveryCode::from_entropy([0; 16]);
        assert_eq!(zero.words().as_str(), "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about");
        let sevens = RecoveryCode::from_entropy([0x7f; 16]);
        assert_eq!(
            sevens.words().as_str(),
            "legal winner thank year wave sausage worth useful legal winner thank yellow"
        );
        let ff = RecoveryCode::from_entropy([0xff; 16]);
        assert_eq!(
            ff.words().as_str(),
            "zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo wrong"
        );
    }

    #[test]
    fn roundtrip_and_checksum() {
        let c = RecoveryCode::generate().expect("gen");
        let w = c.words();
        assert_eq!(RecoveryCode::parse(&w.to_uppercase()).expect("parse"), c);
        assert_eq!(
            RecoveryCode::parse("abandon abandon"),
            Err(CryptoError::InvalidRecoveryCode)
        );
        assert_eq!(
            RecoveryCode::parse("abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon"),
            Err(CryptoError::InvalidRecoveryCode),
            "bad checksum"
        );
        assert_eq!(
            RecoveryCode::parse("abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon notaword"),
            Err(CryptoError::InvalidRecoveryCode)
        );
    }
}
