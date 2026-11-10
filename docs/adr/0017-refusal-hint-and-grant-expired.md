# ADR 0017 — Door v1, additive: `grant_expired`, a request hint on refusals, `request_grant` wording
Date: 2026-11-10 · Status: accepted (SPEC-07.1, owner's request in the SPEC-05b review) · Touches: NEVER-BREAK §5 (door contract: additive only), amends ADR-0009 §5

## Context
FRICTION-LOG 2026-11-04: after a denial, Claude Desktop asked the user "want me to send the request?" instead of calling `request_grant`, so no prompt appeared and the owner thought Tabelion was broken. The same week an expired 10-minute grant made a search return nothing, and the refusal (`no_grant` / `label_not_granted`) didn't say why. ADR-0009 §5 fixes refusals as exactly `{"error","reason"}` with stable reason codes.

## Decision
1. **New reason `grant_expired`** (stable code, added like `locked` in ADR-0014). Returned when the agent has no live grant but has an expired one (active, past `expires_at`, not revoked), or when the labels it asked for are in none of its live grants but in an expired one that permits the operation. Revoked grants are not "expired": they stay `no_grant` / `label_not_granted`. It tells the agent only what it already knew (it held a grant), never data.
2. **Refusal hint.** Refusals that a grant would fix (`unknown_agent`, `no_grant`, `op_not_granted`, `label_not_granted`, `grant_expired`, `count_exhausted`) carry a third field `"hint"`: a fixed string (`policy::REQUEST_HINT`) telling the agent to call `request_grant` directly, without asking the user first. Never data, never per-call text; the ledger entry is unchanged (`SHA-256("tabelion.v1/refused/{tool}/{reason}")`). Other refusals keep exactly `{"error","reason"}`.
3. **`request_grant` description** (in `tools.v1.json`) and the server instructions say to call it directly when a call is refused; the owner decides on their device. Input schemas are unchanged.

## Consequences
- Clients that compare refusal bodies for exact equality see one more key on those refusals; the conformance suite (C3, C5) is updated. Clients that read `reason` are unaffected.
- `grant_expired` is a new value of an existing field: clients that treat unknown reasons as a generic denial keep working.

## Migration path
None needed: additive within `tabelion.v1` (NEVER-BREAK §5). Recorded refusals keep their hash; no stored data changes.
