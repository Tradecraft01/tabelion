# SPEC-03 report — Ledger: hash chain, signatures, verifier

Status: approved and merged (`--no-ff`) with the review additions below. Workspace `cargo test` 163 passed / 0 failed / 11 ignored. The ledger crate has 44 tests and 2 ignored fixture generators, and core gained 1 test (device-key signing). `clippy -D warnings` and `fmt --check` are clean. No `unwrap`/`expect`/`panic!` outside tests.

## What shipped (`crates/tabelion-ledger`)
- **`LedgerEntry`** has exactly the NEVER-BREAK §3 fields. Ops are append-only codes 0–14 (door tools, vault mutations, `AccessDenied`). Unknown op and actor codes decode as `Other(n)`, so they still verify.
- **Canonical serialization** is deterministic CBOR (RFC 8949 §4.2), with a strict decoder that rejects non-canonical input. It passes RFC 8949 Appendix A vectors. The direct encoder is tested byte-equal to the generic one.
  - hash = SHA-256 over the canonical bytes without the signature; sig = Ed25519(hash).
- **`Chain`** has `new` (genesis), `append` (checks seq, `prev_hash == hash(last)`, no second genesis, and the signature), `record`, `record_batch` (hashes in order, signatures in parallel; identical output to `record`) and `from_entries` (full verify).
  - The genesis entry binds the chain to its space id and its signing key.
- **`verify(chain, pubkeys) -> Report { ok, first_bad_seq, reason, space, head }`**, plus `verify_bytes` (`.tlc`) and `verify_jsonl[_bytes]`. Hashing and signature checks run in parallel; the first bad position is exact.
- **Exports:** JSON Lines (canonical, round-trips, verifiable) and CSV.
- **`tabelion-verify` binary:** exit 0 valid, 1 invalid, 2 usage/IO. Its normal dependencies are this crate, libsodium-rs and small utility crates (serde, anyhow, thiserror, tracing, zeroize); `cargo tree` shows no `tabelion-core`.
- **Views:** by actor, by UTC day, by label. Labels come from a caller-supplied resolver; the ledger stores ids only.
- **Core:** `DeviceSigningKey` implements the ledger's `Signer` trait. A test checks that a device-signed chain verifies.

## Acceptance
- **100k entries, append + verify: 711 ms in release** (append 313 ms, verify ~400 ms), on 10 cores. The 1 s assertion runs in release builds; a debug build takes about 1.4 s and only prints the timing.
- **Flip one byte anywhere → exact seq.** This is tested exhaustively, every byte with masks `0x01` and `0xff`, over a 12-entry `.tlc` chain. It is also tested over every byte of a JSONL export, and at 23 spread positions in the 100k chain.
- **Serialization fixture.** `tests/fixtures/ledger_v1.{tlc,jsonl}` plus the pinned public key and head hash. I cross-checked them independently: a separate Python CBOR walker and hashlib produce the same head, and OpenSSL verifies all 16 Ed25519 signatures. Changing a field key makes CI fail with the NEVER-BREAK §3 message (mutation-tested).

## Deviations and decisions (ADR-0008, accepted)
1. **Concrete v1 format** (NEVER-BREAK §3 left it open): integer map keys, signature outside the hash, the genesis definition, and the code tables.
2. **Parallel batch signing and verification.** Done sequentially, Ed25519 (8 µs to sign, 18 µs to verify) would take about 2.7 s for 100k, against the 1 s budget. Single `record` calls remain sequential.
3. **Persistence is not in this crate.** The door (SPEC-04) stores entries within its own transaction boundary (write after respond). `Chain` is the in-memory validator.
4. **`verify` accepts any of the supplied keys** for non-genesis entries (multi-device later). The genesis entry must be signed by the key it names.

## Review additions (2026-11-02)
- **Op 15 `KeyRotated { new_pubkey }`** (ADR-0008 §8). The new key rides in `content_hash`; `actor` and `object_ids` name the old and new device ids; the entry is signed by the previous key. The verifier tracks the active key set per seq: from the next seq the old key is retired for good (even if the caller supplies it), the new one is active. `Chain::rotate_key`, `Chain::active_keys`, `Report::active_keys`. Tests (`tests/key_rotation.rs`):
  - rotate + append + verify passes with only the genesis key (two rotations, `.tlc`, JSONL, reload-and-continue, CLI);
  - a rotation signed by a wrong key fails at that seq (stranger key, retired key), and `append` refuses it;
  - a retired key signing after its rotation fails at that entry; swapping the new key or a malformed rotation fails at the rotation; every flipped byte is still located exactly; the parallel path is covered.
- **Fixture addition.** `ledger_v1_key_rotated.{tlc,jsonl}` = the v1 fixture chain, byte-identical as a prefix (asserted), plus a rotation and 3 entries by the new key; new pubkey and head pinned. Cross-checked independently: Python CBOR walk + hashlib reproduce the head, OpenSSL verifies all 20 signatures and rejects entry 17 under the retired key. The original `ledger_v1.*` files are unchanged.
- **Budget test isolated.** Run alongside the 100k byte-flip test in one binary, the 1 s budget test failed in release (1.4 s, CPU contention; reproduced on the pre-review commit too). It now lives alone in `tests/perf_budget.rs`: 732 ms in a full `cargo test --release`.
- **Door obligations** documented in ARCHITECTURE §5 and SPEC-04: (a) chain head `{seq, hash}` persisted in the KeyStore in the same transaction as each append, verified on open (`Truncated` otherwise); (b) `ts` clamped to `>=` previous with `clock_adjusted = true`. For (b) the ledger crate gains the frozen marker `CLOCK_ADJUSTED_ID` (ADR-0008 §9; last element of `object_ids`, since the entry has no spare field), `LedgerEntry::clock_adjusted()`/`objects()`, and a `clock_adjusted` CSV column.

## Open questions
- Verifiers built before op 15 see rotations as `Other(15)` and need the new key supplied too. Nothing has shipped, so this only matters for third-party verifiers written against the v1 docs.
