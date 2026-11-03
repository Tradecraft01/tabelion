# ADR 0013 — Structured provenance, rejections, relabel lineage (event schema v5)
Date: 2026-11-03 · Status: accepted (directed at SPEC-05 review) · Touches: NEVER-BREAK §1 (event schema), §2 (new HKDF info string), §3 (ledger op codes 18, 19, additive), §9 (provenance fields)

## Context
SPEC-05 encoded an import's conversation id in `provenance.source` (`import:chatgpt:<id>`). It implemented reject as a forget, so a rejected sentence came back on re-import. It implemented accept-with-other-labels as forget + copy, with nothing linking the two. At review these were changed: provenance gets structured fields, rejection becomes its own event remembered by a keyed fingerprint, and a relabel records its lineage.

## Decision
1. **Provenance** is `{source, actor, ts, derivation, origin_ref?, supersedes?}`. `origin_ref` says where in the source a memory came from (an import's conversation id, `memory` for ChatGPT's memory section). `supersedes` names the memory a relabelled copy replaces. Both are optional and omitted when absent, so v4 payloads encode unchanged. Imports now write `source: import:<vendor>`.
2. **`MemoryForgotten.reason?`**: `relabel` (more values only with a schema bump). The old memory of a relabel is forgotten with `reason: relabel`, and the accepted copy carries `supersedes: <old id>`.
3. **New kind `MemoryRejected { memory_id }`.** Only a *proposed* memory can be rejected. Projection status `rejected` counts as gone, like `forgotten` (`MemoryStatus::is_gone`). In one transaction (`AtomicStore`), the event is appended, the object key deleted (crypto-shred) and a fingerprint stored.
4. **Rejection fingerprint**: `HMAC-SHA-256(K_reject, normalize(text))`, with `K_reject = HKDF(space_key, "tabelion/v1/reject-hash")` per space-key generation. It lives in the KeyStore namespace `rejected` as `{space}/{kid}/{hex}`, value empty: no text, and the fingerprints mean nothing without the space key. Import skips a candidate whose fingerprint matches under any generation the device holds. `tabelion review clear-rejected` deletes them all (ledger op 19 `RejectionsCleared`); a rejection is ledger op 18 `MemoryRejected`. The new info string sits beside the frozen v1 set and is pinned by a known-answer test cross-checked with Python's `hmac`/`hashlib`.
5. **Schema v5**: `CURRENT_SCHEMA_VERSION = 5`, with replay step `upcast_v4_to_v5`, which splits a v4 `import:<vendor>:<ref>` source into `source` + `origin_ref` (idempotent; other payloads unchanged). Snapshots written before v5 get the same split when loaded.
6. **Fixtures** are frozen at the commit of each bump: `events_v4.json` (written by the v4 code before this change), `events_v5.json` (this commit), and `events_v3.json` (generated retroactively at 9ac88de, the last v3 build). CLAUDE.md now requires a fixture frozen at the same commit for every schema bump.

## Consequences
- A build at v4 refuses v5 logs (`UnsupportedSchemaVersion`), as intended.
- `clear-rejected` is all-or-nothing: fingerprints carry no text, so there is nothing to list or pick from.
- A device that lacks an old space-key generation (e.g. a member added later without history, ADR-0006) can't match fingerprints made under it.

## Migration path
Replay. v1–v4 logs need no rewrite. v4 import memories read with structured provenance through the upcast, or through the snapshot split.
