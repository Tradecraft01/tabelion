//! FROZEN FORMAT guard — NEVER-BREAK §2.
//!
//! `tests/fixtures/key_derivation_v1.json` pins every key-derivation constant (HKDF salt and
//! info strings, Argon2id parameters, recovery-code format) and known-answer outputs. If this
//! test fails, a change would make existing vaults unreadable. Do NOT update the fixture to
//! make it pass: add a new derivation beside the old one (new kid/alg path) via an ADR.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tabelion_core::keys::{self, constants as c, legacy_v0, KdfParams, MasterKey, RecoveryCode};

const GUARD: &str = "Frozen key-derivation format changed. See NEVER-BREAK §2: existing vaults \
would become unreadable. Add a new derivation with a new kid/alg path and an ADR instead of \
changing this one; never edit tests/fixtures/key_derivation_v1.json to make this pass.";

#[derive(Serialize, Deserialize, PartialEq, Debug)]
struct Fixture {
    note: String,
    hkdf_salt: String,
    info: BTreeMap<String, String>,
    kat_ikm_hex: String,
    hkdf_kat: BTreeMap<String, String>,
    kid_kat: String,
    argon2: Argon2,
    recovery: Recovery,
    legacy_v0_kid_kat: String,
}

#[derive(Serialize, Deserialize, PartialEq, Debug)]
struct Argon2 {
    alg: String,
    opslimit: u64,
    memlimit: u64,
    parallelism: u32,
    salt_len: usize,
    kat_passphrase: String,
    kat_salt_hex: String,
    kat_verifier_hex: String,
}

#[derive(Serialize, Deserialize, PartialEq, Debug)]
struct Recovery {
    words: usize,
    entropy_len: usize,
    wordlist_sha256: String,
    kat_entropy_hex: String,
    kat_words: String,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

const KAT_IKM: [u8; 32] = [0x01; 32];
const KAT_SALT: [u8; 16] = [0x02; 16];
const KAT_PASS: &str = "tabelion known-answer passphrase";
const KAT_ENTROPY: [u8; 16] = [0x7f; 16];

/// What the current code produces.
fn compute() -> Fixture {
    let info: BTreeMap<String, String> = c::ALL_INFO
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let hkdf_kat = c::ALL_INFO
        .iter()
        .map(|(k, v)| {
            (
                k.to_string(),
                hex(&*keys::hkdf_sha256_32(&KAT_IKM, v).expect("hkdf")),
            )
        })
        .collect();
    let m = MasterKey::from_passphrase(KAT_PASS.as_bytes(), &KdfParams::with_salt(KAT_SALT))
        .expect("argon2id");
    Fixture {
        note: "FROZEN — NEVER-BREAK §2. Do not edit; see tests/key_derivation_fixture.rs.".into(),
        hkdf_salt: String::from_utf8(c::HKDF_SALT.to_vec()).expect("utf8"),
        info,
        kat_ikm_hex: hex(&KAT_IKM),
        hkdf_kat,
        kid_kat: hex(&keys::kid_of(&KAT_IKM).expect("kid")),
        argon2: Argon2 {
            alg: c::ARGON2_ALG.into(),
            opslimit: c::ARGON2_OPSLIMIT,
            memlimit: c::ARGON2_MEMLIMIT as u64,
            parallelism: c::ARGON2_PARALLELISM,
            salt_len: c::ARGON2_SALT_LEN,
            kat_passphrase: KAT_PASS.into(),
            kat_salt_hex: hex(&KAT_SALT),
            kat_verifier_hex: hex(&m.verifier().expect("verifier")),
        },
        recovery: Recovery {
            words: c::RECOVERY_WORDS,
            entropy_len: c::RECOVERY_ENTROPY_LEN,
            wordlist_sha256: c::BIP39_WORDLIST_SHA256.into(),
            kat_entropy_hex: hex(&KAT_ENTROPY),
            kat_words: RecoveryCode::from_entropy(KAT_ENTROPY).words().to_string(),
        },
        legacy_v0_kid_kat: hex(&legacy_v0::payload_key(&MasterKey::from_bytes([0x5a; 32]))
            .expect("legacy")
            .kid()),
    }
}

fn path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/key_derivation_v1.json")
}

