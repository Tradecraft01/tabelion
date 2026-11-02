# ADR 0010 — Agent forget goes through owner review (event schema v3)
Date: 2026-11-02 · Status: accepted (directed at SPEC-04 review) · Touches: NEVER-BREAK §1 (event schema), §3 (ledger codes, additive)

Context: in SPEC-04 an agent with a write grant could forget any memory in scope, immediately and irreversibly (crypto-shred). `remember` already goes through owner review; `forget` is the more destructive of the two.

Decision:
1. **New event kind `ForgetProposed { memory_id, proposed_by: AgentId }`.** The projection marks the memory `forget_proposed = {by, at}`; it stays readable. The owner approves with the existing `forget_memory` (`MemoryForgotten`); a proposal on a forgotten or already-pending memory is invalid.
2. **Door rule.** `forget` from an agent is direct only when the memory was created through the door by that same agent (`provenance.source = "door"`, `provenance.actor = agent id`) *and* one of the write grants it holds now was issued no later than the memory (`grant.issued_at <= memory.proposed_at`): "under its current grant". Anything else in scope becomes `ForgetProposed`, answered with `status: "forget_proposed"`. A repeated request while pending adds no event. Out-of-scope and absent memories still get the identical `not_in_scope` refusal.
3. **Schema v3.** `CURRENT_SCHEMA_VERSION = 3` with an identity replay step 2→3 (no v1/v2 payload changes; CLAUDE.md requires a bump for schema changes). Fixture test: `events_v2.json` replays under v3, its events stay v2, a `ForgetProposed` is appended as v3, and the mixed log replays.
4. **Ledger op 16 `ForgetProposed`** (append-only code; existing fixtures unchanged, code pinned by the fixture test).

Consequences:
- A build at schema v2 refuses a log containing v3 events (explicit `UnsupportedSchemaVersion`), as intended.
- There is no "reject" event: like a proposed memory, a forget proposal waits until the owner acts. A dismiss/reject event for both review queues belongs with the review UI.
- Snapshots written before v3 load (the new field defaults to none).

Migration path: replay; v1 and v2 logs need no rewrite.
