# ADR 0012 — Session-scoped grants ("allow once"), event schema v4
Date: 2026-11-03 · Status: accepted (directed at SPEC-06b review) · Touches: NEVER-BREAK §1 (event schema), §5 (door: new refusal reason, additive)

## Context
SPEC-07's prompt offers **Allow once**. SPEC-06b defined the message but answered `unsupported`. At review, "allow once" was defined as a grant with scope *session*: bound to the requesting client's connection, ending on disconnect or after 3600 s, whichever comes first, and **recorded as a grant with scope=session**. The scope is part of what the owner decided, so it belongs in the event log, not only in the daemon's memory.

## Decision
1. **`GrantIssued.scope`**: `standing` (default) | `session`. The field is optional and omitted when standing, so standing grants encode exactly as in v3. The projected `Grant` carries `scope`; snapshots from before v4 load as standing.
2. **Schema v4**: `CURRENT_SCHEMA_VERSION = 4`, with an identity replay step 3→4. Fixture test: `events_v2.json` replays under v4 with every earlier grant standing. Session and standing grants are appended as v4, and the mixed log replays with scopes intact.
3. **Session TTL** is `min(requested, 3600)`. The vault refuses a session grant longer than 3600 s.
4. **Binding.** Each door connection to the daemon gets a random connection id, and a grant request records the id of the connection it came from. `allow_once` is accepted only while that connection is open. The grant is then bound to it, and the daemon revokes it (a `GrantRevoked` event, ledger actor `System`) when the connection closes. At start the daemon revokes every session grant still active, since no connection survives a restart. In the ledger, a session grant's `content_hash` covers the terms plus `scope: session`.
5. **Door reconnect** (same review). `tabelion door` keeps the client's MCP session across a daemon restart: in-flight calls are answered with the refusal `daemon_restarted`, the proxy reconnects (replaying `initialize`), and the new daemon records one `AccessDenied` entry per failed call (`SHA-256("tabelion.v1/refused/{tool}/daemon_restarted")`). `daemon_restarted` joins ADR-0009's stable refusal reasons; the addition is additive.

## Consequences
- A daemon restart ends every session grant. The agent asks again, and the owner sees a new prompt.
- A build at schema v3 refuses a log that contains v4 events (`UnsupportedSchemaVersion`), as intended.

## Migration path
Replay. v1–v3 logs need no rewrite, and their grants read as standing.
