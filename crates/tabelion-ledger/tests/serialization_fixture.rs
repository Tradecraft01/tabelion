//! FROZEN FORMAT guard — NEVER-BREAK §3.
//!
//! `tests/fixtures/ledger_v1.tlc` (canonical CBOR) and `ledger_v1.jsonl` were produced once
//! from the deterministic chain below. `ledger_v1_key_rotated.{tlc,jsonl}` were added later
//! for op `KeyRotated` (code 15): they extend that chain byte-for-byte (the original files are a
//! strict prefix) with a rotation and entries signed by the new key. If this test fails, the ledger serialization, hashing
//! or signing changed: existing ledgers and published verifiers would disagree. Do NOT update
//! the fixtures to make it pass; add a new format version alongside via an ADR.

use std::path::PathBuf;

use tabelion_ledger::*;

const GUARD: &str = "Frozen ledger format changed. See NEVER-BREAK §3: canonical serialization \
(deterministic CBOR), SHA-256 hashing and Ed25519 signing are fixed in v1. Add a new format \
version via an ADR; never edit tests/fixtures/ledger_v1.* to make this pass.";

/// Pinned independently of the fixture files, so editing both together still fails.
const PUBKEY_HEX: &str = "2152f8d19b791d24453242e15f2eab6cb7cffa7b6a5ed30097960e069881db12";
const HEAD_HEX: &str = "70b126f60b53a62850a175b8eb438a4bd56e7faf39a3c7c8e63e964c608a2f5e";
/// Key-rotation addition (ADR-0008 §8).
const ROTATED_PUBKEY_HEX: &str = "22fc297792f0b6ffc0bfcfdb7edb0c0aa14e025a365ec0e342e86e3829cb74b6";
const ROTATED_HEAD_HEX: &str = "c39d52cdc96624efa5a0fb45c96658e3f5b5308a4174055126b7652c98825c7a";

fn path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn fixture_chain() -> (Chain, Ed25519Signer) {
    let s = Ed25519Signer::from_seed([0x42; 32]).expect("signer");
    let mut c = Chain::new([0x5a; 16], 1_793_577_600_000, &s).expect("genesis");
    let kinds = [
        ActorKind::Member,
        ActorKind::Agent,
        ActorKind::Device,
        ActorKind::System,
        ActorKind::Other(42),
    ];
    let mut ops: Vec<Op> = (1..=14).map(Op::from_code).collect();
    ops.push(Op::Other(1000));
    for (i, op) in ops.into_iter().enumerate() {
        let b = i as u8;
        c.record(
            &s,
            Draft {
                ts: match i {
                    0 => 0,
                    1 => -1,
                    _ => 1_793_577_600_000 + 1000 * i as i64,
                },
                actor: ActorId {
                    kind: kinds[i % kinds.len()],
                    id: [b; 16],
                },
                op,
                object_ids: (0..(i % 4))
                    .map(|k| [b.wrapping_mul(16).wrapping_add(k as u8); 16])
                    .collect(),
                content_hash: [0xc0 | (b & 0x0f); 32],
            },
        )
        .expect("record");
    }
    (c, s)
}

/// The v1 fixture chain + `KeyRotated` (seq 16, signed by the genesis key) + 3 entries by the
/// new key.
fn rotated_fixture_chain() -> (Chain, Ed25519Signer) {
    let (mut c, s) = fixture_chain();
    let n = Ed25519Signer::from_seed([0x43; 32]).expect("new signer");
    c.rotate_key(&s, n.public_key(), 1_793_577_700_000)
        .expect("rotate");
    for i in 0..3u8 {
        c.record(
            &n,
            Draft {
                ts: 1_793_577_701_000 + i as i64,
                actor: ActorId {
                    kind: ActorKind::Agent,
                    id: [0xe0 | i; 16],
                },
                op: Op::from_code(1 + i as u64),
                object_ids: vec![[0xd0 | i; 16]],
                content_hash: [0xb0 | i; 32],
            },
        )
        .expect("record");
    }
    (c, n)
}

