//! master_key, passphrase and recovery wrapping, key file (ADR-0007).
//!
//! master_key is 32 random bytes (or comes from a [`KeyProvider`]). The key file is a small
//! sidecar the caller stores *outside* the encrypted database (it is needed before the
//! database can be opened). It holds nothing usable without the passphrase or the recovery
//! code: Argon2id parameters + salt, a verifier, master_key sealed under
//! KEK = Argon2id(passphrase), and master_key sealed under the recovery-code key. Changing the
//! passphrase rewraps only the passphrase blob; master_key, and therefore all data, is untouched.
//!
//! Key file v1 (SPEC-02, before ADR-0007) derived master_key directly as Argon2id(passphrase).
//! v1 files still unlock and are upgraded to v2 by the first passphrase change.

use libsodium_rs::crypto_pwhash::argon2id;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::constants::*;
use super::{
    hkdf32, kid_of, random32, sodium_init, DbKey, Kid, RecoveryCode, SealingKey, KEY_LEN, KID_LEN,
};
use crate::envelope::Encrypted;
use crate::error::CryptoError;

/// The root of the key hierarchy.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct MasterKey([u8; KEY_LEN]);

impl MasterKey {
    /// Wrap 32 bytes of key material (e.g. from a keychain provider).
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// Random master key.
    pub fn generate() -> Result<Self, CryptoError> {
        random32().map(Self)
    }

    /// Key-file **v1** semantics only: master_key = Argon2id(passphrase, salt). Kept so v1 key
    /// files stay readable (frozen, NEVER-BREAK §2). New key files use a random master_key
    /// wrapped under [`passphrase_kek`].
    pub fn from_passphrase(passphrase: &[u8], params: &KdfParams) -> Result<Self, CryptoError> {
        Ok(Self(*argon2id32(passphrase, params)?))
    }

    /// SQLCipher key: `HKDF(master, "tabelion/v1/db")`.
    pub fn db_key(&self) -> Result<DbKey, CryptoError> {
        Ok(DbKey::from_bytes(*hkdf32(&self.0, INFO_DB)?))
    }

    /// Key sealing device-local secrets: `HKDF(master, "tabelion/v1/device-wrap")`.
    pub(crate) fn device_wrap_key(&self) -> Result<SealingKey, CryptoError> {
        SealingKey::derived(&self.0, INFO_DEVICE_WRAP, kid_of(&self.0)?)
    }

    /// Verifier stored in the key file: first 16 bytes of `HKDF(master, "tabelion/v1/verify")`.
    pub fn verifier(&self) -> Result<Kid, CryptoError> {
        let h = hkdf32(&self.0, INFO_VERIFY)?;
        let mut v = [0u8; KID_LEN];
        v.copy_from_slice(&h[..KID_LEN]);
        Ok(v)
    }

    pub(crate) fn bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

/// Argon2id(passphrase, salt) → 32 bytes, pinned parameters only.
fn argon2id32(
    passphrase: &[u8],
    params: &KdfParams,
) -> Result<Zeroizing<[u8; KEY_LEN]>, CryptoError> {
    params.check()?;
    sodium_init()?;
    let out = Zeroizing::new(
        argon2id::pwhash(
            KEY_LEN,
            passphrase,
            &params.salt,
            params.opslimit,
            ARGON2_MEMLIMIT,
        )
        .map_err(|_| CryptoError::Encrypt)?,
    );
    if out.len() != KEY_LEN {
        return Err(CryptoError::Encrypt);
    }
    let mut k = Zeroizing::new([0u8; KEY_LEN]);
    k.copy_from_slice(&out);
    Ok(k)
}

/// Key-encryption key for the passphrase wrap (key file v2): `Argon2id(passphrase, salt)`.
pub fn passphrase_kek(passphrase: &[u8], params: &KdfParams) -> Result<SealingKey, CryptoError> {
    SealingKey::new(*argon2id32(passphrase, params)?)
}

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MasterKey(..)")
    }
}

