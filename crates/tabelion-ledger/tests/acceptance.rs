//! SPEC-03 acceptance (the 1 s budget is in `perf_budget.rs`): flipping one byte anywhere makes
//! verify report the exact seq of the entry containing that byte.

mod common;

use common::*;
use tabelion_ledger::*;

/// Byte ranges of each entry in the `.tlc` encoding.
fn offsets(entries: &[LedgerEntry]) -> Vec<std::ops::Range<usize>> {
    let mut at = 0;
    entries
        .iter()
        .map(|e| {
            let len = e.to_cbor().len();
            at += len;
            at - len..at
        })
        .collect()
}

#[test]
fn single_byte_flip_in_100k_chain_reports_exact_seq() {
    let c = build(100_000 - 1);
    let pk = [signer().public_key()];
    let bytes = encode_chain(c.entries());
    let ranges = offsets(c.entries());
    // Deterministic spread of positions: start, end, and a stride through the middle.
    let mut positions = vec![0, 1, bytes.len() - 1];
    positions.extend((0..20).map(|k| (k * 7_919_993 + 12_345) % bytes.len()));
    for pos in positions {
        let want = ranges
            .iter()
            .position(|r| r.contains(&pos))
            .expect("in some entry") as u64;
        let mut t = bytes.clone();
        t[pos] ^= 0xff;
        let r = verify_bytes(&t, &pk);
        assert!(!r.ok);
        assert_eq!(r.first_bad_seq, Some(want), "byte {pos}: {:?}", r.reason);
    }
}

#[test]
fn every_byte_flip_in_cbor_is_reported_at_its_entry() {
    let c = build(11);
    let pk = [signer().public_key()];
    let bytes = encode_chain(c.entries());
    let ranges = offsets(c.entries());
    for pos in 0..bytes.len() {
        let want = ranges
            .iter()
            .position(|r| r.contains(&pos))
            .expect("in range") as u64;
        for mask in [0x01u8, 0xff] {
            let mut t = bytes.clone();
            t[pos] ^= mask;
            let r = verify_bytes(&t, &pk);
            assert_eq!(
                r.first_bad_seq,
                Some(want),
                "byte {pos} ^ {mask:#04x}: {:?}",
                r.reason
            );
        }
    }
}

#[test]
fn every_byte_flip_in_jsonl_is_reported_at_its_line() {
    let c = build(5);
    let pk = [signer().public_key()];
    let text = to_jsonl(c.entries()).into_bytes();
    for pos in 0..text.len() {
        // A line's terminating newline belongs to that line.
        let want = text[..pos].iter().filter(|b| **b == b'\n').count() as u64;
        let mut t = text.clone();
        t[pos] ^= 0x01;
        let r = verify_jsonl_bytes(&t, &pk);
        assert_eq!(
            r.first_bad_seq,
            Some(want),
            "byte {pos} ({:?}): {:?}",
            text[pos] as char,
            r.reason
        );
    }
}

#[test]
fn truncation_is_not_detectable_without_anchoring() {
    // Documented limitation (anchoring is v1.5): a prefix of a valid chain is a valid chain.
    let c = build(10);
    let r = verify(&c.entries()[..5], &[signer().public_key()]);
    assert!(r.ok);
    assert_ne!(
        r.head,
        Some(c.head()),
        "callers compare the head hash with a known value"
    );
}
