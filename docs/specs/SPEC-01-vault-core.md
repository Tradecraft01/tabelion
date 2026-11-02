# SPEC-01 — Vault core: event log, Store trait, SQLCipher backend, spaces

Crate: `crates/tabelion-core`. Estimated: 1 week. Depends on: nothing.

## Goal
An embeddable library that persists an encrypted, append-only event log and projects it into current state (spaces, members, memories, grants), with a `Store` trait implemented for SQLCipher and stubbed for Postgres.

## Scope
1. `Event { seq: u64, ts: i64, kind: EventKind, payload: Encrypted, schema_version: u16 }` — append-only; `seq` monotonic per space.
2. `EventKind` v1: SpaceCreated, MemberAdded, MemberRevoked, MemoryProposed, MemoryAccepted, MemoryForgotten, GrantIssued, GrantRevoked, PolicySet.
3. Projections (read models): `Space`, `Member`, `Memory`, `Grant`. Rebuildable from scratch by replay; `rebuild()` must produce identical state (property test).
4. `Store` trait: `append(events) -> seq`, `read_from(space, seq)`, `snapshot/restore` for projections, `search(labels, text)` (FTS5 in SQLite). Two impls: `SqliteStore` (SQLCipher, AES-256) and `PostgresStore` (compiles, returns `Unimplemented`, same tests marked `#[ignore]`).
5. Personal space created on `init()`; one owner member.
6. Memory has `labels: Vec<Label>`, `provenance { source, actor, ts, derivation }`, `confidence`. Space has `licence: Licence::Private` default.
7. Markdown export of a space: one file per memory, front-matter with ids/labels/provenance.

## Out of scope
Crypto key hierarchy beyond "a 32-byte key is supplied" (SPEC-02). Door. Ledger. Vectors (SPEC-05).

## Acceptance tests
- Append 10k events, rebuild projections, compare equal; rebuild < 2 s on M-series.
- Store tests pass for SQLite; Postgres suite exists and is ignored.
- Schema fixture: an event file written with `schema_version=1` loads in a test that simulates a `schema_version=2` migration (replay path exercised).
- No `unwrap()` outside tests; clippy clean.

## Deliverable
Crate compiles, `cargo test` green, `SPEC-01-REPORT.md`.
