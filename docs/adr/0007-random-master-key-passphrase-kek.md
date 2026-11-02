# ADR 0007 — Random master key wrapped by a passphrase KEK
Date: 2026-11-02 · Status: accepted · Touches: NEVER-BREAK §2 (key hierarchy, recovery)

Context: SPEC-02 derived master_key directly as Argon2id(passphrase). Every key below it depends on master_key: the db key, the device wrap, and through the device identity every space key. So changing the passphrase changed master_key and would have meant re-keying the database and every wrapped secret.

Decision:
- master_key is 32 random bytes (or comes from a `KeyProvider`).
- Key file v2 seals master_key under KEK = Argon2id(passphrase, salt) with the same pinned parameters (m=64 MiB, t=3, p=1), using AD `"tabelion.passphrase-wrap.v2"`.
- The recovery code wraps the same master_key, unchanged from SPEC-02.
- `change_passphrase(old, new, key_file)` unlocks with the old passphrase and writes a new key file. Only the passphrase blob changes (fresh salt, new wrap). The verifier, the recovery blob, master_key and all data stay the same.
- `reset_passphrase(code, new, key_file)` does the same after a forgotten passphrase, using the recovery code.
- A wrong passphrase fails AEAD authentication of the wrap and reports `WrongPassphrase`.

Consequences:
- A passphrase change is O(1) and never touches the database. A test checks the database file is byte-identical.
- A retained copy of the *old* key file still opens with the old passphrase. This is documented in SECURITY.md (known limitations).
- The key file is now essential: losing both it and the recovery code loses the vault. That was already true for the salt.

Migration path:
- Key file v1 (`v: 1`, no `passphrase_wrap`) is frozen and still unlocks (master = Argon2id(passphrase)) through `MasterKey::from_passphrase`. Its first `change_passphrase` upgrades it to v2 and keeps its master_key, so no data changes.
- Fixtures `key_file_v1.json` (written by the SPEC-02 code) and `key_file_v2.json` are frozen. `key_derivation_v1.json` is unchanged and still valid: its Argon2id known answer is the v1 derivation, which still exists.