/// Argon2id parameters recorded in the key file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    /// Algorithm id (`argon2id13`).
    pub alg: String,
    /// Salt.
    pub salt: [u8; ARGON2_SALT_LEN],
    /// Iterations (t).
    pub opslimit: u64,
    /// Memory in bytes (m).
    pub memlimit: u64,
    /// Lanes (p).
    pub parallelism: u32,
}

impl KdfParams {
    /// Pinned v1 parameters with a fresh random salt.
    pub fn generate() -> Result<Self, CryptoError> {
        sodium_init()?;
        let mut salt = [0u8; ARGON2_SALT_LEN];
        libsodium_rs::random::fill_bytes(&mut salt);
        Ok(Self::with_salt(salt))
    }

    /// Pinned v1 parameters with a given salt.
    pub fn with_salt(salt: [u8; ARGON2_SALT_LEN]) -> Self {
        Self {
            alg: ARGON2_ALG.to_owned(),
            salt,
            opslimit: ARGON2_OPSLIMIT,
            memlimit: ARGON2_MEMLIMIT as u64,
            parallelism: ARGON2_PARALLELISM,
        }
    }

    /// Only the pinned v1 parameters are accepted (no downgrade via a tampered key file).
    fn check(&self) -> Result<(), CryptoError> {
        let pinned = Self::with_salt(self.salt);
        if *self == pinned {
            Ok(())
        } else {
            Err(CryptoError::KdfParams)
        }
    }
}

/// Key-file format v1: master_key = Argon2id(passphrase). Read-only (frozen).
pub const KEY_FILE_V1: u8 = 1;
/// Key-file format v2 (ADR-0007): random master_key sealed under the passphrase KEK.
pub const KEY_FILE_V2: u8 = 2;

/// Sidecar stored next to (not inside) the encrypted database.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyFile {
    /// Format version.
    pub v: u8,
    /// Passphrase KDF parameters; `None` when master_key comes from a keychain provider.
    pub kdf: Option<KdfParams>,
    /// Verifier of master_key (detects a wrong passphrase before touching the database).
    pub verifier: Kid,
    /// master_key sealed under the recovery-code key.
    pub recovery: Encrypted,
    /// v2: master_key sealed under `Argon2id(passphrase)`. Absent in v1 and provider files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase_wrap: Option<Encrypted>,
}

impl KeyFile {
    /// Serialise to JSON.
    pub fn to_json(&self) -> Result<String, CryptoError> {
        serde_json::to_string_pretty(self).map_err(|_| CryptoError::Encrypt)
    }

    /// Parse from JSON.
    pub fn from_json(s: &str) -> Result<Self, CryptoError> {
        let kf: Self = serde_json::from_str(s).map_err(|_| CryptoError::Decrypt)?;
        let consistent = match kf.v {
            KEY_FILE_V1 => kf.passphrase_wrap.is_none(),
            KEY_FILE_V2 => kf.kdf.is_some() == kf.passphrase_wrap.is_some(),
            other => return Err(CryptoError::UnknownVersion(other)),
        };
        if !consistent {
            return Err(CryptoError::Decrypt);
        }
        Ok(kf)
    }
}

/// Everything produced at setup. Recovery codes are mandatory (NEVER-BREAK §2): a vault can
/// only be initialised from a `Setup`, which always carries one.
#[derive(Debug)]
pub struct Setup {
    /// The master key.
    pub master_key: MasterKey,
    /// The sidecar to persist.
    pub key_file: KeyFile,
    /// The recovery code to show the user once.
    pub recovery_code: RecoveryCode,
}

impl Setup {
    /// Passphrase-based setup: random master_key wrapped under Argon2id(passphrase), plus a
    /// recovery code wrapping the same master_key.
    pub fn with_passphrase(passphrase: &[u8]) -> Result<Self, CryptoError> {
        let master_key = MasterKey::generate()?;
        let (kdf, wrap) = wrap_for_passphrase(&master_key, passphrase)?;
        Self::build(master_key, Some(kdf), Some(wrap))
    }

