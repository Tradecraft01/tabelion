# SPEC-02 report — Key hierarchy and envelope

Status: approved and merged (`--no-ff`) with the review additions below. `cargo test` 118 passed / 0 failed / 9 ignored (6 Postgres suite cases + 3 frozen-fixture generators). `clippy -D warnings` and `fmt --check` are clean. No `unwrap`/`expect`/`panic!` outside tests.

## What shipped (`tabelion-core::keys`, vault, store)
- **Master key.** Random 32 bytes, wrapped by KEK = Argon2id(passphrase) (libsodium; m=64 MiB, t=3, p=1, pinned by tests; ADR-0007), or supplied by a `KeyProvider`. `SoftwareKeyProvider` is implemented; `MacKeychainProvider` is a stub that returns `Unavailable`. The sidecar `KeyFile` (v2) holds the salt, a verifier, the passphrase wrap and the recovery wrap of the same master_key. `change_passphrase` and `reset_passphrase` (via the recovery code) rewrap only the passphrase blob.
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

## Deviations (ADR-0006, accepted)
1. **Event schema v2** (NEVER-BREAK §1). (a) can't be met while content sits in the event payload, so `MemoryProposed` now carries `body: {sealed | inline}`. v1 events are upcast on replay, and both v1 and v2 fixtures are frozen.
2. **New `KeyStore` trait** beside `Store`; the `Store` trait itself is unchanged. Store schema 1 → 2 adds a `key_records` table. `MemberAdded.wrapped_space_key` is left unused because wraps live in the KeyStore, and `pubkey` is now filled in.
3. **Payload keys come from `space_key`, not master.** This lets family/team members read a space. The db key comes from master.
4. **Labels are sealed and shredded with the content.** Provenance, type and confidence stay in the payload, which keeps the §9 metadata on the tombstone.
5. **`Vault::create_space(Family|Team)` added.** It's needed to test revocation end to end.
6. **Conservative choices:**
   - New members get only the *current* space key, not history.
   - The key file accepts only the exact pinned Argon2 parameters.
   - The recovery key-encryption key uses HKDF over 128-bit entropy, with no stretching.

## Review additions (2026-11-02)
- **ADR-0007:** random master_key under a passphrase KEK. A test changes the passphrase on a real vault and checks:
  - all memories, search results and the signing key are readable with the new passphrase;
  - the old passphrase is rejected;
  - the database file is byte-identical, so nothing was re-encrypted;
  - the setup recovery code still works.

  A v1 key-file sample (`key_file_v1.json`), written by the pre-ADR-0007 code, still unlocks and upgrades to v2 on its first passphrase change, keeping its master_key. `key_file_v2.json` is frozen as well. `key_derivation_v1.json` is unchanged and still passes.
- **Docs:**
  - ADR-0006 is accepted.
  - SPEC-02 and ARCHITECTURE §3 now say payload keys derive from the space key.
  - SECURITY.md has a new "Known limitations (v0.1)" section: forget vs. disk remnants and backups, retained old key files, and legacy data.
  - ROADMAP v0.2 gains key epochs and `share_history` (default: new members see no history).

## Open questions
- Key epochs (v0.2) close the disk-remnant gap for forget. Until then, the limitation is documented in SECURITY.md.
- Sync (v1.5) must carry KeyStore wraps as well as events.
