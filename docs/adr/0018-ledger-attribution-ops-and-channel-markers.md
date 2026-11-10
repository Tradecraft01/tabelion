# ADR 0018 — Ledger, add-only: attribution ops 22–23 and owner channel markers
Date: 2026-11-10 · Status: accepted (owner's decision after SPEC-05b/SPEC-07.1) · Touches: NEVER-BREAK §3 (ledger codes, add-only per ADR-0008 §4; entry fields unchanged), ipc.v1 (additive)

## Context
SPEC-05b keeps attribution decisions in the KeyStore with no ledger entry (ADR-0016 §5), so neither a decision nor its clearing could be audited. The "Recent decisions" view (SPEC-07.1) could not say whether the owner's locks, unlocks and revocations came from the app or the CLI: the ledger records them as the owner (`Member`), without a channel. ADR-0008 freezes the entry fields and lets codes and reserved ids be added; ADR-0008 §9 set the reserved-id precedent (`tabelion:clk-adj`).

## Decision
1. **Op 22 `attribution_set`**, one owner entry per decision saved: `object_ids = [tag marker]`, `content_hash = SHA-256("tabelion/v1/attribution\0" ‖ origin)`: the origin hash, as op 15 carries a key in `content_hash`. Tag markers are reserved ids: `tabelion:attr-me`, `tabelion:attr-ot` (another person), `tabelion:attr-rp` (role-play). **The name given for another person is never in the ledger**; it stays sealed in the KeyStore record.
2. **Op 23 `attribution_cleared`**: `object_ids = []`, `content_hash = SHA-256("tabelion.v1/attribution-cleared/{n}")`, like op 19.
3. **Channel markers.** Owner entries for `locked` (20), `unlocked` (21) and `grant_revoked` (9) carry a reserved id **after their real ids and before the clock-adjusted marker**: `tabelion:via-app` or `tabelion:via-cli`. Like `clk-adj`, byte 8 (`:`, 0x3a) lacks the RFC 9562 variant bits, so no UUID collides with them. `LedgerEntry::via()` reads it; `objects()` leaves it out; CSV adds a trailing `via` column. Tabelion's own entries (`System`: auto-lock, "allow once" ended) carry no marker. Entries written before this ADR have none (shown as "—").
4. **Where the channel comes from.** The `owner` hello takes an optional `client: "app" | "cli"` (ipc.v1, additive; default `cli`); the `app` role is `app`. The desktop app's short owner connections say `app`. Self-declared: it records where an action came from, not who is allowed (SECURITY.md).
5. The unkeyed origin hash stays (owner's decision); the reasoning is in SECURITY.md.

## Consequences
- Older verifiers decode ops 22–23 as `Other(22|23)` and still verify; they show the markers as ordinary object ids.
- Pinned by `serialization_fixture.rs` (codes, names, marker bytes); the frozen v1 fixtures are untouched.
- Re-saving the same decision adds another entry (the record is a history).

## Migration path
None: add-only codes and reserved ids inside the frozen entry; old chains verify unchanged.
