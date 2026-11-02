# SPEC-04 — The Door: local MCP server, grants, limits, default deny

Crate: `crates/tabelion-door`. Estimated: 1 week. Depends on: SPEC-01..03.

## Scope
1. MCP server over stdio using the official Rust SDK; tool namespace `tabelion.v1`.
2. Tools: `search_context`, `get_context_pack`, `remember`, `forget`, `log_action`, `request_grant` (schemas in `docs/door/tools.v1.json`, source of truth).
3. Agent identity: per-client config entry → `agent_id` + key. Unknown agent → only `request_grant` is callable.
4. Policy engine: resolve grants for agent; filter memories by labels ∩ grant.labels; ops check; limits (rate per minute, count per TTL, budget placeholder). Default deny; every denial logged.
5. Redaction pass: configurable regex set (emails, phones, IBAN, user-flagged strings) applied to outgoing text unless grant includes label `pii`.
6. `get_context_pack`: returns cached pack for (space, labels); cache invalidated on memory change; v1 pack builder = deterministic template (no LLM) so tests are stable; LLM curation behind `PackBuilder` trait (SPEC-07).
7. Every tool call → ledger entry (write after respond, same txn boundary).
8. Conformance suite: `tests/conformance/` runnable against any client; documents expected behaviours.

## Acceptance
- Works in Claude Desktop and Cursor via config snippet in README.
- p95 local call < 100 ms with 50k memories (criterion benchmark).
- Denied call produces ledger entry and no data.
