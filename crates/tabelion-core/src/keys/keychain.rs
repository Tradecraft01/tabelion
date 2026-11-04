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

/// Can this process read the item without the OS asking the user?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemAccess {
    /// No such item.
    Missing,
    /// The item exists and this binary may read it without a prompt.
    Trusted,
    /// The item exists but reading it would prompt (e.g. an unsigned rebuild, whose code
    /// signature no longer matches the item's access list).
    WouldPrompt,
}

/// A store of small secrets addressed by (service, account).
pub trait SecretBackend: Send + Sync {
    /// Whether the item exists and can be read without prompting. Never prompts. The default
    /// (backends with no access control) reads the item.
    fn access(&self, service: &str, account: &str) -> Result<ItemAccess, CryptoError> {
        Ok(match self.get(service, account)? {
            Some(_) => ItemAccess::Trusted,
            None => ItemAccess::Missing,
        })
    }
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

    use super::{ItemAccess, SecretBackend, SystemKeychain};
    use crate::error::CryptoError;

    /// `errSecItemNotFound`.
    const NOT_FOUND: i32 = -25300;
    /// `errSecInteractionNotAllowed`: reading would have shown a prompt.
    const INTERACTION_NOT_ALLOWED: i32 = -25308;
    /// `errSecAuthFailed`, returned by some macOS versions instead of the above.
    const AUTH_FAILED: i32 = -25293;

    fn unavailable(e: security_framework::base::Error) -> CryptoError {
        tracing::warn!(code = e.code(), "keychain call failed");
        CryptoError::Unavailable("macOS keychain")
    }

    impl SecretBackend for SystemKeychain {
        fn access(&self, service: &str, account: &str) -> Result<ItemAccess, CryptoError> {
            use security_framework::item::{ItemClass, ItemSearchOptions};
            // Attributes only: never prompts, says whether the item exists.
            let found = ItemSearchOptions::new()
                .class(ItemClass::generic_password())
                .service(service)
                .account(account)
                .load_attributes(true)
                .search();
            match found {
                Ok(r) if !r.is_empty() => {}
                Ok(_) => return Ok(ItemAccess::Missing),
                Err(e) if e.code() == NOT_FOUND => return Ok(ItemAccess::Missing),
                Err(e) => return Err(unavailable(e)),
            }
            // Then read it with prompts disabled (restored when the guard drops): an access list
            // that doesn't trust this binary fails instead of asking. The secret is dropped
            // (zeroized) at once.
            let _no_ui =
                security_framework::os::macos::keychain::SecKeychain::disable_user_interaction()
                    .map_err(unavailable)?;
            match passwords::get_generic_password(service, account) {
                Ok(v) => {
                    drop(Zeroizing::new(v));
                    Ok(ItemAccess::Trusted)
                }
                Err(e) if e.code() == INTERACTION_NOT_ALLOWED || e.code() == AUTH_FAILED => {
                    Ok(ItemAccess::WouldPrompt)
                }
                Err(e) if e.code() == NOT_FOUND => Ok(ItemAccess::Missing),
                Err(e) => Err(unavailable(e)),
            }
        }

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

    /// Whether the key is stored and readable by this binary without a prompt. Never prompts.
    pub fn access(&self) -> Result<ItemAccess, CryptoError> {
        self.backend.access(KEYCHAIN_SERVICE, &self.account)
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
        assert_eq!(p.access().expect("access"), ItemAccess::Trusted);
        assert!(p.remove().expect("rm"));
        assert!(!p.remove().expect("rm again"));
        assert_eq!(p.access().expect("access"), ItemAccess::Missing);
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
        assert_eq!(p.access().expect("access"), ItemAccess::Trusted);
        assert!(p.remove().expect("remove"));
        assert!(p.master_key().is_err());
    }
}
