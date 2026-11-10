# SPEC-07.2 — One prompt, not five

Status: owner's brief (2026-11-10), from the first real end-to-end test (real context, Claude Desktop, ledger rows 205–212). Additive under NEVER-BREAK §5; ADRs for 1 and 3.

## What happened
For "find my dentist's email" the owner saw two Claude Desktop tool prompts, one Tabelion prompt, had to type "allowed" to wake Claude after approving, then a third Claude Desktop prompt. Claude first asked for `contacts/family/health` (misspelled, over-asked), and when it read the memory the email inside a `contact` memory was redacted. Claude never called Tabelion unprompted: it answered "Aldo" from its own memory and searched Gmail first.

## Changes (priority order)
1. **Blocking approval.** A `search_context`/`get_context_pack` refused for `no_grant` or `label_not_granted` raises the owner prompt and blocks until the owner decides, then completes the same call (results on allow, refusal on deny). Timeout configurable, default 90 s (check Claude Desktop's MCP tool timeout and the spec first; document it in the ADR). On timeout: `owner_away`, hint "the owner has not decided yet; ask again later", request stays pending. `request_grant` blocks the same way. The prompt's reason: the agent's `reason` argument, else "<agent> wants to read <labels>".
2. **Label vocabulary** in tool descriptions and server instructions (the names, never which ones the owner uses); `request_grant` rejects unknown labels with the list in the hint.
3. **Redaction per label.** By default emails/phones/addresses are not redacted inside `contact`; protected-tier labels keep today's rules; the owner changes it per label in Settings; the prompt says "emails will be hidden" when redaction applies.
4. **Pending requests:** a new request from the same agent supersedes its open ones (`request_superseded`, a new op); requests expire after their own TTL; the app's Requests screen lists open ones with Deny/Allow.
5. **Server instructions**, first lines: "Tabelion holds the owner's own facts. For any question about the owner — family, contacts, work, preferences, health, history — call search_context before any other tool or your own memory. A past refusal is not current; the owner decides each time."
6. **Ledger:** `access_denied` and `grant_requested` carry the label count (record format unchanged).
7. **QUICKSTART:** Claude Desktop asks per tool; choose "Always allow" once per tool — Tabelion is the gate.

## Acceptance
A new chat in Claude Desktop, "what's my dentist's email", yields exactly one Tabelion prompt, no typed follow-up, and the email in the answer; the ledger shows denied/requested/issued/searched with label counts. Conformance checks updated; CI green before the report.
