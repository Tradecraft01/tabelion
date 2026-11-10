# SPEC-07.1 report — prompt and door polish (from the friction log)

Status: on `main` (owner's request in the SPEC-05b review, 2026-11-10). ADR-0017 accepted (additive door change). Pinned 1.99: `fmt`, `clippy -D warnings` and tests clean (counts in the commit's CI run).

## What shipped
- **`request_grant` called directly** (ADR-0017): its description and the server instructions say to call it when a call is refused, without asking the user first. Refusals a grant would fix (`unknown_agent`, `no_grant`, `op_not_granted`, `label_not_granted`, `grant_expired`, `count_exhausted`) carry a fixed `hint` saying the same. No data in it; the ledger entry is unchanged.
- **`grant_expired`**: a new stable reason when the agent's only grants have expired, or when the labels it asks for are only in expired grants. Revoked grants stay `no_grant` / `label_not_granted`. An "allow once" grant past its hour now says `grant_expired` (the daemon test was updated).
- **Agents screen**: grants that expired in the last 30 days are listed under "Expired" (collapsed), with when they ended and the calls they served.
- **TTL chips on the prompt**: 10 min · 1 h · the agent's ask, never longer than the ask (a TTL can only shorten). The shortest is selected, and "Allow for …" follows the chip. The buttons still start with nothing selected and keep the 700 ms click guard.
- **Recent decisions: "By" column**: App or CLI for the owner's decisions (new optional `channel` in the sealed decided-request record, set by the daemon from the connection's role; ipc.v1.md, additive). Tabelion's own decisions come from the record (actor `System`): "Allow once" ended, and automatic locks. Decisions recorded before show "—".
- **README** first line: `.md` files open in any text editor or on GitHub.
- **CI**: `retry-queued` re-runs a run's queue-cancelled jobs once (attempt 2), not twice.
- Friction-log rows marked fixed.

## Deviations (conservative readings)
1. ~~The owner's own locks and revocations are not rows in "Recent decisions"~~ — **decided 2026-11-10** (ADR-0018): owner lock, unlock and revoke entries carry a `via-app`/`via-cli` marker (the app's owner connections say `client: app` in their hello), and "Recent decisions" shows them with that channel; older unmarked entries show "—".
2. Expired grants are listed for 30 days, then dropped from the Agents screen. They remain in the record.

## Open questions
None.