    /// Setup around a master key from a [`KeyProvider`] (keychain, Secure Enclave, tests).
    pub fn with_master_key(master_key: MasterKey) -> Result<Self, CryptoError> {
        Self::build(master_key, None, None)
    }

    fn build(
        master_key: MasterKey,
        kdf: Option<KdfParams>,
        passphrase_wrap: Option<Encrypted>,
    ) -> Result<Self, CryptoError> {
        let recovery_code = RecoveryCode::generate()?;
        let recovery = Encrypted::seal(&recovery_code.kek()?, master_key.bytes(), AD_RECOVERY)?;
        let key_file = KeyFile {
            v: KEY_FILE_V2,
            kdf,
            verifier: master_key.verifier()?,
            recovery,
            passphrase_wrap,
        };
        Ok(Self {
            master_key,
            key_file,
            recovery_code,
        })
    }
}

/// Fresh salt; seal master_key under Argon2id(passphrase).
fn wrap_for_passphrase(
    master: &MasterKey,
    passphrase: &[u8],
) -> Result<(KdfParams, Encrypted), CryptoError> {
    let kdf = KdfParams::generate()?;
    let wrap = Encrypted::seal(
        &passphrase_kek(passphrase, &kdf)?,
        master.bytes(),
        AD_PASSPHRASE_WRAP,
    )?;
    Ok((kdf, wrap))
}

fn master_from(pt: &[u8], err: CryptoError) -> Result<MasterKey, CryptoError> {
    let k: [u8; KEY_LEN] = pt.try_into().map_err(|_| err)?;
    Ok(MasterKey(k))
}

fn verify(master: &MasterKey, key_file: &KeyFile, err: CryptoError) -> Result<(), CryptoError> {
    if libsodium_rs::crypto_verify::verify_16(&master.verifier()?, &key_file.verifier) {
        Ok(())
    } else {
        Err(err)
    }
}

/// Recover master_key from the recovery code and the key file alone.
pub fn recover(code: &RecoveryCode, key_file: &KeyFile) -> Result<MasterKey, CryptoError> {
    let pt = key_file
        .recovery
        .open(&code.kek()?, AD_RECOVERY)
        .map_err(|_| CryptoError::InvalidRecoveryCode)?;
    let master = master_from(&pt, CryptoError::InvalidRecoveryCode)?;
    verify(&master, key_file, CryptoError::InvalidRecoveryCode)?;
    Ok(master)
}

/// Unlock master_key with a passphrase (key file v2: unwrap; v1: derive).
pub fn unlock_with_passphrase(
    passphrase: &[u8],
    key_file: &KeyFile,
) -> Result<MasterKey, CryptoError> {
    let params = key_file
        .kdf
        .as_ref()
        .ok_or(CryptoError::Unavailable("passphrase unlock"))?;
    let master = match (key_file.v, &key_file.passphrase_wrap) {
        (KEY_FILE_V2, Some(wrap)) => {
            let pt = wrap
                .open(&passphrase_kek(passphrase, params)?, AD_PASSPHRASE_WRAP)
                .map_err(|_| CryptoError::WrongPassphrase)?;
            master_from(&pt, CryptoError::WrongPassphrase)?
        }
        (KEY_FILE_V1, None) => MasterKey::from_passphrase(passphrase, params)?,
        _ => return Err(CryptoError::Decrypt),
    };
    verify(&master, key_file, CryptoError::WrongPassphrase)?;
    Ok(master)
}

/// Replace the passphrase. Only the passphrase blob (salt + wrap) changes: master_key, the
/// recovery wrap, the verifier and all data stay as they are. Returns the new (v2) key file,
/// which the caller must persist in place of the old one; the old passphrase no longer opens
/// the returned file. (A retained copy of the *old* file still opens with the old passphrase.)
pub fn change_passphrase(
    old_passphrase: &[u8],
    new_passphrase: &[u8],
    key_file: &KeyFile,
) -> Result<KeyFile, CryptoError> {
    let master = unlock_with_passphrase(old_passphrase, key_file)?;
    rewrap_passphrase(&master, new_passphrase, key_file)
}

