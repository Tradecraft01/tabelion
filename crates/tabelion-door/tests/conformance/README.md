# Door conformance suite (`tabelion.v1`)

NEVER-BREAK §5: any client integration must pass this. Each case below is a protocol-level
expectation; `main.rs` checks them through a real MCP client (rmcp) over an in-memory transport.
To check another client, replay the same calls through it against `tabelion door` and compare.

| # | Behaviour | Expected |
|---|-----------|----------|
| C1 | `initialize` | `serverInfo.name = "tabelion.v1"`, `capabilities.tools` present, instructions mention default deny |
| C2 | `tools/list` | exactly the tools of `docs/door/tools.v1.json`, same names and `inputSchema` |
| C3 | Unidentified client calls any tool but `request_grant` | `isError: true`, `structuredContent = {"error":"access_denied","reason":"unknown_agent","hint":<REQUEST_HINT>}`, no data |
| C4 | Unidentified client calls `request_grant` | `isError: false`, `status: "pending"` |
| C5 | Identified agent without a grant | `access_denied` / `no_grant` + `hint`; never a protocol error |
| C6 | Agent with a read grant calls `search_context` | `isError: false`; `structuredContent.results[*]` carry `memory_id, content, labels, memory_type, confidence, provenance, accepted_at`; every result's labels ⊆ the grant's labels; the text content is the same JSON |
| C7 | Arguments violating the schema (missing required, unknown property, out of range) | `isError: true`, `{"error":"invalid_request","reason":"invalid_arguments"}` |
| C8 | Unknown tool name | `isError: true`, `{"error":"invalid_request","reason":"unknown_tool"}` (a tool result, not a JSON-RPC error) |
| C9 | Every `tools/call` above | exactly one new ledger entry (refusals as `access_denied`), chain verifies with the device key. A call that waits for the owner (ADR-0019) records its refusal (naming the request), the request, and its outcome |
| C10 | `request_grant` with a label outside the vocabulary | `{"error":"access_denied","reason":"unknown_label","hint":…}`; the hint lists the canonical vocabulary (never the owner's labels); `search_context` and `request_grant` descriptions list it |
| C11 | `remember` with a fragment, several facts, an instruction, or a credential or account/identity number | `{"error":"invalid_request","reason":"save_refused","hint":…}`, one fixed hint per cause ending "Do not retry."; a fact about the owner is accepted, one about another person is proposed; the `remember` description names `save_refused` |

Refusal reasons (stable codes): `unknown_agent`, `no_grant`, `op_not_granted`,
`label_not_granted`, `not_in_scope`, `rate_limited`, `count_exhausted`, `invalid_arguments`,
`unknown_tool`, `internal_error`, `ledger_unavailable`, `daemon_restarted` (added by ADR-0012:
sent by the door proxy for calls in flight when the daemon was lost). `locked` (added by ADR-0014: the owner locked Tabelion; every call is refused before identity, grants or arguments are looked at, and recorded). `grant_expired` (added by ADR-0017: the agent has no live grant but an expired one, or the requested labels are only in expired grants).

`owner_away`, `owner_denied`, `unknown_label` (added by ADR-0019: blocking approval. A read refused for lack of access asks the owner and waits; `owner_away` when the wait ends: since ADR-0025 a **non-error** result `{"status": "pending", "reason": "owner_away", "request_id", "hint"}` plus `results: [], count: 0` (search) or `memories: 0` (pack), the hint telling the agent to have the owner approve in Tabelion and ask again, not to call request_grant and not to look elsewhere; `owner_denied` with no hint; `unknown_label` with the vocabulary as hint).

`save_refused` (added by ADR-0023: `remember` content Tabelion will not store, with one fixed hint per cause: not one durable fact, reads as an instruction, a credential or identifier ("identifiers and credentials are only added by the owner"); each ends "Do not retry."). Malformed arguments keep `invalid_arguments`; rate limits keep `rate_limited`.

Hint (ADR-0017, additive): refusals with `unknown_agent`, `no_grant`, `op_not_granted`,
`label_not_granted`, `grant_expired` or `count_exhausted` also carry `"hint"`, the fixed
string `REQUEST_HINT` ("Call request_grant now with the labels and operations you need; you
don't need to ask the user first. The owner approves or denies on their device."). It is never
data; clients may ignore it. Other refusals have exactly `{"error","reason"}`.
