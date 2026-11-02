//! SPEC-01 key derivation, preserved read-only (frozen, NEVER-BREAK §2).
//!
//! SPEC-01 split the supplied 32-byte key with libsodium `crypto_kdf` (BLAKE2b, context
//! `"tabelion"`, subkey 1 = SQLCipher, 2 = payload) and computed `kid` as a keyed BLAKE2b of
//! `"tabelion.kid.v1"`. Data sealed that way (e.g. `tests/fixtures/events_v1.json`) must stay
//! readable. These keys are only ever returned as [`DecryptOnlyKey`] (cannot seal) or used to
//! open a legacy database once so it can be re-keyed. Never use them for new encryption.

use libsodium_rs::{crypto_generichash, crypto_kdf};
use zeroize::Zeroizing;

use super::{sodium_init, DbKey, DecryptOnlyKey, Kid, MasterKey, KEY_LEN, KID_LEN};
use crate::error::CryptoError;

/// `crypto_kdf` context used by SPEC-01.
pub const KDF_CONTEXT: &[u8; 8] = b"tabelion";
/// Subkey id of the SPEC-01 database key.
pub const SUBKEY_DB: u64 = 1;
/// Subkey id of the SPEC-01 payload key.
pub const SUBKEY_PAYLOAD: u64 = 2;
/// Keyed-BLAKE2b input for SPEC-01 kids.
pub const KID_DOMAIN: &[u8] = b"tabelion.kid.v1";

fn derive(master: &[u8; KEY_LEN], id: u64) -> Result<Zeroizing<[u8; KEY_LEN]>, CryptoError> {
    sodium_init()?;
    let k = crypto_kdf::Key::from(*master);
    let sub = Zeroizing::new(
        crypto_kdf::derive_from_key(KEY_LEN, id, KDF_CONTEXT, &k)
            .map_err(|_| CryptoError::Encrypt)?,
    );
    if sub.len() != KEY_LEN {
        return Err(CryptoError::Encrypt);
    }
    let mut out = Zeroizing::new([0u8; KEY_LEN]);
    out.copy_from_slice(&sub);
    Ok(out)
}

fn legacy_kid(key: &[u8; KEY_LEN]) -> Result<Kid, CryptoError> {
    let h = crypto_generichash::generichash(KID_DOMAIN, Some(key), KID_LEN)
        .map_err(|_| CryptoError::Encrypt)?;
    let mut kid = [0u8; KID_LEN];
    if h.len() != KID_LEN {
        return Err(CryptoError::Encrypt);
    }
    kid.copy_from_slice(&h);
    Ok(kid)
}

/// SPEC-01 payload key for `master` (decrypt-only).
pub fn payload_key(master: &MasterKey) -> Result<DecryptOnlyKey, CryptoError> {
    let k = derive(master.bytes(), SUBKEY_PAYLOAD)?;
    Ok(DecryptOnlyKey::new(*k, legacy_kid(&k)?))
}

/// SPEC-01 SQLCipher key for `master`. Only used to open a legacy file once for re-keying.
pub fn db_key(master: &MasterKey) -> Result<DbKey, CryptoError> {
    Ok(DbKey::from_bytes(*derive(master.bytes(), SUBKEY_DB)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEGACY_DB_KAT: &str = "4a90283e874cb9986748fea3d2368c382cfd9e7160a3bd6c4acdbdea956c4db0";
    const LEGACY_KID_KAT: &str = "706082c4d7c4a0f0eaa6525b3bd9a23b";

    /// Known answers for the SPEC-01 derivation (fixture key `[0x5a; 32]`). Frozen.
    #[test]
    fn legacy_derivation_known_answers() {
        let m = MasterKey::from_bytes([0x5a; 32]);
        let db = db_key(&m).expect("db");
        let p = payload_key(&m).expect("p");
        assert_eq!(
            super::super::hex(db.bytes()),
            LEGACY_DB_KAT,
            "legacy_v0 db derivation changed — NEVER-BREAK §2"
        );
        assert_eq!(
            super::super::hex(&p.kid()),
            LEGACY_KID_KAT,
            "legacy_v0 kid derivation changed — NEVER-BREAK §2"
        );
    }

    #[test]
    fn legacy_keys_differ_from_hkdf_keys() {
        let m = MasterKey::from_bytes([7; 32]);
        let legacy_db = db_key(&m).expect("db");
        let new_db = m.db_key().expect("db");
        assert_ne!(legacy_db.bytes(), new_db.bytes());
        let p = payload_key(&m).expect("p");
        assert_ne!(p.kid(), super::super::kid_of(&[7; 32]).expect("kid"));
    }
}