/// Set a new passphrase using the recovery code (forgotten passphrase).
pub fn reset_passphrase(
    code: &RecoveryCode,
    new_passphrase: &[u8],
    key_file: &KeyFile,
) -> Result<KeyFile, CryptoError> {
    if key_file.kdf.is_none() {
        return Err(CryptoError::Unavailable("passphrase unlock"));
    }
    let master = recover(code, key_file)?;
    rewrap_passphrase(&master, new_passphrase, key_file)
}

fn rewrap_passphrase(
    master: &MasterKey,
    new_passphrase: &[u8],
    key_file: &KeyFile,
) -> Result<KeyFile, CryptoError> {
    let (kdf, wrap) = wrap_for_passphrase(master, new_passphrase)?;
    Ok(KeyFile {
        v: KEY_FILE_V2,
        kdf: Some(kdf),
        verifier: key_file.verifier,
        recovery: key_file.recovery.clone(),
        passphrase_wrap: Some(wrap),
    })
}

/// Source of master_key. Platform keystores (keychain, Secure Enclave) implement this.
pub trait KeyProvider {
    /// Produce the master key.
    fn master_key(&self) -> Result<MasterKey, CryptoError>;
}

/// Software provider: passphrase + key file (Argon2id).
pub struct SoftwareKeyProvider {
    passphrase: Zeroizing<Vec<u8>>,
    key_file: KeyFile,
}

impl SoftwareKeyProvider {
    /// New provider. The passphrase is zeroised on drop.
    pub fn new(passphrase: impl Into<Vec<u8>>, key_file: KeyFile) -> Self {
        Self {
            passphrase: Zeroizing::new(passphrase.into()),
            key_file,
        }
    }
}

impl KeyProvider for SoftwareKeyProvider {
    fn master_key(&self) -> Result<MasterKey, CryptoError> {
        unlock_with_passphrase(&self.passphrase, &self.key_file)
    }
}

impl std::fmt::Debug for SoftwareKeyProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SoftwareKeyProvider(..)")
    }
}

/// macOS Keychain provider. Stub until the desktop app (ARCHITECTURE §12).
#[derive(Debug, Default)]
pub struct MacKeychainProvider {
    _private: (),
}

impl MacKeychainProvider {
    /// New stub provider.
    pub fn new() -> Self {
        Self { _private: () }
    }
}

