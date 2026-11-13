# ADR 0025 — Label words in search, the setup instruction, `owner_away` as a pending result
Date: 2026-11-13 · Status: accepted (owner's findings on the signed build, SPEC-09 §10–§12) · Touches: NEVER-BREAK §5 (door contract: `search_context` behaviour under the same schema, server-instruction text, the result shape of one refusal). No new tool, argument or reason code; no event or ledger change.

## Context
Searches are lexical: "where do I work?" found nothing though an accepted `work` fact says "Territory Manager at Headout". After a blocking approval timed out (`owner_away`, ADR-0019), Claude Desktop painted the call "Failed", called `request_grant` (a second prompt) and offered to search Gmail instead.

## Decision
1. **Label words.** `vocabulary::labels_named(query)` maps query words (accent-folded; EN and ES; every label of the canonical 14 plus common synonyms: work/job/employer/company/trabajo/empresa → `work`, wife/husband/son/daughter/parents/mujer/marido/hijo/hija → `family`, money/salary/savings/dinero → `finance`, …) to labels. `search_context` returns text matches first, then accepted memories carrying a named label, newest first, up to `limit`. Everything else is as before: only memories visible through the agent's grants are served; `labels` scopes both passes; when nothing in scope matches but something outside does (by text **or by a named label**), the owner is asked for those labels (ADR-0021), and the prompt lists the facts behind it (ADR-0024 §4).
2. **Server instructions** add: "When the question names a category (work, family, health, …), pass it in labels." The setup instruction for the client's user preferences (SPEC-09 §11) is shown at connect time; it is client configuration, not part of the contract.
3. **`owner_away` is a pending result.** When the owner has not answered within the wait, the tool result is **not an error**: `isError: false`, body `{"status": "pending", "reason": "owner_away", "request_id": …, "hint": …}`, plus `"results": [], "count": 0` for `search_context` and `"memories": 0` for `get_context_pack`, so a client reading the usual fields sees nothing served. The hint: "The owner has not answered yet. Tell them to approve it in Tabelion, then ask again. Do not call request_grant for this and do not look for this fact in other sources." The ledger entry is unchanged (`AccessDenied`, `SHA-256("tabelion.v1/refused/{tool}/owner_away")`, naming the request).

## Consequences
- A search can return memories that share no word with the query, always within the agent's grants. Label matches come after text matches, so precise questions are unaffected.
- `owner_away` keeps its reason code; clients that branched on `isError` see a non-error result whose `status` says pending and which carries no data. This is a change in the shape of one refusal inside `tabelion.v1`: it adds fields and flips `isError` for a case where nothing is served. Accepted as the owner's product call (the measured failure was the client treating the wait as a fault); the daemon test `the_owner_away_leaves_the_request_pending` pins the exact result (it needs blocking approval, which the conformance fixture does not run).
- Owner-denied, label-not-granted and every other refusal are unchanged.

## Migration path
None for data. Clients need no change; ones that special-cased `isError: true` with `reason: owner_away` should read `status: pending` instead (documented in `docs/door/tools.v1.json` and the conformance README).