fn frozen() -> Fixture {
    serde_json::from_str(&std::fs::read_to_string(path()).expect("fixture present"))
        .expect("fixture parses")
}

#[test]
fn constants_match_frozen_fixture() {
    let (want, got) = (frozen(), compute());
    assert_eq!(got.hkdf_salt, want.hkdf_salt, "{GUARD}");
    assert_eq!(got.info, want.info, "{GUARD}");
    assert_eq!(got.argon2.alg, want.argon2.alg, "{GUARD}");
    assert_eq!(got.argon2.opslimit, want.argon2.opslimit, "{GUARD}");
    assert_eq!(got.argon2.memlimit, want.argon2.memlimit, "{GUARD}");
    assert_eq!(got.argon2.parallelism, want.argon2.parallelism, "{GUARD}");
    assert_eq!(got.argon2.salt_len, want.argon2.salt_len, "{GUARD}");
    assert_eq!(got.recovery, want.recovery, "{GUARD}");
}

#[test]
fn derivations_match_known_answers() {
    let (want, got) = (frozen(), compute());
    assert_eq!(got.hkdf_kat, want.hkdf_kat, "{GUARD}");
    assert_eq!(got.kid_kat, want.kid_kat, "{GUARD}");
    assert_eq!(
        got.argon2.kat_verifier_hex, want.argon2.kat_verifier_hex,
        "{GUARD}"
    );
    assert_eq!(got.legacy_v0_kid_kat, want.legacy_v0_kid_kat, "{GUARD}");
    assert_eq!(got, want, "{GUARD}");
}

#[test]
fn spec_values_are_pinned_independently_of_the_fixture() {
    // SPEC-02 §1: Argon2id m=64 MiB, t=3, p=1. Pinned here too, so editing constants.rs *and*
    // the fixture together still fails.
    assert_eq!(c::ARGON2_ALG, "argon2id13");
    assert_eq!(c::ARGON2_MEMLIMIT, 64 * 1024 * 1024);
    assert_eq!(c::ARGON2_OPSLIMIT, 3);
    assert_eq!(c::ARGON2_PARALLELISM, 1);
    assert_eq!(c::INFO_DB, "tabelion/v1/db");
    assert_eq!(c::INFO_PAYLOAD, "tabelion/v1/payload");
    let distinct: std::collections::BTreeSet<_> = c::ALL_INFO.iter().map(|(_, v)| v).collect();
    assert_eq!(
        distinct.len(),
        c::ALL_INFO.len(),
        "info strings must be distinct"
    );
    // Legacy kid equals the kid SPEC-01 wrote into tests/fixtures/events_v1.json.
    assert_eq!(
        frozen().legacy_v0_kid_kat,
        "706082c4d7c4a0f0eaa6525b3bd9a23b"
    );
}

#[test]
#[ignore = "generator: run once to create the frozen fixture; never to update it"]
fn generate_key_derivation_fixture() {
    assert!(!path().exists(), "fixture is frozen; refusing to overwrite");
    let json = serde_json::to_string_pretty(&compute()).expect("ser") + "\n";
    std::fs::write(path(), json).expect("write");
}

/// ADR-0013: the rejected-text fingerprint key and HMAC, pinned against an independent
/// implementation (Python `hmac`/`hashlib` HKDF-SHA-256 and HMAC-SHA-256).
#[test]
fn reject_hash_derivation_known_answer() {
    assert_eq!(
        c::INFO_REJECT_HASH,
        "tabelion/v1/reject-hash",
        "NEVER-BREAK §2: frozen"
    );
    let k = keys::hkdf_sha256_32(&[0x42; 32], c::INFO_REJECT_HASH).expect("hkdf");
    assert_eq!(
        keys::kid_hex_bytes(&*k),
        "5a038850313258581b4520c995196286c1e02daca303c50db496bb7294c79f2a"
    );
    use libsodium_rs::crypto_auth::hmacsha256;
    let tag = hmacsha256::auth(
        tabelion_core::import::normalize("I prefer GREEN tea!").as_bytes(),
        &hmacsha256::Key::from_bytes(&*k).expect("key"),
    )
    .expect("hmac");
    assert_eq!(
        keys::kid_hex_bytes(&tag),
        "be360eb7642aaf8424118a3ff1e5318a93547307ba3554bd3f22ff4bce6d9727"
    );
}
