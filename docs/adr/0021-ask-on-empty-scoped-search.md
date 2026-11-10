# ADR 0021 — Ask the owner when a scoped search is empty but memories outside it match
Date: 2026-11-10 · Status: accepted (PR #3 review, SPEC-07.2 open question 1) · Touches: NEVER-BREAK §5 (door behaviour; no schema change), extends ADR-0019

## Context
ADR-0019 asks the owner when a read is *refused*. An agent holding some grant is not refused: an unlabelled `search_context` is served within its scope. After the owner allowed `contact`, "penicillin" returned 0 results and no prompt, so the agent concluded there was nothing. Silent empty answers are the behaviour SPEC-07.2 replaces.

## Decision
1. With blocking approval on, an **unlabelled** `search_context` whose scoped results are **empty**, while memories **outside** the agent's grants match its words, is handled as `label_not_granted`: the owner is asked for the labels of those matching memories (≤ 5), the call waits, and on allow the same call returns results; on deny `owner_denied`, after the wait `owner_away` (ADR-0019).
2. When nothing matches anywhere, the answer stays an empty result, at once. Searches with labels keep ADR-0019's rules. With `approval_wait_secs: 0` nothing changes (empty result).
3. Only when the scoped result is empty: a search that finds something in scope is answered as before, even if other memories outside match.

## Consequences
- **Existence signal, extended:** an agent that already holds a grant can now tell whether *something outside its scope* matches its words (a prompt and a wait) from nothing matching (an immediate empty answer). It never learns what matched or which label. Same acceptance as ADR-0019's signal: registered agents only, recorded, revisit before Teams (SECURITY.md).
- The record shows `access_denied` (`label_not_granted`, naming the request) where it used to show an empty `context_searched`.

## Migration path
None: no stored data or schema changes.
