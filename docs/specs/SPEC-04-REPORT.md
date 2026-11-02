# SPEC-04 report — The Door

Status: approved and merged (`--no-ff`) with the review additions below. Workspace `cargo test` 203 passed / 0 failed / 12 ignored (the new ignored test writes to the real macOS Keychain and was run once by hand). `clippy -D warnings` and `fmt --check` are clean. No `unwrap`/`expect`/`panic!` outside tests.

## What shipped
- **`tabelion-door`**: MCP over stdio with rmcp 3.8 (the official SDK). The six `tabelion.v1` tools are listed verbatim from `docs/door/tools.v1.json`, now filled in. A unit test keeps the Rust argument types in step with it.
- **Identity**: `--agent <name>` plus `TABELION_AGENT_KEY`; `door.json` stores only the key's SHA-256. Unidentified clients can only call `request_grant`.
- **Policy**: live grant → op → label scope → limits (`rate_per_min`, plus `count`, which persists across restarts) → redaction (email, phone, IBAN, `redaction.flagged` policy strings; skipped when a covering grant has `pii`). Default deny: every refusal is a ledger entry with no data.
- **Context packs**: a deterministic template behind `PackBuilder`. Packs are cached per (space, grant label sets), invalidated by head, and precomputed at open and after door writes.
- **Ledger**: one signed entry per call (ADR-0009 table), written after the response by a writer task.
  - **Review obligation (a)**: entries, the head `{seq, hash}` and grant usage commit in one `KeyStore::kv_batch` transaction. On open, a deleted tail, a deleted head record, deleted entries, a forged head or an edited entry each fail (`Truncated` / `HeadMismatch` / `Invalid`).
  - **Review obligation (b)**: `ts` is clamped to the previous entry's; clamped entries carry `clock_adjusted`. Tested with a clock that runs backwards.
- **Conformance suite** `tests/conformance/` (README lists C1–C9), run through a real rmcp client.
- **`tabelion` CLI**: `init`, `agent add` (prints the client config), `grant`, `remember`, `ledger export`, `door`.

## Acceptance
- **Claude Desktop / Cursor**: config snippet in README. `tests/e2e.rs` spawns `tabelion door` and speaks newline JSON-RPC (protocol `2025-06-18`), as both apps do. It covers a scoped search, a refused label, a wrong key, and a ledger that verifies independently and contains no memory text. **I could not run the two apps here**, so please try the snippet once.
- **p95 < 100 ms, 50k memories** (release, `tests/perf_p95.rs`, 420 mixed calls): **10.9 ms overall**; search 9.2 ms, pack 11.5 ms (rebuilt after each `remember` in the loop), remember 0.4 ms. Criterion (`benches/door_calls.rs`): search 16–19 ms in the worst case (query matches all 50k), pack 0.07 ms, `log_action` 0.07 ms, refusal 0.04 ms.
- **Denied call → ledger entry, no data**: asserted for every refusal path, in-process, over MCP and end to end.

## Deviations and decisions (ADR-0009, accepted)
1. **`KeyStore::kv_batch`** added (atomic puts/deletes), and `SqliteStore: Clone` (shares the connection) so the writer can commit. `Store` is unchanged.
2. **Bare tool names**; the namespace is `serverInfo.name = "tabelion.v1"`, because dotted names break some clients.
3. **Conservative scope**: a memory is visible only if *all* its labels are granted. Requested labels are intersected with the grant, and unlabelled memories are never served.
4. **Refusals are tool results** (`isError`, `{error, reason}`), not JSON-RPC errors, so agents can read them; absent and out-of-scope objects get the same answer.
5. **`request_grant`** adds no event type. Approved requests become `GrantIssued`; otherwise they stay pending behind the `Approver` trait (the tray is a later spec). Unidentified requests always stay pending.
6. **"Same transaction boundary"** is read as: ledger batch, head and usage are atomic, and a failed write closes the door. The vault mutation itself commits before the response (write after respond), so a crash can lose that call's entry (SECURITY.md).
7. **Budget** is stored but not enforced. The pack does not depend on `task` (the cache is keyed per scope); `task` is hashed into the entry.

## Review additions (2026-11-02)
- **Keychain unlock.** `MacKeychainProvider` (behind `KeyProvider`) keeps the master key as a generic password: service `tabelion`, account = vault id (hex of the key-file verifier, stable across passphrase changes). `tabelion init` stores it; `tabelion keychain add|remove` manage it. The door unlocks Keychain first; `TABELION_PASSPHRASE` is the Linux/CI fallback and prints a warning (tested). The door never reads a passphrase from stdin (stdin is MCP). README and `agent add` no longer mention the passphrase. Checked by hand on this Mac: init → Keychain item → `remember` and `door` unlock with no passphrase → `keychain remove`. Tests use an in-memory backend and `TABELION_NO_KEYCHAIN=1`.
- **Agent forget review** (ADR-0010). New event `ForgetProposed`, schema v3 (identity replay step, v2-fixture test), ledger op 16. Direct forget only for the agent's own door-created memory under a grant issued no later than it; everything else returns `forget_proposed` and waits for `forget_memory` by the owner. Tests: own memory forgotten and shredded; owner's and another agent's memories proposed (still readable, idempotent, owner approval forgets); own memory from an earlier grant proposed after re-granting.
- **Docs.** SECURITY T1 lists existence hiding; NEVER-BREAK §5 and `tools.v1.json` state that the version is the server name and tool names are plain; ADR-0009 accepted.

## Open questions
- The agent key still sits in each client's config (it identifies the client, unlocks nothing; SECURITY.md). Move it to the Keychain too? That would make identity per-binary, not per-client.
- No reject/dismiss event for either review queue yet; it belongs with the review UI.
- Pack invalidation uses the space head, so any event rebuilds packs; a memory-only version counter would be finer.
