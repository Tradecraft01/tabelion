# ADR 0014 — Lock (`locked` refusal) and the app's protocol additions
Date: 2026-11-04 · Status: accepted (2026-11-04, SPEC-07 review; items 5–6 directed at review) · Touches: NEVER-BREAK §5 (door: new refusal reason, additive), §3 (ledger op codes 20, 21, additive)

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
5. **Lock and unlock are ledger entries** (review): ops 20 `Locked` and 21 `Unlocked`, actor `Member(owner)`, `object_ids = []`, `content_hash = SHA-256("tabelion.v1/locked" | "tabelion.v1/unlocked")`. Only a change is recorded (locking a locked door adds nothing); a daemon starting locked from the marker records nothing. Codes are appended under ADR-0008 §4 and pinned by the serialization fixture test.
6. **"Allow once" may narrow labels** (review): `{"allow_once": {"labels": [...]}}`, a non-empty subset of the requested labels (`labels` omitted = as asked, so the v1 wire form is unchanged). The session grant carries the narrowed set; its ledger `content_hash` covers the labels granted (identical to before when not narrowed).
7. **Version unchanged.** All of the above stays `tabelion.ipc.v1` / `tabelion.v1` (additive); the protocol is documented in `docs/door/ipc.v1.md`.

## Consequences
- The lock protects against agents acting while the owner is away; it does not protect against other processes of the same user (they could send `unlock`, as they can already send `approve`).
- The record shows both the switch (ops 20/21) and every refusal while locked. Verifiers built before op 20 read them as `Other(20)`/`Other(21)` and still verify.
- Auto-lock (idle, sleep, screen lock) is decided by the app; with the app closed, nothing locks automatically (the CLI `tabelion lock` still works).

## Migration path
None needed: no event-schema or ledger-format change (ops 20/21 are appended codes). Old clients never see `locked` unless the owner locks; old apps ignore the new events.