#[test]
fn binary_and_jsonl_formats_match_frozen_fixtures() {
    let (c, s) = fixture_chain();
    let tlc = std::fs::read(path("ledger_v1.tlc")).expect("fixture present");
    let jsonl = std::fs::read_to_string(path("ledger_v1.jsonl")).expect("fixture present");
    assert_eq!(encode_chain(c.entries()), tlc, "{GUARD}");
    assert_eq!(to_jsonl(c.entries()), jsonl, "{GUARD}");
    assert_eq!(hex::encode(&s.public_key()), PUBKEY_HEX, "{GUARD}");
    assert_eq!(hex::encode(&c.head()), HEAD_HEX, "{GUARD}");
}

#[test]
fn frozen_fixtures_verify() {
    let pk = [hex::decode_array::<32>(PUBKEY_HEX).expect("pk")];
    let tlc = std::fs::read(path("ledger_v1.tlc")).expect("fixture");
    let r = verify_bytes(&tlc, &pk);
    assert!(r.ok, "{GUARD} {r:?}");
    assert_eq!(r.entries, 16);
    assert_eq!(r.head.map(|h| hex::encode(&h)).as_deref(), Some(HEAD_HEX));
    let jsonl = std::fs::read(path("ledger_v1.jsonl")).expect("fixture");
    assert!(verify_jsonl_bytes(&jsonl, &pk).ok, "{GUARD}");
    assert_eq!(
        decode_chain(&tlc).expect("decode"),
        from_jsonl(std::str::from_utf8(&jsonl).expect("utf8")).expect("parse")
    );
}

