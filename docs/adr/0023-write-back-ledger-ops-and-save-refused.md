# ADR 0023 — Write-back, add-only: ledger ops 25–26 and the `save_refused` reason
Date: 2026-11-13 · Status: accepted (owner's answers to the SPEC-09 batch 2 questions) · Touches: NEVER-BREAK §3 (ledger codes, add-only per ADR-0008 §4; entry fields unchanged), NEVER-BREAK §5 (door contract: one new reason, additive per ADR-0009 §5), amends ADR-0022 §4 and its amendment

## Context
ADR-0022 left three gaps. The owner's names change with no ledger entry. A save dropped as a duplicate of an existing memory is recorded as `memory_proposed`, which says something was proposed when nothing was. Refused saves answer `invalid_arguments`, so the agent cannot tell why, and may retry or ask the owner.

## Decision
1. **Op 25 `memory_already_held`.** A door `remember` that stored nothing because the fact matched a memory already held (exact, or a likely duplicate adding no content word): actor = the agent, `object_ids = [existing memory]`, `content_hash = SHA-256(content sent)` as `remember` does, the grant charged as for any save. It replaces ADR-0022's `memory_proposed` for this case. The Record shows it as "tried to save something you already have". Imports keep dropping exact duplicates without an entry.
2. **Op 26 `owner_names_set`.** One owner entry on every change of the owner's names (set, edit or clear): actor = the owner (`Member`), `object_ids = [channel marker]` (`tabelion:via-app` / `tabelion:via-cli`, ADR-0018 §3; none for the import's automatic set from the CLI, which carries `via-cli`). `content_hash = SHA-256("tabelion/v1/owner-names\0" ‖ the sealed KeyStore value)`: a hash of the names record as stored, never a name, and never an unkeyed hash of the names (a short name could be confirmed by guessing). A clear has `content_hash = SHA-256("tabelion.v1/owner-names-cleared")`. Setting the same names again adds another entry (the record is a history).
3. **Reason `save_refused`** (stable code, added like `unknown_label` in ADR-0019). `remember` content that Tabelion will not store is refused with `{"error": "invalid_request", "reason": "save_refused", "hint": …}`, the hint one fixed string per cause, never data:
   - not one durable fact (a fragment, several facts in one call, too long): "Not saved: remember takes one durable fact the owner stated about themselves, in one sentence. Do not retry."
   - reads as an instruction to an assistant: "Not saved: this reads as an instruction to an assistant, not a fact about the owner. Do not retry."
   - a credential or an account or identity number (amendment below): "Not saved: identifiers and credentials are only added by the owner. Do not retry."
   The ledger entry is unchanged in form (`AccessDenied`, `SHA-256("tabelion.v1/refused/remember/save_refused")`). Malformed arguments (schema, lengths, labels) keep `invalid_arguments`; rate limiting keeps `rate_limited`.
4. ~~A fact about another named person is refused at the door.~~ Reverted (amendment below): it is kept for the owner, locked (Ask), as ADR-0022 §3 said.

## Consequences
- Older verifiers decode ops 25–26 as `Other(25|26)` and still verify. Pinned by `serialization_fixture.rs`; the frozen v1 fixtures are untouched.
- `save_refused` is a new value of an existing field, plus a `hint` already allowed by ADR-0017: clients that treat unknown reasons as a generic refusal keep working. Conformance C11 pins the three hints.
- An agent learns which of three causes refused its text; all three are properties of the text it sent, never of stored data.
- The owner-names hash links an entry to the sealed record it produced while that record exists; once replaced, the hash proves nothing about the old names.

## Amendment (2026-11-13, owner's review of phase 1)
- **Reverted:** a save about another named person is not refused; it goes to the inbox, stored locked, like any Ask-group fact. `save_refused` has no "about another person" cause.
- **Added:** a save carrying a password or passcode (a value after the word), an API key or token, a payment card number (Luhn), an IBAN or account number, or a government ID number (an ID document with its number, a checked DNI/NIE, a US SSN) is refused `save_refused` with "Not saved: identifiers and credentials are only added by the owner. Do not retry." (`sensitivity::credential_detector`). The word alone ("I use a password manager") is a fact. Owner paths are unchanged.

## Migration path
None: add-only codes inside the frozen entry; additive within `tabelion.v1`. Entries written by ADR-0022 for dropped duplicates (`memory_proposed` naming an existing memory) stay as written.
