//! Unlocking: macOS Keychain first, then the `TABELION_PASSPHRASE` fallback (Linux/CI, warns),
//! then — for interactive commands only — the passphrase on stdin (prompted without echo on a
//! terminal). The door never reads stdin: it is the MCP channel.

use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;

use anyhow::{bail, Context, Result};
use tabelion_core::keys::master::{unlock_with_passphrase, KeyFile};
use tabelion_core::keys::{KeyProvider, MacKeychainProvider};
use tabelion_core::{MasterKey, SpaceId, SqliteStore, Vault};
use tabelion_door::DoorConfig;
use zeroize::Zeroizing;

const ENV_WARNING: &str = "warning: using TABELION_PASSPHRASE (fallback for Linux/CI). \
On macOS run `tabelion keychain add` and remove the variable.";

/// Whether the macOS Keychain is used (`TABELION_NO_KEYCHAIN=1` turns it off for tests/CI).
pub fn keychain_enabled() -> bool {
    cfg!(target_os = "macos") && std::env::var_os("TABELION_NO_KEYCHAIN").is_none()
}

fn env_passphrase() -> Option<Zeroizing<String>> {
    let p = std::env::var("TABELION_PASSPHRASE").ok()?;
    tracing::warn!("TABELION_PASSPHRASE fallback used");
    eprintln!("{ENV_WARNING}");
    Some(Zeroizing::new(p))
}

/// Run `stty` on the controlling terminal (stdin inherited).
fn stty(arg: &str) {
    let _ = std::process::Command::new("stty")
        .arg(arg)
        .stdin(std::process::Stdio::inherit())
        .status();
}

fn read_line(prompt: Option<&str>) -> Result<Zeroizing<String>> {
    let tty = std::io::stdin().is_terminal();
    if let (true, Some(p)) = (tty, prompt) {
        eprint!("{p}");
        std::io::stderr().flush()?;
        stty("-echo");
    }
    let mut line = Zeroizing::new(String::new());
    let r = std::io::stdin().lock().read_line(&mut line);
    if tty && prompt.is_some() {
        stty("echo");
        eprintln!();
    }
    r?;
    let trimmed = line.trim_end_matches(['\n', '\r']).len();
    line.truncate(trimmed);
    Ok(line)
}

/// Passphrase for an existing vault: env fallback, else stdin (prompted on a terminal).
pub fn passphrase() -> Result<Zeroizing<String>> {
    if let Some(p) = env_passphrase() {
        return Ok(p);
    }
    let p = read_line(Some("Passphrase: "))?;
    if p.is_empty() {
        bail!("passphrase required (type it, pipe it on stdin, or set TABELION_PASSPHRASE on Linux/CI)");
    }
    Ok(p)
}

/// A new passphrase: on a terminal it is asked twice; otherwise read like [`passphrase`].
pub fn new_passphrase() -> Result<Zeroizing<String>> {
    if let Some(p) = env_passphrase() {
        return Ok(p);
    }
    let p = read_line(Some("Choose a passphrase (at least 8 characters): "))?;
    if p.chars().count() < 8 {
        bail!("the passphrase needs at least 8 characters");
    }
    if std::io::stdin().is_terminal() {
        let again = read_line(Some("Type it again: "))?;
        if *again != *p {
            bail!("the two passphrases differ; nothing was set up");
        }
    }
    Ok(p)
}

/// The key file of the Tabelion home `dir`.
pub fn key_file(dir: &Path) -> Result<KeyFile> {
    let kf = std::fs::read_to_string(dir.join("keyfile.json")).with_context(|| {
        format!(
            "Tabelion is not set up in {}; run `tabelion init`",
            crate::args::tilde(dir)
        )
    })?;
    KeyFile::from_json(&kf).map_err(|e| anyhow::anyhow!("key file: {e}"))
}

/// Unlock with a passphrase.
pub fn with_passphrase(kf: &KeyFile, p: &str) -> Result<MasterKey> {
    unlock_with_passphrase(p.as_bytes(), kf).map_err(|e| anyhow::anyhow!("unlock: {e}"))
}

/// The Keychain's answer, read at most once per process: an unsigned rebuild makes macOS
/// prompt on every read, so a command that unlocks twice (read + owner call) would ask twice.
/// Outer `None` = not read yet; inner = the key, or no usable item. Zeroized by
/// [`forget_keys`] (and on drop of every copy handed out).
static KEYCHAIN: std::sync::Mutex<Option<Option<MasterKey>>> = std::sync::Mutex::new(None);

