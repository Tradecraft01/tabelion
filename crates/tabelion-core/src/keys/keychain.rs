//! macOS Keychain key provider (NEVER-BREAK §8: platform keystores behind [`KeyProvider`]).
//!
//! The master key is stored as a generic password: service [`KEYCHAIN_SERVICE`] (`"tabelion"`),
//! account = [`KeyFile::vault_id`](super::KeyFile::vault_id). The raw 32-byte key is stored so
//! unlocking needs no Argon2id; the item is protected by the user's login keychain and its ACL
//! (the creating binary). Storage is behind [`SecretBackend`] so tests never touch the real
//! keychain; on other platforms [`SystemKeychain`] reports `Unavailable`.

use zeroize::Zeroizing;

use super::master::{KeyProvider, MasterKey};
use super::KEY_LEN;
use crate::error::CryptoError;

/// Keychain service name for every Tabelion item.
pub const KEYCHAIN_SERVICE: &str = "tabelion";

/// A store of small secrets addressed by (service, account).
pub trait SecretBackend: Send + Sync {
    /// The secret, or `None` if there is no such item.
    fn get(&self, service: &str, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, CryptoError>;
    /// Create or replace the item.
    fn set(&self, service: &str, account: &str, secret: &[u8]) -> Result<(), CryptoError>;
    /// Delete the item; returns whether it existed.
    fn delete(&self, service: &str, account: &str) -> Result<bool, CryptoError>;
}

/// The operating system's keychain (login keychain on macOS).
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemKeychain;

#[cfg(target_os = "macos")]
mod system {
    use security_framework::passwords;
    use zeroize::Zeroizing;

    use super::{SecretBackend, SystemKeychain};
    use crate::error::CryptoError;

    /// `errSecItemNotFound`.
    const NOT_FOUND: i32 = -25300;

    fn unavailable(e: security_framework::base::Error) -> CryptoError {
        tracing::warn!(code = e.code(), "keychain call failed");
        CryptoError::Unavailable("macOS keychain")
    }

    impl SecretBackend for SystemKeychain {
        fn get(
            &self,
            service: &str,
            account: &str,
        ) -> Result<Option<Zeroizing<Vec<u8>>>, CryptoError> {
            match passwords::get_generic_password(service, account) {
                Ok(v) => Ok(Some(Zeroizing::new(v))),
                Err(e) if e.code() == NOT_FOUND => Ok(None),
                Err(e) => Err(unavailable(e)),
            }
        }

        fn set(&self, service: &str, account: &str, secret: &[u8]) -> Result<(), CryptoError> {
            passwords::set_generic_password(service, account, secret).map_err(unavailable)
        }

