//! `tabelion-verify` end to end: exit codes 0 (valid) / 1 (invalid) / 2 (usage or I/O).

use std::process::Command;

use tabelion_ledger::*;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_tabelion-verify"))
}

fn setup() -> (tempfile::TempDir, String, Vec<LedgerEntry>) {
    let s = Ed25519Signer::from_seed([7; 32]).expect("s");
    let mut c = Chain::new([1; 16], 0, &s).expect("c");
    for i in 0..9u8 {
        c.record(
            &s,
            Draft {
                ts: i as i64,
                actor: ActorId {
                    kind: ActorKind::Agent,
                    id: [i; 16],
                },
                op: Op::ContextSearched,
                object_ids: vec![[i; 16]],
                content_hash: [i; 32],
            },
        )
        .expect("r");
    }
    let dir = tempfile::tempdir().expect("tmp");
    (dir, hex::encode(&s.public_key()), c.entries().to_vec())
}

#[test]
fn valid_chain_in_both_formats_exits_0() {
    let (dir, pk, entries) = setup();
    let tlc = dir.path().join("chain.tlc");
    let jsonl = dir.path().join("chain.jsonl");
    std::fs::write(&tlc, encode_chain(&entries)).expect("w");
    std::fs::write(&jsonl, to_jsonl(&entries)).expect("w");
    for f in [&tlc, &jsonl] {
        let out = bin().args(["--pubkey", &pk]).arg(f).output().expect("run");
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("OK: 10 entries"));
    }
}

#[test]
fn tampered_chain_exits_1_with_exact_seq() {
    let (dir, pk, mut entries) = setup();
    entries[7].ts += 1;
    let f = dir.path().join("chain.tlc");
    std::fs::write(&f, encode_chain(&entries)).expect("w");
    let out = bin()
        .args(["--pubkey", &pk, "--format", "cbor"])
        .arg(&f)
        .output()
        .expect("run");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("seq 7"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn wrong_key_exits_1_and_usage_errors_exit_2() {
    let (dir, _, entries) = setup();
    let f = dir.path().join("chain.tlc");
    std::fs::write(&f, encode_chain(&entries)).expect("w");
    let other = hex::encode(&Ed25519Signer::from_seed([8; 32]).expect("o").public_key());
    assert_eq!(
        bin()
            .args(["--pubkey", &other])
            .arg(&f)
            .output()
            .expect("run")
            .status
            .code(),
        Some(1)
    );
    assert_eq!(
        bin().arg(&f).output().expect("run").status.code(),
        Some(2),
        "missing --pubkey"
    );
    assert_eq!(
        bin()
            .args(["--pubkey", "zz"])
            .arg(&f)
            .output()
            .expect("run")
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        bin()
            .args(["--pubkey", &other, "/nonexistent/x.tlc"])
            .output()
            .expect("run")
            .status
            .code(),
        Some(2)
    );
}