impl KeyProvider for MacKeychainProvider {
    fn master_key(&self) -> Result<MasterKey, CryptoError> {
        Err(CryptoError::Unavailable("macOS keychain provider"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passphrase_setup_unlock_and_recover() {
        let setup = Setup::with_passphrase(b"correct horse battery staple").expect("setup");
        let kf = KeyFile::from_json(&setup.key_file.to_json().expect("json")).expect("parse");
        let unlocked =
            unlock_with_passphrase(b"correct horse battery staple", &kf).expect("unlock");
        assert_eq!(unlocked.bytes(), setup.master_key.bytes());
        assert_eq!(
            unlock_with_passphrase(b"wrong", &kf).err(),
            Some(CryptoError::WrongPassphrase)
        );
        let provider =
            SoftwareKeyProvider::new(b"correct horse battery staple".to_vec(), kf.clone());
        assert_eq!(
            provider.master_key().expect("provider").bytes(),
            setup.master_key.bytes()
        );

        // Restore from the recovery code (as typed by the user) and the key file alone.
        let words = setup.recovery_code.words();
        let code = RecoveryCode::parse(&words).expect("parse code");
        assert_eq!(
            recover(&code, &kf).expect("recover").bytes(),
            setup.master_key.bytes()
        );
        let other = RecoveryCode::generate().expect("other");
        assert_eq!(
            recover(&other, &kf).err(),
            Some(CryptoError::InvalidRecoveryCode)
        );
    }

    #[test]
    fn master_key_is_random_not_derived_from_passphrase() {
        let setup = Setup::with_passphrase(b"pass").expect("setup");
        assert_eq!(setup.key_file.v, KEY_FILE_V2);
        let derived =
            MasterKey::from_passphrase(b"pass", setup.key_file.kdf.as_ref().expect("kdf"))
                .expect("argon");
        assert_ne!(derived.bytes(), setup.master_key.bytes());
    }

    #[test]
    fn change_passphrase_rewraps_only_the_passphrase_blob() {
        let setup = Setup::with_passphrase(b"old pass").expect("setup");
        let kf2 = change_passphrase(b"old pass", b"new pass", &setup.key_file).expect("change");
        assert_eq!(
            unlock_with_passphrase(b"new pass", &kf2)
                .expect("new")
                .bytes(),
            setup.master_key.bytes()
        );
        assert_eq!(
            unlock_with_passphrase(b"old pass", &kf2).err(),
            Some(CryptoError::WrongPassphrase)
        );
        assert_eq!(
            kf2.recovery, setup.key_file.recovery,
            "recovery blob untouched"
        );
        assert_eq!(kf2.verifier, setup.key_file.verifier);
        assert_ne!(kf2.kdf, setup.key_file.kdf, "fresh salt");
        assert_eq!(
            change_passphrase(b"wrong", b"x", &setup.key_file).err(),
            Some(CryptoError::WrongPassphrase)
        );
        // The recovery code still restores the same master_key, and can reset the passphrase.
        assert_eq!(
            recover(&setup.recovery_code, &kf2)
                .expect("recover")
                .bytes(),
            setup.master_key.bytes()
        );
        let kf3 = reset_passphrase(&setup.recovery_code, b"third", &kf2).expect("reset");
        assert_eq!(
            unlock_with_passphrase(b"third", &kf3)
                .expect("unlock")
                .bytes(),
            setup.master_key.bytes()
        );
        assert_eq!(
            unlock_with_passphrase(b"new pass", &kf3).err(),
            Some(CryptoError::WrongPassphrase)
        );
    }

    #[test]
    fn inconsistent_key_files_are_refused() {
        let setup = Setup::with_passphrase(b"p").expect("setup");
        let mut kf = setup.key_file.clone();
        kf.passphrase_wrap = None;
        assert!(KeyFile::from_json(&serde_json::to_string(&kf).expect("ser")).is_err());
        let mut kf = setup.key_file.clone();
        kf.v = KEY_FILE_V1;
        assert!(KeyFile::from_json(&serde_json::to_string(&kf).expect("ser")).is_err());
    }

    #[test]
    fn provider_setup_has_no_kdf() {
        let setup = Setup::with_master_key(MasterKey::from_bytes([1; 32])).expect("setup");
        assert!(setup.key_file.kdf.is_none());
        assert_eq!(
            unlock_with_passphrase(b"x", &setup.key_file).err(),
            Some(CryptoError::Unavailable("passphrase unlock"))
        );
        assert_eq!(
            recover(&setup.recovery_code, &setup.key_file)
                .expect("recover")
                .bytes(),
            &[1; 32]
        );
    }

    #[test]
    fn tampered_kdf_params_are_refused() {
        let mut p = KdfParams::with_salt([0; 16]);
        p.opslimit = 1;
        assert_eq!(
            MasterKey::from_passphrase(b"x", &p).err(),
            Some(CryptoError::KdfParams)
        );
        let mut p = KdfParams::with_salt([0; 16]);
        p.memlimit = 1024 * 1024;
        assert_eq!(
            MasterKey::from_passphrase(b"x", &p).err(),
            Some(CryptoError::KdfParams)
        );
    }

    #[test]
    fn keychain_stub_is_unavailable() {
        assert_eq!(
            MacKeychainProvider::new().master_key().err(),
            Some(CryptoError::Unavailable("macOS keychain provider"))
        );
    }

    #[test]
    fn unknown_key_file_version_is_refused() {
        let setup = Setup::with_master_key(MasterKey::from_bytes([1; 32])).expect("setup");
        let mut kf = setup.key_file.clone();
        kf.v = 9;
        let json = serde_json::to_string(&kf).expect("ser");
        assert_eq!(
            KeyFile::from_json(&json).err(),
            Some(CryptoError::UnknownVersion(9))
        );
    }
}
