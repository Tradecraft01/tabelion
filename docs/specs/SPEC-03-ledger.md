# SPEC-03 — Ledger: hash chain, signatures, verifier

Crate: `crates/tabelion-ledger`. Estimated: 4 days. Depends on: SPEC-02 (signing key).

## Scope
1. `LedgerEntry { seq, ts, actor: ActorId, op: Op, object_ids: Vec<Id>, content_hash: [u8;32], prev_hash: [u8;32], sig: [u8;64] }`.
2. Canonical serialization: deterministic CBOR (RFC 8949 §4.2). Hash SHA-256 over canonical bytes. Sign Ed25519 over hash.
3. `append(entry)` validates `prev_hash` == hash(last); per-space chain; genesis entry defined.
4. `verify(chain, pubkeys) -> Report { ok, first_bad_seq, reason }`.
5. Exports: JSON Lines, CSV. Separate binary `tabelion-verify` that depends only on this crate.
6. Views: by actor, by day, by label (labels resolved from core projections at query time; the ledger stores ids only).

## Acceptance
- 100k entries append + verify < 1 s. Flip one byte anywhere → verify reports exact seq.
- Serialization fixture committed; any change to it fails CI with a pointer to NEVER-BREAK §3.
