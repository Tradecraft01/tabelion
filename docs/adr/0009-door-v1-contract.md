# ADR 0009 — Door v1 contract and enforcement
Date: 2026-11-02 · Status: accepted (2026-11-02) · Touches: NEVER-BREAK §3, §5

Context: NEVER-BREAK §5 freezes the door contract once published, but `docs/door/tools.v1.json` was an empty placeholder "filled in SPEC-04". SPEC-04 also leaves open how scope, identity, refusals and the ledger mapping work. These are recorded here because they become part of what clients rely on.

Decision:
1. **Contract file.** `docs/door/tools.v1.json` holds the six tools with JSON-Schema inputs (`additionalProperties: false`) and the op class each needs. The door embeds it and lists it verbatim; a unit test keeps the Rust argument types in step (required set, unknown fields). Output shapes are documented in `tests/conformance/README.md`; `outputSchema` can be added later (additive).
2. **Names.** MCP tool names are the bare names (`search_context`, …); the namespace is the server identity `serverInfo.name = "tabelion.v1"`. Dotted names are not accepted by several clients' tool-name rules. A future `tabelion.v2` is served as a separate server identity alongside v1.
3. **Identity.** Each client is launched with `--agent <name>` and `TABELION_AGENT_KEY`; `door.json` stores `SHA-256(key)` only (constant-time compare). Anything else is *unidentified*: every tool except `request_grant` is refused with `unknown_agent`.
4. **Scope rule (conservative).** A memory is visible through a grant only if it has ≥1 label and *all* its labels are in that grant. Requested labels are intersected with the applicable grants (`labels ∩ grant.labels`); if nothing remains the call is refused. Unlabelled memories are never served. `remember` labels must all fit one write grant.
5. **Refusals.** A tool result with `isError: true` and exactly `{"error", "reason"}`, never data and never a JSON-RPC error. Stable reasons: `unknown_agent, no_grant, op_not_granted, label_not_granted, not_in_scope, rate_limited, count_exhausted, invalid_arguments, unknown_tool, internal_error, ledger_unavailable`. `not_in_scope` is identical for absent and out-of-scope objects. *(Amended, additive: ADR-0012 adds `daemon_restarted`; ADR-0014 adds `locked`; ADR-0017 adds `grant_expired` and an optional fixed `hint`; ADR-0019 adds `owner_away`, `owner_denied`, `unknown_label` (whose hint lists the canonical vocabulary) and blocking approval; ADR-0023 adds `save_refused`, with one fixed hint per cause.)*
6. **Limits.** Per grant: `rate_per_min` (sliding minute, in memory) and `count` (persisted with the ledger batch, survives restarts). An exhausted grant stops contributing; with none left the call is refused. `budget` is stored, not enforced (placeholder).
7. **Redaction.** Emails, phone numbers, IBANs and the strings in the encrypted space policy `redaction.flagged` are replaced unless a grant covering that memory carries the label `pii`.
8. **Ledger mapping.** One entry per call, actor `Agent(agent_id)` (unidentified: zero id):
   | tool | op | object_ids | content_hash |
   |---|---|---|---|
   | search_context | ContextSearched | ids served | SHA-256(response body) |
   | get_context_pack | ContextPackServed | ids in the rendered pack | SHA-256({task, pack}) |
   | remember | MemoryProposed (+ MemoryAccepted by System if auto-accepted) | [new id] | SHA-256(content) |
   | forget | MemoryForgotten (own memory) or ForgetProposed (op 16, review; ADR-0010) | [id] | SHA-256(id) |
   | log_action | ActionLogged | ids declared | SHA-256({description, external_ref}) |
   | request_grant | GrantRequested (+ GrantIssued by the owner when approved) | [request id] (+ grant id) | SHA-256(request) |
   | any refusal | AccessDenied | ids the call named | SHA-256("tabelion.v1/refused/{tool}/{reason}") |
9. **Persistence.** Entries live in the KeyStore namespace `ledger` (`entry/<space>/<seq:020>`, `head/<space>`, `usage/<grant>`), so they are inside the SQLCipher file. The `KeyStore` trait gains `kv_batch` (atomic puts/deletes) so entries, head and usage commit in one transaction. The `Store` trait is unchanged.
10. **Write after respond.** Handlers enqueue (seq assigned at enqueue, in call order) and return; a writer task signs batches in parallel and commits them. A failed write closes the door (`ledger_unavailable`) rather than serve unrecorded calls.
11. **Grant requests** do not add an event type: an approved request becomes the existing `GrantIssued` event; pending ones wait in the door for the owner (the tray UI is a later spec), behind the `Approver` trait.

Consequences:
- A crash after a response is sent but before its batch commits loses that entry (the window is one writer batch, typically < 1 ms). NEVER-BREAK §3's "write after respond" makes this inherent; it is listed in SECURITY.md.
- The subset scope rule can surprise owners who label a memory `{food, health}` and grant `{food}`; the review UI should show what each grant exposes.

Migration path: none; first version of the contract. Changes are additive within v1 or a new `tabelion.v2` server alongside.
