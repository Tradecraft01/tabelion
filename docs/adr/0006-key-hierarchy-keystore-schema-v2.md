# ADR 0006 — Key hierarchy implementation: KeyStore, sealed memory bodies (schema v2), HKDF tree
Date: 2026-11-02 · Status: proposed (pending SPEC-02 review) · Touches: NEVER-BREAK §1 (event schema), §2 (keys), §6 (store)

## Context
SPEC-02 requires `forget` to crypto-shred each memory's object key. It also requires the db and payload keys to come from the hierarchy via HKDF, while the SPEC-01 fixture stays readable. Three constraints follow:
1. The wrapped object key must be erasable. The event log is append-only and must never allow that, and the frozen `Store` trait has no erasable storage.
2. A v1 `MemoryProposed` carries `content` and `labels` inside the event payload. That payload is sealed under a space-wide key, so destroying a per-object key cannot remove them.
3. HKDF cannot reproduce SPEC-01's `crypto_kdf` bytes.

## Decision
1. **`KeyStore` trait.** A new trait beside `Store`, which stays unchanged: `kv_put/get/list/delete` and `purge`. Values are always ciphertext (sealed boxes, envelopes) or public keys. SQLite stores them in a `key_records` table (store schema 2, migrated from 1), with `secure_delete` on and a WAL `TRUNCATE` checkpoint on purge. Key material is not domain state, so it does not become events. The ledger (SPEC-03) can record key operations by id.
2. **Event `schema_version` 2.** `MemoryProposed` replaces `content` and `labels` with `body: MemoryBodyRef`, which is either `{sealed: Envelope}` or `{inline: {content, labels}}`.
   - The sealed body is encrypted under the per-memory object key, with associated data bound to (space, memory). The object key is wrapped by the space's object-wrap key and stored in the KeyStore. `forget` deletes it.
   - `provenance`, `memory_type` and `confidence` stay in the payload, which keeps NEVER-BREAK §9 metadata on the tombstone.
   - Migration: the replay step `upcast_v1_to_v2` maps v1 `content`/`labels` to `inline`. Events are never rewritten. Fixture tests cover v1 (`events_v1.json`) and v2 (`events_v2.json`).
3. **HKDF tree.** HKDF-SHA-256 via libsodium, salt `"tabelion/v1/hkdf-salt"`:
   - from `master_key`: `db`, `device-wrap`, `verify`;
   - from each random `space_key`: `payload`, `object-wrap`;
   - from recovery entropy: `recovery`;
   - for any key: `kid` = first 16 bytes of HKDF(key, `"tabelion/v1/kid"`).

   Derived space keys share their generation's kid. The constants are frozen in `keys::constants` and pinned by `tests/fixtures/key_derivation_v1.json`. Any change fails CI with a pointer to NEVER-BREAK §2.
4. **`keys::legacy_v0`.** The SPEC-01 derivation is kept byte-for-byte: `crypto_kdf` with context `"tabelion"`, subkey ids 1 and 2, and a keyed-BLAKE2b kid. It is only ever returned as a `DecryptOnlyKey`, a type `Encrypted::seal` rejects, and it is reached only by `kid` routing. A legacy SQLCipher file is re-keyed on first open:
   1. `sqlcipher_export` to `<db>.rekey`;
   2. fsync it;
   3. refuse to continue if the legacy WAL still holds data;
   4. `rename` over the original;
   5. fsync the directory.

   A crash at any step leaves either the old file (the re-key is retried on next open) or the new one. A test injects crashes at three points.
5. **Member access.** Each space-key generation is wrapped per member public key with an X25519 sealed box. The sealed plaintext is `space_id || key`, binding the wrap to its space. Wraps are stored in the KeyStore. The member's `pubkey` goes in `MemberAdded`, and `wrapped_space_key` stays unused. Revoking a member rotates the space key: a new generation is wrapped for active members, the old one is retired, and the revoked member's wraps are deleted. Object keys under retired generations are re-wrapped lazily (`reencrypt_retired`). Events stay sealed under their original generation forever.

## Consequences
- Space payload keys are derived from `space_key`, not `master_key`, so a family/team member can read a space's log.
- v1 inline bodies cannot be shredded, because they sit under the master-derived legacy key. This affects SPEC-01 development data only.
- Erasure is only as strong as the backend's deletion of the wrapped object key. Flash wear-levelling or filesystem snapshots may keep old (SQLCipher-encrypted) pages. See SPEC-02-REPORT for follow-ups.
- Sync (v1.5) must carry KeyStore wraps as well as events.

## Migration path
The store schema goes 1 → 2 (adds `key_records`) and the event schema 1 → 2 by replay upcast. A legacy database is re-keyed on first open, and a legacy space gets a generation-1 space key on first open. No user data exists yet (v0.1 is unreleased).
