# ADR 0020 — Redaction per label: contact details shown inside `contact`
Date: 2026-11-10 · Status: accepted (SPEC-07.2 §3) · Touches: SPEC-04 §5 redaction (door behaviour), redaction policy (data, additive key); NEVER-BREAK §5 output shapes unchanged

## Context
SPEC-04 redacts emails, phone numbers, IBANs and flagged strings in everything served unless a covering grant has `pii`. In the first real test the owner granted `contact` for "my dentist's email" and received `[email]`: the grant was useless for its purpose, and granting `pii` to fix it would expose identifiers everywhere.

## Decision
1. The redaction policy (`PolicySet "redaction"`) gains `shown_in`: labels in which **emails and phone numbers** are served as written. Absent → default `["contact"]`; present (even empty) → the owner's choice.
2. A memory's contact details are shown only when **all** its labels are in `shown_in` and none is protected (`health, mental, legal, finance, family, minor, pii, credentials`); a protected label keeps today's rule (redacted unless `pii` is granted). Protected labels can't be put in `shown_in` (the owner op refuses them).
3. IBANs and the owner's flagged strings stay redacted regardless; `pii` in a covering grant still shows everything.
4. Owner op `set_redaction` takes optional `shown_in` (ipc additive); Settings shows one checkbox per non-protected label. The prompt says "Emails and phone numbers will be hidden" when a grant for the requested labels would hide them (`RequestMsg.contacts_hidden`, additive).

## Consequences
- A `contact` grant now serves the contact details it exists for. Existing vaults get the default on upgrade: an agent already holding `contact` starts seeing emails and phone numbers in `contact`-only memories (stated in the release notes and QUICKSTART; Settings turns it off).

## Migration path
None needed: a new optional policy key with a default; no stored data changes.