#[test]
fn key_rotation_fixture_extends_v1_and_matches() {
    let (c, n) = rotated_fixture_chain();
    let tlc = std::fs::read(path("ledger_v1_key_rotated.tlc")).expect("fixture present");
    let jsonl =
        std::fs::read_to_string(path("ledger_v1_key_rotated.jsonl")).expect("fixture present");
    let v1_tlc = std::fs::read(path("ledger_v1.tlc")).expect("fixture present");
    let v1_jsonl = std::fs::read_to_string(path("ledger_v1.jsonl")).expect("fixture present");
    assert!(tlc.starts_with(&v1_tlc), "{GUARD}");
    assert!(jsonl.starts_with(&v1_jsonl), "{GUARD}");
    assert_eq!(encode_chain(c.entries()), tlc, "{GUARD}");
    assert_eq!(to_jsonl(c.entries()), jsonl, "{GUARD}");
    assert_eq!(Op::KeyRotated.code(), 15, "{GUARD}");
    assert_eq!(Op::ForgetProposed.code(), 16, "{GUARD}");
    assert_eq!(Op::ForgetProposed.name(), "forget_proposed", "{GUARD}");
    assert_eq!(Op::GrantDenied.code(), 17, "{GUARD}");
    assert_eq!(Op::GrantDenied.name(), "grant_denied", "{GUARD}");
    assert_eq!(Op::from_code(17), Op::GrantDenied, "{GUARD}");
    assert_eq!(Op::MemoryRejected.code(), 18, "{GUARD}");
    assert_eq!(Op::MemoryRejected.name(), "memory_rejected", "{GUARD}");
    assert_eq!(Op::RejectionsCleared.code(), 19, "{GUARD}");
    assert_eq!(
        Op::RejectionsCleared.name(),
        "rejections_cleared",
        "{GUARD}"
    );
    assert_eq!(Op::Locked.code(), 20, "{GUARD}");
    assert_eq!(Op::Locked.name(), "locked", "{GUARD}");
    assert_eq!(Op::Unlocked.code(), 21, "{GUARD}");
    assert_eq!(Op::Unlocked.name(), "unlocked", "{GUARD}");
    assert_eq!(Op::from_code(21), Op::Unlocked, "{GUARD}");
    assert_eq!(Op::AttributionSet.code(), 22, "{GUARD}");
    assert_eq!(Op::AttributionSet.name(), "attribution_set", "{GUARD}");
    assert_eq!(Op::AttributionCleared.code(), 23, "{GUARD}");
    assert_eq!(
        Op::AttributionCleared.name(),
        "attribution_cleared",
        "{GUARD}"
    );
    assert_eq!(Op::from_code(23), Op::AttributionCleared, "{GUARD}");
    assert_eq!(Op::RequestSuperseded.code(), 24, "{GUARD}");
    assert_eq!(
        Op::RequestSuperseded.name(),
        "request_superseded",
        "{GUARD}"
    );
    assert_eq!(Op::MemoryAlreadyHeld.code(), 25, "{GUARD}");
    assert_eq!(
        Op::MemoryAlreadyHeld.name(),
        "memory_already_held",
        "{GUARD}"
    );
    assert_eq!(Op::OwnerNamesSet.code(), 26, "{GUARD}");
    assert_eq!(Op::OwnerNamesSet.name(), "owner_names_set", "{GUARD}");
    assert_eq!(Op::from_code(26), Op::OwnerNamesSet, "{GUARD}");
    assert_eq!(Op::QuickSetup.code(), 27, "{GUARD}");
    assert_eq!(Op::QuickSetup.name(), "quick_setup", "{GUARD}");
    assert_eq!(&VIA_QUICK_ID, b"tabelion:via-qck", "{GUARD}");
    assert_eq!(&VIA_APP_ID, b"tabelion:via-app", "{GUARD}");
    assert_eq!(&VIA_CLI_ID, b"tabelion:via-cli", "{GUARD}");
    assert_eq!(&ATTRIBUTION_ME_ID, b"tabelion:attr-me", "{GUARD}");
    assert_eq!(&ATTRIBUTION_OTHER_ID, b"tabelion:attr-ot", "{GUARD}");
    assert_eq!(&ATTRIBUTION_ROLEPLAY_ID, b"tabelion:attr-rp", "{GUARD}");
    assert_eq!(hex::encode(&n.public_key()), ROTATED_PUBKEY_HEX, "{GUARD}");
    assert_eq!(hex::encode(&c.head()), ROTATED_HEAD_HEX, "{GUARD}");

    let pk = [hex::decode_array::<32>(PUBKEY_HEX).expect("pk")];
    let r = verify_bytes(&tlc, &pk);
    assert!(r.ok, "{GUARD} {r:?}");
    assert_eq!(r.entries, 20);
    assert_eq!(
        r.active_keys,
        vec![hex::decode_array::<32>(ROTATED_PUBKEY_HEX).expect("pk")]
    );
    assert!(verify_jsonl(&jsonl, &pk).ok, "{GUARD}");
}

#[test]
#[ignore = "generator: run once to create the frozen key-rotation fixtures; never to update them"]
fn generate_key_rotation_fixtures() {
    assert!(
        !path("ledger_v1_key_rotated.tlc").exists(),
        "fixture is frozen; refusing to overwrite"
    );
    let (c, n) = rotated_fixture_chain();
    std::fs::write(path("ledger_v1_key_rotated.tlc"), encode_chain(c.entries())).expect("write");
    std::fs::write(path("ledger_v1_key_rotated.jsonl"), to_jsonl(c.entries())).expect("write");
    println!(
        "ROTATED_PUBKEY_HEX={}\nROTATED_HEAD_HEX={}",
        hex::encode(&n.public_key()),
        hex::encode(&c.head())
    );
}

#[test]
#[ignore = "generator: run once to create the frozen fixtures; never to update them"]
fn generate_ledger_fixtures() {
    assert!(
        !path("ledger_v1.tlc").exists(),
        "fixture is frozen; refusing to overwrite"
    );
    let (c, s) = fixture_chain();
    std::fs::write(path("ledger_v1.tlc"), encode_chain(c.entries())).expect("write");
    std::fs::write(path("ledger_v1.jsonl"), to_jsonl(c.entries())).expect("write");
    println!(
        "PUBKEY_HEX={}\nHEAD_HEX={}",
        hex::encode(&s.public_key()),
        hex::encode(&c.head())
    );
}
