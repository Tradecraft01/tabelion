# SPEC-02 — Key hierarchy and envelope

Crate: `crates/tabelion-core` (module `keys`). Estimated: 4 days. Depends on: SPEC-01.

## Goal
Master → space → object key hierarchy, versioned envelope, member wrapping, recovery codes, rotation. Software backend only; keychain/Secure Enclave behind a trait.

## Scope
1. `master_key`: 32 random bytes, wrapped by a KEK = Argon2id(passphrase, salt; m=64MiB, t=3, p=1) (ADR-0007), OR provided by a `KeyProvider` trait (impls: `SoftwareKeyProvider` now; `MacKeychainProvider` stub). `change_passphrase()` rewraps only the master-key blob.
2. `space_key` (32 B) per space; wrapped per member with X25519 sealed box to member pubkey. `object_key` per object, wrapped by space_key.
3. Envelope `{ v: u8, alg: u8, kid: [u8;16], nonce, ct }`; v1 alg 0x01 = XChaCha20-Poly1305. Decrypt must accept any known alg; encrypt uses current default.
4. Recovery: 12-word BIP39-style code at init that wraps master_key; test restore from code alone.
5. Rotation: `rotate_space_key(space)` issues a new key, rewraps for all active members, marks old kid as retired; old objects decrypt until lazily re-encrypted.
6. Device signing key (Ed25519) generated at init; pubkey exportable (used by SPEC-03).
7. Zeroize all key material on drop.

## Acceptance tests
- Round-trip encrypt/decrypt; tamper → error. Decrypt of envelope with unknown alg → explicit error, not panic.
- Member revoked cannot unwrap new space_key after rotation; can still not read new objects.
- Restore from recovery code reproduces master_key.
- Argon2id parameters pinned by test.

## Additions from SPEC-01 review (2026-11-02)
These are binding requirements for this spec.

**(a) `forget` destroys the per-object key.**
- `MemoryForgotten` must destroy the memory's `object_key` (crypto-shred, NEVER-BREAK §1). The ciphertext of the original `MemoryProposed` payload stays in the log, but nothing can open it any more.
- That means the memory's content must be sealed under its `object_key`, not under a space-wide payload key. The wrapped `object_key` must live somewhere that can be erased, not in an immutable event. Shredding must also cover snapshots that captured the content (re-snapshot, and securely delete the old one).
- Acceptance test: propose and accept a memory, forget it, then — with the store file, the full event log, all snapshots and the space key in hand — show that the content payload cannot be recovered. Decryption fails, and the plaintext marker is absent from every byte on disk.

**(b) Database and payload keys come from the hierarchy via HKDF.**
- Derive the keys with HKDF-SHA-256 (libsodium `crypto_kdf_hkdf_sha256`), using distinct info strings:
  - the SQLCipher db key from `master_key` (`"tabelion/v1/db"`);
  - event and snapshot payload keys from each `space_key` generation (`"tabelion/v1/payload"`), so every member holding the space key can read the space's log.
- The info strings are frozen in `keys::constants` (ADR-0006).
- `crates/tabelion-core/tests/fixtures/events_v1.json` must still open. Note: SPEC-01 sealed that fixture with keys derived by libsodium `crypto_kdf` (BLAKE2b, context `"tabelion"`, subkey ids 1 = db and 2 = payload) from the 32-byte key. HKDF cannot reproduce those bytes. Meet this requirement the way new `alg` ids are handled: envelopes are routed by `kid`, and the SPEC-01 derivation is kept as a decrypt-only legacy derivation for its `kid`. It is never used to seal new data. Existing SQLCipher files keyed with the legacy db key are migrated with `PRAGMA rekey` on first open.
- Do not regenerate the fixture.
- Acceptance test: the fixture opens and replays through the new key code, and newly sealed events carry the HKDF-derived `kid`.
