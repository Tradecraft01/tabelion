# ADR 0026 — "Not sensitive" never ends in Deny; standing grants for protected labels
Date: 2026-11-13 · Status: accepted (SPEC-09 §8b.5, §9; "ADRs expected": renewal rule for protected standing grants) · Touches: ipc.v1 (additive: owner op `rerequest`, `resolved` on decided requests); the ledger op 24 `request_superseded` gains an owner-made form. No event-schema change, no `tabelion.v1` change.

## Context
A search can raise a prompt because the facts it matched carry a protected label (ADR-0024 §4). When the owner marks those facts "not sensitive", nothing protected is left to approve, and the owner was left to press Deny, which reads as refusing the agent something that is fine. Separately, PROTECTED-LABELS rule 1 kept protected labels out of every standing grant; SPEC-09 §9 lets the owner add one per agent and label from settings, renewed every 90 days.

## Decision
1. **`rerequest {request_id, labels}`** (owner op). `labels` are the labels the relabelled facts now carry. If the requesting agent already holds a live read grant on each, the request is **resolved**: moved to decided with `approved: true`, `resolved: true`, no grant issued, and the waiting call (ADR-0019) runs again within the agent's own grants. Otherwise the request is **replaced** by a new one for the labels the agent lacks (same agent, connection, operations, TTL and reason; no matching facts), and the waiting call follows it as for any superseded request.
2. **Recorded** as op 24 `request_superseded` by the **owner** (`Member`) with the channel marker: `object_ids = [old request, new request?, marker]`, `content_hash = SHA-256("tabelion.v1/request-rerequested/{old}")`. The relabel itself has its own entries. A resolved request issues no `GrantIssued`.
3. **Protected standing grants (settings only).** Agents → an agent → "Always allow" one protected label, behind a confirmation naming the agent and the label: an ordinary read grant on that one label, **TTL 90 days**. Seven days before it ends, the app asks "Keep it?" once; yes issues a new 90-day grant, no lets it end. Never offered in the prompt (ADR-0024 §3 keeps "Always for this app" for general labels). The "asked" grant ids are kept in `app.json` (ids only).

## Consequences
- The owner never has to deny after saying a fact is fine; the agent gets either its answer or a prompt it can be allowed through ("Always" included, for general labels).
- A protected standing grant can never outlive 90 days without the owner saying "keep it" again; renewal is a new grant, so the record shows each one.
- Older verifiers see op 24 with an owner actor; it verifies as before.

## Migration path
None: additive IPC op and a serde-defaulted field in the decided-request record.
