# SPEC-01 report — Vault core

Status: done. `cargo test` 68 passed / 0 failed / 7 ignored (6 Postgres suite cases + fixture generator). `clippy -D warnings` and `fmt --check` clean. No `unwrap()` outside tests.

## What shipped (`crates/tabelion-core`)
- **Event log**: `Event { seq, ts, kind, payload: Encrypted, schema_version }`, 9 v1 `EventKind`s, `seq` gap-free per space. The SQLite `events` table rejects UPDATE/DELETE with triggers.
- **Envelope**: `{v, alg, kid, nonce, ct}` as frozen in NEVER-BREAK §2. alg 0x01 is XChaCha20-Poly1305 via `libsodium-rs` (jedisct1). Unknown `v`/`alg` returns an explicit error. The AEAD associated data binds each payload to (space, seq, ts, schema_version, kind).
- **Projections**: `Space`, `Member`, `Memory`, `Grant` in `SpaceState`. `apply` validates before mutating, so a rejected command appends nothing. `rebuild()` replays every log from seq 1. A proptest (48 cases) checks live == rebuilt == snapshot+tail, for both state and search index.
- **Store trait**: append, read_from, head, spaces, snapshot save/load, index apply/reset/seq, search. `SqliteStore` uses SQLCipher 4 (AES-256, raw 32-byte key) with FTS5. `PostgresStore` compiles and returns `Unimplemented`; it runs the same suite under `#[ignore]`.
- `init()` creates a personal space with one owner. `Licence::Private` is the default. Memories carry labels, provenance and confidence.
- **Markdown export**: one `<id>.md` per memory, with YAML front matter (ids, labels, provenance) and file mode 0600.
- **Performance**: rebuilding 10k events takes 126 ms in release and 450 ms in debug on M-series (budget is 2 s).
- **Schema fixture**: the frozen `tests/fixtures/events_v1.json` loads with the current build and replays through a simulated v1→v2 `Migrations` step. A missing step returns an explicit error.

## Deviations and conservative readings
1. **NEVER-BREAK items created, not changed.** This spec creates the first versions of the event schema, Store trait and space model, and implements the envelope exactly as written. Nothing that existed before was modified. Treat this PR as freezing them and review it with that in mind.
2. **Event has no `space_id` field** (the spec doesn't list one). The space is a store partition key, and the AEAD associated data binds payloads to it.
3. **Key use.** The supplied 32-byte key is split with libsodium `crypto_kdf` into a SQLCipher key and a payload key, so one key never feeds two ciphers. `kid` is a keyed BLAKE2b of a domain string.
4. **Search** covers accepted memories only. A result must carry *all* requested labels and match *all* query terms. User text is quoted, so it can never be parsed as FTS syntax.
5. **Export** writes accepted memories only. Proposed and forgotten memories are never exported.
6. **Grant validation**: labels must be non-empty, at least one op must be set, ttl must be > 0, and the issuer must be an active owner or admin. Personal spaces allow exactly one member, the first member must be an owner, and the last owner can't be revoked. Label charset is `[a-z0-9][a-z0-9-_:./]{0,63}`.
7. **Unspecified shapes I chose:** `PolicySet = {name, value: JSON}`. `Licence` has only `Private` and is `#[non_exhaustive]`. `MemberAdded` has optional `pubkey` and `wrapped_space_key` for SPEC-02 to fill. `AgentId` is opaque, because the agent registry belongs to the door.

## Open questions
- **Forget does not crypto-shred yet.** The tombstone removes content from projections and the index (FTS5 secure-delete, `PRAGMA secure_delete`). The original `MemoryProposed` ciphertext stays in the log under the single payload key. Real shredding needs SPEC-02 per-object keys. Should SPEC-02 be required before any user data exists?
- **Search index plaintext crosses the `Store` trait.** That is fine inside SQLCipher on the device. The Postgres server must never receive it, so server-side search needs a decision: none, a blind index, or client-side only.
- **`Store` is synchronous.** A real Postgres backend will probably want async, either through a blocking adapter or by changing the trait. The trait is NEVER-BREAK §6, so changing it needs an ADR.
- **Timestamps** are wall-clock and not monotonic. Do we need a `Clock` trait, or monotonic `ts` per space?
- **Build cost:** SQLCipher uses vendored OpenSSL, which makes the first build slow. Should we link the system OpenSSL instead?
