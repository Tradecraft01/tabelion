# ADR 0014 — Lock (`locked` refusal) and the app's protocol additions
Date: 2026-11-04 · Status: proposed (SPEC-07, awaiting review) · Touches: NEVER-BREAK §5 (door: new refusal reason, additive), §3 (no new ledger op; uses existing codes)

## Context
SPEC-07 acceptance: "after lock, door calls fail closed (`locked`) and are recorded as such". The daemon (ADR-0011) holds the keys and serves every door, so a lock that only hides the app's windows would leave agents served. The app also needs to know when a request is decided elsewhere (CLI) so its prompt can close, and the Context and Settings screens need two owner writes the protocol lacked: relabel an accepted memory, and set the redaction policy.

## Decision
1. **Refusal `locked`.** While locked, the door refuses every `tools/call` with `{"error":"access_denied","reason":"locked"}` *before* identity, grants or arguments are looked at, so a locked door reveals nothing (not even whether a key is valid or a tool exists). Each refusal is an ordinary `AccessDenied` ledger entry with `content_hash = SHA-256("tabelion.v1/refused/{tool}/locked")`. `locked` joins ADR-0009's stable reasons; the change is additive. `tools/list` and `initialize` still answer (the contract is public).
2. **Lock state is runtime state, persisted as a marker file** `<home>/locked` (0600), not an event: it changes no domain object and nothing replays it. Locking sets the in-memory flag first, then writes the marker (fail closed: a failed write still leaves the door locked). Unlocking removes the marker first, then clears the flag. A daemon that starts with the marker present starts locked, so the idle-exit/auto-start cycle can't silently unlock.
3. **Protocol `tabelion.ipc.v1`, additive**:
   - ops `lock`, `unlock` (owner and app roles); `status` gains `locked`;
   - ops `relabel {memory_id, labels}` (owner): forget with `reason: relabel` + accepted copy with `provenance.supersedes`, exactly ADR-0013's lineage; ledger `MemoryProposed`, `MemoryAccepted`, `MemoryForgotten` by the owner;
   - op `set_redaction {flagged[]}` (owner): `PolicySet "redaction"` event, keeping the policy's other keys; ledger op 13 `PolicySet` by the owner, `content_hash = SHA-256(policy JSON)`;
   - app events `{"event":"decided","request_id","approved"}` (after any owner channel decides) and `{"event":"lock","locked"}`.
   The app role may now also `lock` and `unlock`; everything else still requires the owner role.
4. **Unlock needs the unlock key on the client side** (Keychain or passphrase in the app; `tabelion unlock` does the same). The daemon itself does not authenticate `unlock`: the owner channel trusts any process of the user (SECURITY known limitation, v0.2 peer credentials + app token).

## Consequences
- The lock protects against agents acting while the owner is away; it does not protect against other processes of the same user (they could send `unlock`, as they can already send `approve`).
- Lock and unlock are not ledger entries: the record shows the refusals, not the switch. A `Locked`/`Unlocked` op pair would be additive (ADR-0008 §4) if review wants it.
- Auto-lock (idle, sleep) is decided by the app; with the app closed, nothing locks automatically (the CLI `tabelion lock` still works).

## Migration path
None needed: no data format changes. Old clients never see `locked` unless the owner locks; old apps ignore the new events.
