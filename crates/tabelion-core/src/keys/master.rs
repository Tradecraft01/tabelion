//! master_key: Argon2id(passphrase) or supplied by a [`KeyProvider`]; recovery code; key file.
//!
//! The key file is a small sidecar the caller stores *outside* the encrypted database (it is
//! needed before the database can be opened). It holds nothing usable without the passphrase
//! or the recovery code: Argon2id parameters + salt, a verifier, and master_key wrapped under
//! the recovery-code key.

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

    /// Argon2id(passphrase, salt) with the pinned v1 parameters.
    pub fn from_passphrase(passphrase: &[u8], params: &KdfParams) -> Result<Self, CryptoError> {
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
        let mut k = [0u8; KEY_LEN];
        k.copy_from_slice(&out);
        Ok(Self(k))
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

/// Key-file format version.
pub const KEY_FILE_V1: u8 = 1;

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
}

impl KeyFile {
    /// Serialise to JSON.
    pub fn to_json(&self) -> Result<String, CryptoError> {
        serde_json::to_string_pretty(self).map_err(|_| CryptoError::Encrypt)
    }

    /// Parse from JSON.
    pub fn from_json(s: &str) -> Result<Self, CryptoError> {
        let kf: Self = serde_json::from_str(s).map_err(|_| CryptoError::Decrypt)?;
        if kf.v != KEY_FILE_V1 {
            return Err(CryptoError::UnknownVersion(kf.v));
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
    /// Passphrase-based setup: random salt, Argon2id, recovery code.
    pub fn with_passphrase(passphrase: &[u8]) -> Result<Self, CryptoError> {
        let params = KdfParams::generate()?;
        let master_key = MasterKey::from_passphrase(passphrase, &params)?;
        Self::build(master_key, Some(params))
    }

    /// Setup around a master key from a [`KeyProvider`] (keychain, Secure Enclave, tests).
    pub fn with_master_key(master_key: MasterKey) -> Result<Self, CryptoError> {
        Self::build(master_key, None)
    }

    fn build(master_key: MasterKey, kdf: Option<KdfParams>) -> Result<Self, CryptoError> {
        let recovery_code = RecoveryCode::generate()?;
        let recovery = Encrypted::seal(&recovery_code.kek()?, master_key.bytes(), AD_RECOVERY)?;
        let key_file = KeyFile {
            v: KEY_FILE_V1,
            kdf,
            verifier: master_key.verifier()?,
            recovery,
        };
        Ok(Self {
            master_key,
            key_file,
            recovery_code,
        })
    }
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
    if pt.len() != KEY_LEN {
        return Err(CryptoError::InvalidRecoveryCode);
    }
    let mut k = [0u8; KEY_LEN];
    k.copy_from_slice(&pt);
    let master = MasterKey(k);
    verify(&master, key_file, CryptoError::InvalidRecoveryCode)?;
    Ok(master)
}

/// Derive master_key from a passphrase using the key file's parameters.
pub fn unlock_with_passphrase(
    passphrase: &[u8],
    key_file: &KeyFile,
) -> Result<MasterKey, CryptoError> {
    let params = key_file
        .kdf
        .as_ref()
        .ok_or(CryptoError::Unavailable("passphrase unlock"))?;
    let master = MasterKey::from_passphrase(passphrase, params)?;
    verify(&master, key_file, CryptoError::WrongPassphrase)?;
    Ok(master)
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
