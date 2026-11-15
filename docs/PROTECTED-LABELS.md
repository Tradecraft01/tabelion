# Protected labels — confidentiality by construction (design note, 2026-11-10)

Feeds SPEC-08 (classification) and NEVER-BREAK. Motivated by: the day-3 import (health, mood, finances and another person's employer in one unlabelled bucket); vendor memory files holding mood and family in prose; the July-2025 Altman statement that therapy/medical/legal conversations carry no privilege (docs/VOICES.md).

## The tier
`health` · `mental` · `legal` · `finance` · `family` · `minor` · `pii` · `credentials`

## Rules (defaults; owner can loosen per label, never silently)
1. **Never in a standing grant by default; the owner may add one per agent and label from settings, renewed every 90 days** (SPEC-09 §9, ADR-0026). Otherwise read access only through a per-request, time-limited approval (a write-only save grant, ADR-0022, serves nothing); the prompt shows the label in a distinct style and never offers "Always".
2. **Never in context packs.** Protected memories are excluded from `get_context_pack` even when a grant exists; only `search_context` with the label explicitly granted returns them.
3. **Redaction stays on.** Identifiers inside protected memories are masked unless `pii` is also granted for that request.
4. **Not synced unless the owner turns it on per label** (v0.2 relay); never anchored or exported in receipts beyond ids.
5. **Deterministic detection first.** Keyword/pattern detectors in the owner's languages (ES/EN from v0.1) assign protected labels before any model; a model may add but never remove a protected label.
6. **Fail closed.** Low-confidence or unlabelled candidates default to owner-only.
7. **Teams invariant.** Employees see their own full record; the organisation sees agent actions and policy events, never message content or protected memories; enforced by keys per label, not by policy text.
8. **Erasure.** Protected memories can be crypto-shredded with a receipt; the chain stays intact.

## Why by construction and not by policy
A policy can be changed by a vendor, an admin or a court order. A key that only the owner holds cannot. This is the difference between "we promise not to" and "we cannot."
