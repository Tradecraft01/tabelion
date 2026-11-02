//! Frozen key-file fixtures (NEVER-BREAK §2, ADR-0007). Never edit or regenerate them.
//!
//! - `key_file_v1.json`: written by SPEC-02 before ADR-0007 (master = Argon2id(passphrase)).
//! - `key_file_v2.json`: random master sealed under KEK = Argon2id(passphrase).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tabelion_core::keys::{
    self, constants, KeyFile, RecoveryCode, Setup, KEY_FILE_V1, KEY_FILE_V2,
};
use tabelion_core::CryptoError;

#[derive(Serialize, Deserialize)]
struct Fixture {
    note: String,
    passphrase: String,
    recovery_words: String,
    verifier_hex: String,
    #[serde(default)]
    ad_passphrase_wrap: Option<String>,
    key_file: serde_json::Value,
}

fn path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn load(name: &str) -> (Fixture, KeyFile) {
    let f: Fixture = serde_json::from_str(&std::fs::read_to_string(path(name)).expect("fixture"))
        .expect("parse");
    let kf = KeyFile::from_json(&f.key_file.to_string()).expect("key file parses");
    (f, kf)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn v1_key_file_still_unlocks_and_recovers() {
    let (f, kf) = load("key_file_v1.json");
    assert_eq!(kf.v, KEY_FILE_V1);
    let m = keys::unlock_with_passphrase(f.passphrase.as_bytes(), &kf).expect("v1 unlock");
    assert_eq!(hex(&m.verifier().expect("v")), f.verifier_hex);
    let r = keys::recover(&RecoveryCode::parse(&f.recovery_words).expect("code"), &kf)
        .expect("recover");
    assert_eq!(hex(&r.verifier().expect("v")), f.verifier_hex);
    assert_eq!(
        keys::unlock_with_passphrase(b"wrong", &kf).err(),
        Some(CryptoError::WrongPassphrase)
    );
}

#[test]
fn v1_key_file_upgrades_to_v2_on_passphrase_change_keeping_master_key() {
    let (f, kf) = load("key_file_v1.json");
    let upgraded =
        keys::change_passphrase(f.passphrase.as_bytes(), b"brand new", &kf).expect("change");
    assert_eq!(upgraded.v, KEY_FILE_V2);
    let m = keys::unlock_with_passphrase(b"brand new", &upgraded).expect("unlock");
    assert_eq!(
        hex(&m.verifier().expect("v")),
        f.verifier_hex,
        "same master_key, so all data stays readable"
    );
    assert_eq!(
        keys::unlock_with_passphrase(f.passphrase.as_bytes(), &upgraded).err(),
        Some(CryptoError::WrongPassphrase)
    );
    let reparsed = KeyFile::from_json(&upgraded.to_json().expect("json")).expect("v2 round-trips");
    assert_eq!(reparsed, upgraded);
}

#[test]
fn v2_key_file_unlocks_and_recovers() {
    let (f, kf) = load("key_file_v2.json");
    assert_eq!(kf.v, KEY_FILE_V2);
    assert_eq!(
        f.ad_passphrase_wrap.as_deref().map(str::as_bytes),
        Some(constants::AD_PASSPHRASE_WRAP),
        "frozen AD — NEVER-BREAK §2"
    );
    let m = keys::unlock_with_passphrase(f.passphrase.as_bytes(), &kf).expect("v2 unlock");
    assert_eq!(
        hex(&m.verifier().expect("v")),
        f.verifier_hex,
        "key file v2 format changed — NEVER-BREAK §2"
    );
    let r = keys::recover(&RecoveryCode::parse(&f.recovery_words).expect("code"), &kf)
        .expect("recover");
    assert_eq!(hex(&r.verifier().expect("v")), f.verifier_hex);
    assert_eq!(
        keys::unlock_with_passphrase(b"wrong", &kf).err(),
        Some(CryptoError::WrongPassphrase)
    );
}

#[test]
#[ignore = "one-off: freeze a v2 key file; never regenerate"]
fn generate_key_file_v2() {
    assert!(!path("key_file_v2.json").exists(), "frozen");
    let pass = "fixture passphrase v2";
    let setup = Setup::with_passphrase(pass.as_bytes()).expect("setup");
    let out = Fixture {
        note: "ADR-0007 v2 key file (random master sealed under Argon2id(passphrase)). Frozen. Test passphrase only.".into(),
        passphrase: pass.into(),
        recovery_words: setup.recovery_code.words().to_string(),
        verifier_hex: hex(&setup.master_key.verifier().expect("v")),
        ad_passphrase_wrap: Some(String::from_utf8(constants::AD_PASSPHRASE_WRAP.to_vec()).expect("utf8")),
        key_file: serde_json::from_str(&setup.key_file.to_json().expect("json")).expect("v"),
    };
    std::fs::write(
        path("key_file_v2.json"),
        serde_json::to_string_pretty(&out).expect("ser") + "\n",
    )
    .expect("write");
}
