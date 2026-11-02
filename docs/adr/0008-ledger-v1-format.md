# ADR 0008 — Ledger v1 format
Date: 2026-11-02 · Status: proposed (pending SPEC-03 review) · Touches: NEVER-BREAK §3

Context: NEVER-BREAK §3 fixes the entry fields `{seq, ts, actor, op, object_ids, content_hash, prev_hash, sig}`, deterministic CBOR or canonical JSON, SHA-256 and Ed25519. It leaves the concrete encoding, the hash input, the genesis entry and the code tables open. Those details are frozen from v1, so they are recorded here.

Decision:
1. **Encoding.** Deterministic CBOR (RFC 8949 §4.2.1). Each entry is a map with uint keys `0 seq, 1 ts, 2 actor = [kind, id16], 3 op, 4 object_ids = [id16…], 5 content_hash32, 6 prev_hash32, 7 sig64`. The decoder is strict: shortest form, definite lengths, sorted keys, no tags or floats, exactly these 8 keys.
2. **Hash and signature.** `hash = SHA-256(canonical CBOR of keys 0–6)` and `sig = Ed25519(hash)`. `prev_hash` of entry n is the hash of entry n−1. The signature is outside the hash, so hashes can be chained before signing (parallel batch signing).
3. **Genesis** (seq 0) is `op 0`, with:
   - `object_ids = [space_id]`, binding the chain to its space;
   - `content_hash = SHA-256(signing pubkey)` and `actor = Device(SHA-256(pubkey)[..16])`, binding the chain to its key;
   - `prev_hash = 0`.
4. **Codes.** Op codes 0–14 and actor kinds 0–3 are append-only. Unknown codes decode as `Other(n)` and still verify, so old verifiers accept newer chains.
5. **Interchange.**
   - `.tlc` is the entries concatenated.
   - JSON Lines is one canonical compact object per line, with both names and codes. Import requires byte-exact re-serialisation, so any edited byte is reported at its line.
   - CSV is export only.
6. **Independence.** The verifier (`tabelion-verify`) depends only on `tabelion-ledger` and libsodium. The core implements the ledger's `Signer` trait for its device key; the ledger never depends on the core.
7. **Freeze.** `tests/fixtures/ledger_v1.{tlc,jsonl}`, the pubkey and the head hash are pinned, and were cross-checked with hashlib and OpenSSL Ed25519. Any change fails CI with a pointer to NEVER-BREAK §3.

Consequences:
- Truncating the tail of a chain is not detectable from the chain alone. Callers compare against a known head, and chain-head anchoring (v1.5) closes this.
- Timestamps are not required to increase.
- The ledger stores ids only. Labels are resolved by the caller at query time.

Migration path: none; this is the first ledger format. A future format is a new version beside v1, never an edit.