        fn delete(&self, service: &str, account: &str) -> Result<bool, CryptoError> {
            match passwords::delete_generic_password(service, account) {
                Ok(()) => Ok(true),
                Err(e) if e.code() == NOT_FOUND => Ok(false),
                Err(e) => Err(unavailable(e)),
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
impl SecretBackend for SystemKeychain {
    fn get(&self, _: &str, _: &str) -> Result<Option<Zeroizing<Vec<u8>>>, CryptoError> {
        Err(CryptoError::Unavailable("keychain (macOS only)"))
    }
    fn set(&self, _: &str, _: &str, _: &[u8]) -> Result<(), CryptoError> {
        Err(CryptoError::Unavailable("keychain (macOS only)"))
    }
    fn delete(&self, _: &str, _: &str) -> Result<bool, CryptoError> {
        Err(CryptoError::Unavailable("keychain (macOS only)"))
    }
}

/// Master key held in the macOS Keychain.
#[derive(Debug)]
pub struct MacKeychainProvider<B: SecretBackend = SystemKeychain> {
    account: String,
    backend: B,
}

impl MacKeychainProvider<SystemKeychain> {
    /// Provider for the vault `vault_id` (see [`KeyFile::vault_id`](super::KeyFile::vault_id)).
    pub fn new(vault_id: impl Into<String>) -> Self {
        Self::with_backend(vault_id, SystemKeychain)
    }
}

impl<B: SecretBackend> MacKeychainProvider<B> {
    /// Provider over a specific backend (tests, other platforms).
    pub fn with_backend(vault_id: impl Into<String>, backend: B) -> Self {
        Self {
            account: vault_id.into(),
            backend,
        }
    }

    /// Store (or replace) the master key.
    pub fn store(&self, key: &MasterKey) -> Result<(), CryptoError> {
        self.backend
            .set(KEYCHAIN_SERVICE, &self.account, key.bytes())
    }

    /// Remove the stored key; returns whether one existed.
    pub fn remove(&self) -> Result<bool, CryptoError> {
        self.backend.delete(KEYCHAIN_SERVICE, &self.account)
    }
}

impl<B: SecretBackend> KeyProvider for MacKeychainProvider<B> {
    fn master_key(&self) -> Result<MasterKey, CryptoError> {
        let secret = self
            .backend
            .get(KEYCHAIN_SERVICE, &self.account)?
            .ok_or(CryptoError::Unavailable("no key in keychain"))?;
        let bytes: [u8; KEY_LEN] = secret
            .as_slice()
            .try_into()
            .map_err(|_| CryptoError::Decrypt)?;
        Ok(MasterKey::from_bytes(bytes))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use super::*;
    use crate::keys::master::Setup;

    #[derive(Default)]
    struct MemoryBackend(Mutex<HashMap<(String, String), Vec<u8>>>);

    impl SecretBackend for MemoryBackend {
        fn get(&self, s: &str, a: &str) -> Result<Option<Zeroizing<Vec<u8>>>, CryptoError> {
            let m = self.0.lock().expect("lock");
            Ok(m.get(&(s.into(), a.into())).cloned().map(Zeroizing::new))
        }
        fn set(&self, s: &str, a: &str, v: &[u8]) -> Result<(), CryptoError> {
            self.0
                .lock()
                .expect("lock")
                .insert((s.into(), a.into()), v.to_vec());
            Ok(())
        }
        fn delete(&self, s: &str, a: &str) -> Result<bool, CryptoError> {
            Ok(self
                .0
                .lock()
                .expect("lock")
                .remove(&(s.into(), a.into()))
                .is_some())
        }
    }

    #[test]
    fn store_unlock_remove() {
        let setup = Setup::with_passphrase(b"pw").expect("setup");
        let id = setup.key_file.vault_id();
        assert_eq!(id.len(), 32);
        let p = MacKeychainProvider::with_backend(id.clone(), MemoryBackend::default());
        assert_eq!(
            p.master_key().err(),
            Some(CryptoError::Unavailable("no key in keychain"))
        );
        p.store(&setup.master_key).expect("store");
        let got = p.master_key().expect("unlock");
        assert_eq!(got.bytes(), setup.master_key.bytes());
        assert_eq!(
            got.verifier().expect("v"),
            setup.key_file.verifier,
            "matches the key file"
        );
        assert!(
            p.backend.get(KEYCHAIN_SERVICE, &id).expect("get").is_some(),
            "service tabelion, account = vault id"
        );
        assert!(p.remove().expect("rm"));
        assert!(!p.remove().expect("rm again"));
    }

    #[test]
    fn wrong_length_item_is_rejected() {
        let b = MemoryBackend::default();
        b.set(KEYCHAIN_SERVICE, "v", b"short").expect("set");
        let p = MacKeychainProvider::with_backend("v", b);
        assert_eq!(p.master_key().err(), Some(CryptoError::Decrypt));
    }

    /// Real login keychain round trip. Ignored by default (it writes to the user's keychain);
    /// run on macOS with `cargo test -p tabelion-core keychain -- --ignored`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "touches the real macOS login keychain"]
    fn system_keychain_round_trip() {
        let account = format!("test-{}", uuid::Uuid::new_v4());
        let p = MacKeychainProvider::new(account);
        let key = MasterKey::generate().expect("key");
        p.store(&key).expect("store");
        assert_eq!(p.master_key().expect("get").bytes(), key.bytes());
        assert!(p.remove().expect("remove"));
        assert!(p.master_key().is_err());
    }
}
