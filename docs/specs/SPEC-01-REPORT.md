# SPEC-01 report — Vault core

Status: done, review changes applied. `cargo test` 71 passed / 0 failed / 7 ignored (6 Postgres suite cases + fixture generator). `clippy -D warnings` and `fmt --check` clean. No `unwrap()` outside tests.

## What shipped (`crates/tabelion-core`)
- **Event log**: `Event { seq, ts, kind, payload: Encrypted, schema_version }`, 9 v1 `EventKind`s, `seq` gap-free per space. The SQLite `events` table rejects UPDATE/DELETE with triggers.
- **Envelope**: `{v, alg, kid, nonce, ct}` as frozen in NEVER-BREAK §2. alg 0x01 is XChaCha20-Poly1305 via `libsodium-rs` (jedisct1). Unknown `v`/`alg` returns an explicit error. The AEAD associated data binds each payload to (space, seq, ts, schema_version, kind).
- **Projections**: `Space`, `Member`, `Memory`, `Grant` in `SpaceState`. `apply` validates before mutating, so a rejected command appends nothing. `rebuild()` replays every log from seq 1. A proptest (48 cases) checks live == rebuilt == snapshot+tail, for both state and search index.
- **Store trait** (async per ADR-0005): append, read_from, head, spaces, snapshot save/load, index apply/reset/seq, search. `SqliteStore` uses SQLCipher 4 (AES-256, raw 32-byte key) with FTS5 and runs on tokio's blocking pool. `PostgresStore` compiles and returns `Unimplemented`; it runs the same suite under `#[ignore]`. Per ADR-0004, it refuses plaintext search and index upserts with `Unsupported` unless `KeyCustody::HoldsSpaceKey`.
- `init()` creates a personal space with one owner. `Licence::Private` is the default. Memories carry labels, provenance and confidence.
- **Markdown export**: one `<id>.md` per memory, with YAML front matter (ids, labels, provenance) and file mode 0600.
- **Performance**: rebuilding 10k events takes 126 ms in release and 453 ms in debug on M-series (budget is 2 s). The async conversion left this unchanged.
- **Schema fixture**: the frozen `tests/fixtures/events_v1.json` loads with the current build and replays through a simulated v1→v2 `Migrations` step. A missing step returns an explicit error.

## Deviations and conservative readings
1. **NEVER-BREAK items created, not changed.** This spec creates the first versions of the event schema, Store trait and space model, and implements the envelope exactly as written. Nothing that existed before was modified. Treat this PR as freezing them and review it with that in mind.
2. **Event has no `space_id` field** (the spec doesn't list one). The space is a store partition key, and the AEAD associated data binds payloads to it. This is now documented as an invariant in ARCHITECTURE §2.
3. **Key use.** The supplied 32-byte key is split with libsodium `crypto_kdf` into a SQLCipher key and a payload key, so one key never feeds two ciphers. `kid` is a keyed BLAKE2b of a domain string.
4. **Search** covers accepted memories only. A result must carry *all* requested labels and match *all* query terms. User text is quoted, so it can never be parsed as FTS syntax.
5. **Export** writes accepted memories only. Proposed and forgotten memories are never exported.
6. **Grant validation**: labels must be non-empty, at least one op must be set, ttl must be > 0, and the issuer must be an active owner or admin. Personal spaces allow exactly one member, the first member must be an owner, and the last owner can't be revoked. Label charset is `[a-z0-9][a-z0-9-_:./]{0,63}`.
7. **Unspecified shapes I chose:** `PolicySet = {name, value: JSON}`. `Licence` has only `Private` and is `#[non_exhaustive]`. `MemberAdded` has optional `pubkey` and `wrapped_space_key` for SPEC-02 to fill. `AgentId` is opaque, because the agent registry belongs to the door.

## Review changes (2026-11-02)
- ADR-0005: `Store` is async (RPITIT `+ Send`), and `Vault` is async. Adds a `tokio` (`rt`) dependency.
- ADR-0004: server-side stores never receive plaintext search text. Recorded in ARCHITECTURE §7.
- ARCHITECTURE §2: added the invariant that events carry no `space_id`.
- SPEC-02 amended. (a) Forget must crypto-shred the per-object key, with a test that proves the content is unrecoverable. (b) Db and payload keys come from HKDF with distinct info strings, and the v1 fixture must keep opening through a decrypt-only legacy derivation routed by `kid` (HKDF cannot reproduce the SPEC-01 `crypto_kdf` bytes).

## Open questions
- **Forget does not crypto-shred yet.** The tombstone removes content from projections and the index. The original ciphertext stays in the log under the single payload key. Resolution is specified in SPEC-02 (a).
- **Timestamps** are wall-clock and not monotonic. Do we need a `Clock` trait, or monotonic `ts` per space?
- **Build cost:** SQLCipher uses vendored OpenSSL, which makes the first build slow. Should we link the system OpenSSL instead?
