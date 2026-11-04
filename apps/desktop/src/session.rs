//! Unlock state. While unlocked the app holds the master key (zeroized on drop) to open the
//! store **read-only** for its screens (`Vault::open_reader`, like the CLI's read commands).
//! Every write goes to the daemon, the single writer (ADR-0011).

use std::path::{Path, PathBuf};

use tabelion_core::keys::{recover, unlock_with_passphrase, KeyProvider, MacKeychainProvider};
use tabelion_core::{CryptoError, KeyFile, MasterKey, RecoveryCode, SqliteStore, Vault};

use crate::Error;

/// How the app got the key (shown in Settings).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Via {
    /// macOS Keychain.
    Keychain,
    /// The passphrase, typed in the app.
    Passphrase,
    /// `TABELION_PASSPHRASE` (Linux/CI fallback).
    Environment,
}

/// The app's unlock state for one home.
pub struct Session {
    home: PathBuf,
    key_file: KeyFile,
    master: Option<(MasterKey, Via)>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("home", &self.home)
            .field("open", &self.master.is_some())
            .finish()
    }
}

/// Keychain use is macOS only, and off under `TABELION_NO_KEYCHAIN` (tests).
pub fn keychain_enabled() -> bool {
    cfg!(target_os = "macos") && std::env::var_os("TABELION_NO_KEYCHAIN").is_none()
}

impl Session {
    /// A locked session for `home` (reads its key file).
    pub fn new(home: &Path) -> Result<Self, Error> {
        Ok(Self {
            home: home.to_path_buf(),
            key_file: crate::home::key_file(home)?,
            master: None,
        })
    }

    /// The home.
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// Unlocked?
    pub fn is_open(&self) -> bool {
        self.master.is_some()
    }

    /// How it was unlocked.
    pub fn via(&self) -> Option<Via> {
        self.master.as_ref().map(|(_, v)| *v)
    }

    /// Does this home have a passphrase (key file v1/v2 with a KDF)? Keychain-only homes don't.
    pub fn has_passphrase(&self) -> bool {
        self.key_file.kdf.is_some()
    }

    fn accept(&mut self, k: MasterKey, via: Via) -> Result<(), Error> {
        if k.verifier()? != self.key_file.verifier {
            return Err(Error::Unlock(
                "this key belongs to another Tabelion home".into(),
            ));
        }
        self.master = Some((k, via));
        Ok(())
    }

    /// Try the Keychain; `Ok(false)` if there is no usable item (then ask the passphrase).
    pub fn try_keychain(&mut self) -> Result<bool, Error> {
        if !keychain_enabled() {
            return Ok(false);
        }
        match MacKeychainProvider::new(self.key_file.vault_id()).master_key() {
            Ok(k) => self.accept(k, Via::Keychain).map(|()| true),
            Err(e) => {
                tracing::info!(error = %e, "no usable keychain item");
                Ok(false)
            }
        }
    }

    /// Try `TABELION_PASSPHRASE` (Linux/CI); `Ok(false)` if unset.
    pub fn try_environment(&mut self) -> Result<bool, Error> {
        let Some(p) = std::env::var_os("TABELION_PASSPHRASE") else {
            return Ok(false);
        };
        let p = zeroize::Zeroizing::new(p.to_string_lossy().into_owned());
        let k = unlock_with_passphrase(p.as_bytes(), &self.key_file)?;
        self.accept(k, Via::Environment).map(|()| true)
    }

    /// Unlock with the passphrase.
    pub fn with_passphrase(&mut self, passphrase: &str) -> Result<(), Error> {
        let k =
            unlock_with_passphrase(passphrase.as_bytes(), &self.key_file).map_err(|e| match e {
                CryptoError::WrongPassphrase => {
                    Error::Unlock("That passphrase doesn't open this Tabelion.".into())
                }
                CryptoError::Unavailable(_) => Error::Unlock(
                    "This Tabelion has no passphrase; it unlocks from the Keychain.".into(),
                ),
                e => Error::Crypto(e),
            })?;
        self.accept(k, Via::Passphrase)
    }

    /// Forget the key (zeroized).
    pub fn close(&mut self) {
        self.master = None;
    }

    fn key(&self) -> Result<&MasterKey, Error> {
        self.master.as_ref().map(|(k, _)| k).ok_or(Error::Locked)
    }

    /// Open the store read-only (no writes, no repairs).
    pub async fn reader(&self) -> Result<Vault<SqliteStore>, Error> {
        let k = self.key()?;
        let store = SqliteStore::open_with_master(self.home.join("vault.db"), k)?;
        Ok(Vault::open_reader(store, k).await?)
    }

    /// Does this recovery code open this home? Never stores or logs the words.
    pub fn check_recovery(&self, words: &str) -> Result<bool, Error> {
        let code = match RecoveryCode::parse(words) {
            Ok(c) => c,
            Err(_) => return Ok(false),
        };
        Ok(recover(&code, &self.key_file).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tabelion_core::Setup;

    #[tokio::test]
    async fn passphrase_unlock_reader_and_recovery_check() {
        let d = tempfile::tempdir().expect("tmp");
        let setup = Setup::with_passphrase(b"correct horse").expect("setup");
        let store =
            SqliteStore::open_with_master(d.path().join("vault.db"), &setup.master_key).expect("s");
        Vault::init(store, &setup).await.expect("init");
        std::fs::write(
            d.path().join("keyfile.json"),
            setup.key_file.to_json().expect("json"),
        )
        .expect("kf");

        let mut s = Session::new(d.path()).expect("session");
        assert!(!s.is_open());
        assert!(matches!(s.reader().await, Err(Error::Locked)));
        let e = s.with_passphrase("wrong").expect_err("wrong");
        assert!(e.to_string().contains("doesn't open"), "{e}");
        s.with_passphrase("correct horse").expect("unlock");
        assert_eq!(s.via(), Some(Via::Passphrase));
        let v = s.reader().await.expect("reader");
        assert!(v.is_reader());
        assert!(s
            .check_recovery(setup.recovery_code.words().as_str())
            .expect("check"));
        assert!(!s.check_recovery("abandon abandon abandon").expect("check"));
        s.close();
        assert!(!s.is_open());
    }
}
