# SPEC-02 — Key hierarchy and envelope

Crate: `crates/tabelion-core` (module `keys`). Estimated: 4 days. Depends on: SPEC-01.

## Goal
Master → space → object key hierarchy, versioned envelope, member wrapping, recovery codes, rotation. Software backend only; keychain/Secure Enclave behind a trait.

## Scope
1. `master_key` from Argon2id(passphrase, salt; m=64MiB, t=3, p=1) OR provided by `KeyProvider` trait (impls: `SoftwareKeyProvider` now; `MacKeychainProvider` stub).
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
