//! FROZEN FORMAT guard — NEVER-BREAK §3.
//!
//! `tests/fixtures/ledger_v1.tlc` (canonical CBOR) and `ledger_v1.jsonl` were produced once
//! from the deterministic chain below. If this test fails, the ledger serialization, hashing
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
