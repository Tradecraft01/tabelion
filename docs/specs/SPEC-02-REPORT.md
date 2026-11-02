# SPEC-02 report — Key hierarchy and envelope

Status: implemented on `spec-02-keys`, **awaiting review, not merged**. `cargo test` 111 passed / 0 failed / 8 ignored (6 Postgres suite cases + 2 frozen-fixture generators). `clippy -D warnings` and `fmt --check` are clean. No `unwrap`/`expect`/`panic!` outside tests.

## What shipped (`tabelion-core::keys`, vault, store)
- **Master key.** Argon2id (libsodium; m=64 MiB, t=3, p=1, pinned by tests) or a `KeyProvider`. `SoftwareKeyProvider` is implemented; `MacKeychainProvider` is a stub that returns `Unavailable`. The sidecar `KeyFile` holds the salt, a verifier (so a wrong passphrase gives an explicit error) and master_key wrapped under the recovery code.
- **Recovery code.** 12 words: the BIP39 English list (SHA-256 pinned) with its checksum, and the reference test vectors pass. `Vault::init` takes a `Setup`, which always carries a code, so a recovery code can't be skipped. A test restores master_key from the code and key file alone.
- **Hierarchy.**
  - space_key is random per generation, wrapped per member with an X25519 sealed box.
  - object_key is random per memory, wrapped by the space's object-wrap key.
  - HKDF-SHA-256 tree with frozen info strings, checked against RFC 5869.
  - Ed25519 device signing key generated at init (`Vault::signer()`).
  - All key types zeroize on drop.
- **Envelope.** Unchanged format. Decryption is routed by `kid` through `KeyResolver`/`KeyRing`. Unknown `alg` or `v` gives an explicit error.
- **Rotation.** `rotate_space_key`: a new generation is wrapped for active members, the old one retired, revoked members' wraps deleted. `revoke_member` always rotates. `reencrypt_retired` re-wraps object keys lazily.
- **Review item (a), forget crypto-shreds.** Content and labels are sealed under the object key, and `forget` deletes that key, re-snapshots the space and purges. The test holds the store file, the full log, the snapshot and the space keys:
  - the body cannot be decrypted;
  - the marker is absent from every file and from every table read *with* the database key (a pre-forget check proves that scan would have found it);
  - an interrupted forget is completed on the next open.
- **Review item (b), HKDF and the v1 fixture.**
  - The db and payload keys come from HKDF.
  - `keys::legacy_v0` keeps the SPEC-01 derivation as decrypt-only. Its kid matches the one stored in `events_v1.json`.
  - The fixture opens, replays, and new events carry the HKDF kid.
- **Your item 1, atomic re-key.** Re-keying uses export, fsync, then rename. A test injects crashes mid-export, before the rename, and after the rename; each time the file reopens with every event, key record and index row intact, and the append-only triggers still enforced.
- **Your item 2, frozen constants.** `keys::constants` is pinned by `key_derivation_v1.json`, with known answers for every info string, the kid, the Argon2id verifier and the legacy kid. A mutation test confirmed CI fails with the NEVER-BREAK §2 message.
- **Performance.** 10k-event rebuild takes 164 ms in release and 590 ms in debug (budget 2 s).

## Deviations — please review (ADR-0006, status *proposed*)
1. **Event schema v2** (NEVER-BREAK §1). (a) can't be met while content sits in the event payload, so `MemoryProposed` now carries `body: {sealed | inline}`. v1 events are upcast on replay, and both v1 and v2 fixtures are frozen.
2. **New `KeyStore` trait** beside `Store`; the `Store` trait itself is unchanged. Store schema 1 → 2 adds a `key_records` table. `MemberAdded.wrapped_space_key` is left unused because wraps live in the KeyStore, and `pubkey` is now filled in.
3. **Payload keys come from `space_key`, not master.** This lets family/team members read a space. The db key comes from master.
4. **Labels are sealed and shredded with the content.** Provenance, type and confidence stay in the payload, which keeps the §9 metadata on the tombstone.
5. **`Vault::create_space(Family|Team)` added.** It's needed to test revocation end to end.
6. **Conservative choices:**
   - New members get only the *current* space key, not history.
   - The key file accepts only the exact pinned Argon2 parameters.
   - The recovery key-encryption key uses HKDF over 128-bit entropy, with no stretching.

## Open questions
- **Erasure strength.** Deleting the wrapped object key relies on SQLite secure-delete and a WAL checkpoint. SSD wear-levelling, filesystem snapshots or backups may keep old SQLCipher-encrypted pages, and someone holding those plus master_key could recover a shredded key. A stronger design would wrap object keys under per-epoch keys that are themselves destroyed. Is this needed for v0.1?
- **Passphrase change.** The spec defines master = Argon2id(passphrase), so changing the passphrase means re-keying everything. A random master wrapped by a passphrase key would avoid that, but needs a spec change.
- **History for new members.** Should a new family member get retired generations, i.e. be able to read history?
- **Legacy data.** v1 inline bodies, and the old file blocks left behind after a re-key, can't be shredded. This is development data only.
- **Sync (v1.5)** must carry KeyStore wraps as well as events.