/// The master key from the Keychain, if one is stored for this vault. Opens the Keychain item
/// at most once per process.
pub fn from_keychain(kf: &KeyFile) -> Result<Option<MasterKey>> {
    if !keychain_enabled() {
        return Ok(None);
    }
    cached(kf, || {
        match MacKeychainProvider::new(kf.vault_id()).master_key() {
            Ok(k) => Some(k),
            Err(e) => {
                tracing::info!(error = %e, "no usable keychain item");
                None
            }
        }
    })
}

/// The cache behind [`from_keychain`]: `read` runs at most once per process.
fn cached(kf: &KeyFile, read: impl FnOnce() -> Option<MasterKey>) -> Result<Option<MasterKey>> {
    let mut cache = KEYCHAIN.lock().unwrap_or_else(|p| p.into_inner());
    if cache.is_none() {
        *cache = Some(read());
    }
    match cache.as_ref().and_then(Option::as_ref) {
        Some(k) if k.verifier()? == kf.verifier => Ok(Some(k.clone())),
        Some(_) => bail!("the Keychain item does not match this Tabelion home"),
        None => Ok(None),
    }
}

/// Drop (zeroize) the cached Keychain key. Called before the process exits.
pub fn forget_keys() {
    *KEYCHAIN.lock().unwrap_or_else(|p| p.into_inner()) = None;
}

/// Keychain → env fallback → (interactive only) stdin.
pub fn unlock(dir: &Path, interactive: bool) -> Result<MasterKey> {
    let kf = key_file(dir)?;
    if let Some(k) = from_keychain(&kf)? {
        return Ok(k);
    }
    if let Some(p) = env_passphrase() {
        return with_passphrase(&kf, &p);
    }
    if interactive {
        return with_passphrase(&kf, &passphrase()?);
    }
    bail!(
        "cannot unlock: no key in the macOS Keychain (run `tabelion keychain add`); \
         on Linux/CI set TABELION_PASSPHRASE"
    )
}

/// Open read-only (ADR-0011: the daemon is the only writer); interactive unlock allowed.
pub async fn open_vault(dir: &Path) -> Result<Vault<SqliteStore>> {
    open_reader_with(dir, true).await
}

/// Open read-only; `interactive = false` never reads stdin.
pub async fn open_reader_with(dir: &Path, interactive: bool) -> Result<Vault<SqliteStore>> {
    let mk = unlock(dir, interactive)?;
    let store = SqliteStore::open_with_master(dir.join("vault.db"), &mk)?;
    Ok(Vault::open_reader(store, &mk).await?)
}

/// Open as the writer (only `tabelion serve`); `interactive = false` never reads stdin.
pub async fn open_vault_with(dir: &Path, interactive: bool) -> Result<Vault<SqliteStore>> {
    let mk = unlock(dir, interactive)?;
    let store = SqliteStore::open_with_master(dir.join("vault.db"), &mk)?;
    Ok(Vault::open(store, &mk).await?)
}

/// `door.json`.
pub fn config(dir: &Path) -> Result<DoorConfig> {
    if !dir.join("door.json").exists() {
        key_file(dir)?;
    }
    Ok(DoorConfig::load(&dir.join("door.json"))?)
}

/// Save `door.json`.
pub fn save_config(dir: &Path, cfg: &DoorConfig) -> Result<()> {
    Ok(cfg.save(&dir.join("door.json"))?)
}

/// The space the door serves.
pub fn space(cfg: &DoorConfig, v: &Vault<SqliteStore>) -> SpaceId {
    cfg.space.unwrap_or_else(|| v.personal_space())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keychain_is_read_once_per_process_and_forgotten() {
        let setup = tabelion_core::Setup::with_master_key(MasterKey::generate().expect("k"))
            .expect("setup");
        let reads = std::cell::Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            Some(setup.master_key.clone())
        };
        for _ in 0..4 {
            let k = cached(&setup.key_file, read).expect("cached").expect("key");
            assert_eq!(k.verifier().expect("v"), setup.key_file.verifier);
        }
        assert_eq!(reads.get(), 1, "one Keychain read for four unlocks");
        forget_keys();
        assert!(
            KEYCHAIN.lock().expect("lock").is_none(),
            "zeroized and gone"
        );
        // Another home's key is refused, not handed out.
        let other = tabelion_core::Setup::with_master_key(MasterKey::generate().expect("k"))
            .expect("setup");
        assert!(cached(&other.key_file, || Some(setup.master_key.clone())).is_err());
        forget_keys();
    }
}
