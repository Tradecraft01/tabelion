//! Op `KeyRotated` (ADR-0008 §8): a rotation entry is signed by the previous key; from the
//! next seq onward the verifier requires the new key and refuses the retired one.

use std::process::Command;

use tabelion_ledger::*;

fn key(seed: u8) -> Ed25519Signer {
    Ed25519Signer::from_seed([seed; 32]).expect("signer")
}

fn draft(i: u8) -> Draft {
    Draft {
        ts: 1_000 + i as i64,
        actor: ActorId {
            kind: ActorKind::Agent,
            id: [i; 16],
        },
        op: Op::ContextSearched,
        object_ids: vec![[i; 16]],
        content_hash: [i; 32],
    }
}

/// genesis(A) · 3 by A · rotate A→B (seq 4) · 3 by B · rotate B→C (seq 8) · 2 by C.
fn rotated_chain() -> Chain {
    let (a, b, c) = (key(1), key(2), key(3));
    let mut ch = Chain::new([9; 16], 0, &a).expect("genesis");
    ch.record_batch(&a, (1..=3).map(draft).collect())
        .expect("by A");
    assert_eq!(ch.rotate_key(&a, b.public_key(), 500).expect("A→B").seq, 4);
    ch.record_batch(&b, (5..=7).map(draft).collect())
        .expect("by B");
    assert_eq!(ch.rotate_key(&b, c.public_key(), 900).expect("B→C").seq, 8);
    for i in 9..=10 {
        ch.record(&c, draft(i)).expect("by C");
    }
    ch
}

/// Re-sign entry `seq` with `with` and re-link every later entry (each signed by its proper key),
/// so the only defect is the signer of `seq`.
fn resign_from(entries: &mut [LedgerEntry], seq: usize, with: &Ed25519Signer) {
    let signer_for = |i: usize| match i {
        0..=4 => key(1),
        5..=8 => key(2),
        _ => key(3),
    };
    for i in seq..entries.len() {
        if i > 0 {
            entries[i].prev_hash = entries[i - 1].hash();
        }
        let h = entries[i].hash();
        entries[i].sig = if i == seq {
            with.sign_hash(&h)
        } else {
            signer_for(i).sign_hash(&h)
        }
        .expect("sign");
    }
}

#[test]
fn rotate_append_verify_passes() {
    let ch = rotated_chain();
    let (a, b, c) = (key(1), key(2), key(3));
    let trusted = [a.public_key()];

    let r = verify(ch.entries(), &trusted);
    assert!(r.ok, "{r:?}");
    assert_eq!(r.entries, 11);
    assert_eq!(r.head, Some(ch.head()));
    assert_eq!(r.active_keys, vec![c.public_key()]);
    assert_eq!(ch.active_keys(), &[c.public_key()]);

    let rot = &ch.entries()[4];
    assert_eq!(rot.op, Op::KeyRotated);
    assert_eq!(
        rot.content_hash,
        b.public_key(),
        "new key carried in the entry"
    );
    assert_eq!(rot.actor.id, device_id(&a.public_key()));
    assert_eq!(rot.object_ids, vec![device_id(&b.public_key())]);

    // Both interchange formats carry rotations and verify with only the genesis key.
    assert!(verify_bytes(&encode_chain(ch.entries()), &trusted).ok);
    let jsonl = to_jsonl(ch.entries());
    assert!(jsonl.contains("\"op\":\"key_rotated\",\"op_code\":15"));
    assert!(verify_jsonl(&jsonl, &trusted).ok);

    // Reloading restores the active key: the chain continues with C, not A or B.
    let mut loaded = Chain::from_entries(ch.entries().to_vec(), &trusted).expect("load");
    assert_eq!(loaded.active_keys(), &[c.public_key()]);
    assert!(loaded.record(&a, draft(11)).is_err(), "retired A");
    assert!(loaded.record(&b, draft(11)).is_err(), "retired B");
    assert!(loaded.rotate_key(&a, key(4).public_key(), 0).is_err());
    loaded.record(&c, draft(11)).expect("active C");
    assert!(verify(loaded.entries(), &trusted).ok);
}

