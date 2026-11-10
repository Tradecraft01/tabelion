# ADR 0008 — Ledger v1 format
Date: 2026-11-02 · Status: accepted (2026-11-02; §8 added at review) · Touches: NEVER-BREAK §3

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
8. **Signing-key rotation (op 15 `KeyRotated`, added at review).** Fields, within the frozen entry:
   - `actor = Device(device_id(previous key))`;
   - `object_ids = [device_id(new key)]`;
   - `content_hash = the new Ed25519 public key` (raw 32 bytes: the entry's payload is the key itself);
   - signed by the previous key.

   The verifier starts with the supplied (trusted) keys as the active set. A rotation must be signed by an active key; from the next seq onward that key is **retired** (never valid again in this chain, even if supplied) and the new key is active. Other active keys are unaffected. A rotation not signed by an active key, malformed, or back to a retired key fails at its own seq. `Chain::rotate_key` appends one; batches can't contain rotations. The addition is pinned by `ledger_v1_key_rotated.{tlc,jsonl}`, whose first 16 entries are byte-identical to `ledger_v1.*` (cross-checked with hashlib and OpenSSL).
9. **Clock-adjusted marker (added at review).** The reserved object id `CLOCK_ADJUSTED_ID = b"tabelion:clk-adj"`, when it is the last element of `object_ids`, means the writer raised `ts` to keep timestamps non-decreasing (`clock_adjusted = true`). No real object id can collide: ids are RFC 9562 UUIDs, and byte 8 of this value (`0x3a`) does not carry the RFC 9562 variant bits. Old verifiers see an ordinary id.

*(Amended, add-only: ADR-0011 adds op 17, ADR-0013 ops 18–19, ADR-0014 ops 20–21; ADR-0018 adds ops 22–23 and the reserved channel and attribution-tag ids `tabelion:via-app|via-cli|attr-me|attr-ot|attr-rp`, placed before the clock-adjusted marker.)*

Consequences:
- Truncating the tail of a chain is not detectable from the chain alone. The door persists the head `{seq, hash}` in the KeyStore with each append and refuses to open a chain that doesn't reach it (ARCHITECTURE §5). Chain-head anchoring (v1.5) closes the remaining gap: an attacker who can rewrite both.
- The format does not require timestamps to increase; the door clamps them and marks clamped entries (ARCHITECTURE §5).
- A verifier built before op 15 decodes rotations as `Other(15)` and only verifies post-rotation entries if it is given the new key as well.
- The ledger stores ids only. Labels are resolved by the caller at query time.

Migration path: none; this is the first ledger format. A future format is a new version beside v1, never an edit.
