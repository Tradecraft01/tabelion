//! FROZEN FORMAT — NEVER-BREAK §2.
//!
//! Every value in this module is part of the on-disk key-derivation format. Changing any of
//! them makes existing vaults unreadable. `tests/key_derivation_fixture.rs` pins them (and
//! known-answer outputs) against `tests/fixtures/key_derivation_v1.json`; CI fails on any
//! change. A new derivation is added beside the old one with a new `kid`/`alg` path and an ADR,
//! never by editing these values.

/// HKDF-SHA-256 salt used for every v1 derivation.
pub const HKDF_SALT: &[u8] = b"tabelion/v1/hkdf-salt";

/// master_key → SQLCipher database key.
pub const INFO_DB: &str = "tabelion/v1/db";
/// master_key → key sealing device-local secrets (identity and signing seeds).
pub const INFO_DEVICE_WRAP: &str = "tabelion/v1/device-wrap";
/// space_key → event and snapshot payload key.
pub const INFO_PAYLOAD: &str = "tabelion/v1/payload";
/// space_key → key wrapping per-object keys.
pub const INFO_OBJECT_WRAP: &str = "tabelion/v1/object-wrap";
/// any key → its 16-byte key id.
pub const INFO_KID: &str = "tabelion/v1/kid";
/// recovery-code entropy → key wrapping master_key.
pub const INFO_RECOVERY: &str = "tabelion/v1/recovery";
/// master_key → passphrase/recovery verifier.
pub const INFO_VERIFY: &str = "tabelion/v1/verify";

/// space_key → HMAC key for rejected-text fingerprints (schema v5, ADR-0013). Added beside the
/// frozen v1 set (not in [`ALL_INFO`], whose fixture is frozen); pinned by its own known-answer
/// test in `tests/key_derivation_fixture.rs`.
pub const INFO_REJECT_HASH: &str = "tabelion/v1/reject-hash";

/// All HKDF info strings, by name (used by the fixture test).
pub const ALL_INFO: [(&str, &str); 7] = [
    ("db", INFO_DB),
    ("device_wrap", INFO_DEVICE_WRAP),
    ("payload", INFO_PAYLOAD),
    ("object_wrap", INFO_OBJECT_WRAP),
    ("kid", INFO_KID),
    ("recovery", INFO_RECOVERY),
    ("verify", INFO_VERIFY),
];

/// Password hashing algorithm identifier stored in the key file.
pub const ARGON2_ALG: &str = "argon2id13";
/// Argon2id iterations (t).
pub const ARGON2_OPSLIMIT: u64 = 3;
/// Argon2id memory (m), bytes: 64 MiB.
pub const ARGON2_MEMLIMIT: usize = 64 * 1024 * 1024;
/// Argon2id lanes (p). libsodium's Argon2id is single-lane; recorded for the format.
pub const ARGON2_PARALLELISM: u32 = 1;
/// Argon2id salt length.
pub const ARGON2_SALT_LEN: usize = 16;

/// Number of words in a recovery code.
pub const RECOVERY_WORDS: usize = 12;
/// Recovery-code entropy (BIP39: 12 words = 128 bits + 4-bit checksum).
pub const RECOVERY_ENTROPY_LEN: usize = 16;
/// SHA-256 of the embedded BIP39 English wordlist.
pub const BIP39_WORDLIST_SHA256: &str =
    "2f5eed53a4727b4bf8880d8f3f199efc90e58503646d9ff8eff3a2ed3b24dbda";

/// Associated data for the recovery wrap of master_key.
pub const AD_RECOVERY: &[u8] = b"tabelion.recovery.v1";
/// Associated data for master_key sealed under the passphrase KEK (key file v2, ADR-0007).
pub const AD_PASSPHRASE_WRAP: &[u8] = b"tabelion.passphrase-wrap.v2";
/// Associated data for the sealed X25519 identity seed.
pub const AD_DEVICE_X25519: &[u8] = b"tabelion.device.x25519.v1";
/// Associated data for the sealed Ed25519 signing seed.
pub const AD_DEVICE_ED25519: &[u8] = b"tabelion.device.ed25519.v1";
