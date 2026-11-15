# NEVER-BREAK

These are the load-bearing walls of Tabelion. They are versioned, backward-compatible forever, and changed only by an ADR with a migration path. Everything not listed here is allowed to be wrong and rewritten.

If a change touches one of these, stop and write an ADR first.

## 1. Event log is the source of truth
- Every mutation (memory, grant, space, member, policy, ledger) is an immutable event with `schema_version`.
- Current state is a projection. Migrations are replays, never in-place rewrites.
- Events are never deleted. "Forget" is an event that tombstones and, where required, crypto-shreds the payload key.

## 2. Key hierarchy
- `master_key` (Argon2id from passphrase, or OS keychain / passkey) → `space_key` per space → `object_key` per object.
- Member access = space_key wrapped for member's public key. Revocation = rotate + rewrap.
- Versioned envelope format: `{v, alg, kid, nonce, ct}`. New algorithms are added as new `alg`, old ciphertext stays readable.
- Recovery codes mandatory at setup. Optional company escrow (enterprise) — designed, not enabled by default.
- Plaintext never leaves the device except to an agent through the door, within a grant.

## 3. Ledger format
- Append-only. Each entry: `{seq, ts, actor, op, object_ids, content_hash, prev_hash, sig}`.
- Canonical serialization (deterministic CBOR or canonical JSON) fixed in v1; hash SHA-256; signature Ed25519.
- Verifier tool published with v1 and kept independent of the core.
- Ledger writes never block a door response (write-after-respond, durable within the same transaction boundary).

## 4. Spaces and multi-tenancy
- Every object belongs to a `space`. Personal = a space with one member.
- Roles and policies are data (events), never code paths.
- Family and Team are the same model with different defaults.

## 5. Door contract (MCP)
- Tool schemas versioned (`tabelion.v1.*`). Additive changes only; breaking changes = new version alongside the old.
- The version lives in the MCP server name (`serverInfo.name = "tabelion.v1"`); tool names are plain (`search_context`, …). A new version is a new server name served alongside, never renamed tools (ADR-0009).
- Conformance test suite in-repo; any client integration must pass it.
- Default deny. Grants carry: agent, labels, operations {read, write, act}, TTL, limits {rate, budget, count}.
- From the v0.1 tag on, whether an existing reason is returned as an error (`isError`) is part of the frozen contract, like the reason code itself (ADR-0025).
- Deprecation policy: 12 months notice minimum.

## 6. Store interface
- `Store` trait with two backends from day one: SQLite/SQLCipher (device) and Postgres (server). Both pass the same test suite.
- No backend-specific SQL in business logic.

## 7. Identity provider interface
- `IdentityProvider` trait. v1 ships passkeys/local. SSO/SCIM slot defined, not implemented.

## 8. Platform abstraction
- Keychain, Secure Enclave, on-device models behind traits. Core builds and passes tests on Linux with software backends.

## 9. Provenance and licence metadata
- Every memory carries `{source, actor, ts, derivation}`, plus the optional `origin_ref` (where in the source) and `supersedes` (the memory it replaces) since schema v5 (ADR-0013). Every space carries `licence` (default: `private`).
- Required for future export/licensing of knowledge packages; cheap now, impossible later.

## 10. Observability without content
- Metrics: sizes, latency, counts, errors. Never payloads, never labels' contents.

## 11. Performance budget
- Any local door call > 100 ms is a bug. Context packs are precomputed, not generated on request.

## 12. No vendor preference
- No code path treats any model vendor specially except import parsers and thin adapters.

## 13. Install and first run
- Nothing in the product (app, CLI, daemon, door, installers), the tests or the acceptance scripts ever triggers an administrator-password prompt or calls `sfltool` (ADR-0027). What would need elevation is done another way or not at all; the app says where to look instead.