#[test]
fn rotation_signed_by_wrong_key_fails_at_that_seq() {
    let ch = rotated_chain();
    let trusted = [key(1).public_key()];
    let stranger = key(66);

    let mut e = ch.entries().to_vec();
    resign_from(&mut e, 4, &stranger);
    let r = verify(&e, &trusted);
    assert_eq!(r.first_bad_seq, Some(4), "{r:?}");
    assert_eq!(
        r.reason.as_deref(),
        Some("key rotation not signed by an active key")
    );

    // Second rotation signed by A (retired at seq 4) instead of B.
    let mut e = ch.entries().to_vec();
    resign_from(&mut e, 8, &key(1));
    let r = verify(&e, &trusted);
    assert_eq!(r.first_bad_seq, Some(8), "{r:?}");

    // The same entry is refused on append.
    let mut fresh = Chain::from_entries(ch.entries()[..4].to_vec(), &trusted).expect("prefix");
    let mut forged = ch.entries()[4].clone();
    forged.sig = stranger.sign_hash(&forged.hash()).expect("sign");
    assert!(matches!(
        fresh.append(forged),
        Err(LedgerError::Invalid { seq: 4, .. })
    ));
    assert!(fresh.rotate_key(&stranger, key(5).public_key(), 0).is_err());
    assert_eq!(fresh.len(), 4, "failed rotations leave no trace");
}

#[test]
fn retired_key_signature_after_rotation_fails_at_that_seq() {
    let ch = rotated_chain();
    let mut e = ch.entries().to_vec();
    resign_from(&mut e, 6, &key(1)); // A signs after its retirement at seq 4.
    let r = verify(&e, &[key(1).public_key()]);
    assert_eq!(r.first_bad_seq, Some(6), "{r:?}");
    assert_eq!(r.reason.as_deref(), Some("bad signature"));

    // Supplying the retired key explicitly does not reactivate it.
    let r = verify(&e, &[key(1).public_key(), key(2).public_key()]);
    assert_eq!(r.first_bad_seq, Some(6));
}

#[test]
fn rotation_tampering_is_located() {
    let ch = rotated_chain();
    let trusted = [key(1).public_key()];
    // New key swapped for an attacker's: the rotation's own signature breaks.
    let mut e = ch.entries().to_vec();
    e[4].content_hash = key(66).public_key();
    assert_eq!(verify(&e, &trusted).first_bad_seq, Some(4));
    // Malformed rotation (wrong device id) even when validly signed by the active key.
    let mut e = ch.entries().to_vec();
    e[4].object_ids = vec![[0; 16]];
    resign_from(&mut e, 4, &key(1));
    let r = verify(&e, &trusted);
    assert_eq!(r.first_bad_seq, Some(4));
    assert_eq!(r.reason.as_deref(), Some("malformed key rotation"));
    // Every byte of the chain, flipped, is reported at its entry.
    let bytes = encode_chain(ch.entries());
    let mut at = 0;
    for entry in ch.entries() {
        let len = entry.to_cbor().len();
        for i in at..at + len {
            let mut t = bytes.clone();
            t[i] ^= 0x01;
            let r = verify_bytes(&t, &trusted);
            assert!(!r.ok);
            assert_eq!(r.first_bad_seq, Some(entry.seq), "byte {i}");
        }
        at += len;
    }
}

#[test]
fn rotation_is_not_batchable_and_survives_large_chains() {
    let a = key(1);
    let mut ch = Chain::new([9; 16], 0, &a).expect("g");
    let mut d = draft(1);
    d.op = Op::KeyRotated;
    assert!(ch.record_batch(&a, vec![d]).is_err());

    // Parallel path (>= 2048 entries) with a rotation in the middle.
    let n = 5_000u32;
    ch.record_batch(&a, (0..n).map(|i| draft((i % 200) as u8)).collect())
        .expect("a");
    ch.rotate_key(&a, key(2).public_key(), 0).expect("rotate");
    ch.record_batch(&key(2), (0..n).map(|i| draft((i % 200) as u8)).collect())
        .expect("b");
    assert!(verify(ch.entries(), &[a.public_key()]).ok);
    let mut e = ch.entries().to_vec();
    let target = (n as usize) + 3_000;
    let h = e[target].hash();
    e[target].sig = a.sign_hash(&h).expect("sign");
    assert_eq!(
        verify(&e, &[a.public_key()]).first_bad_seq,
        Some(target as u64)
    );
}

#[test]
fn cli_honours_rotation_with_only_the_genesis_key() {
    let ch = rotated_chain();
    let dir = tempfile::tempdir().expect("tmp");
    let f = dir.path().join("rotated.tlc");
    std::fs::write(&f, encode_chain(ch.entries())).expect("w");
    let run = |pk: &PublicKey| {
        Command::new(env!("CARGO_BIN_EXE_tabelion-verify"))
            .args(["--pubkey", &hex::encode(pk)])
            .arg(&f)
            .output()
            .expect("run")
            .status
            .code()
    };
    assert_eq!(run(&key(1).public_key()), Some(0));
    assert_eq!(run(&key(3).public_key()), Some(1), "not the genesis key");
}
