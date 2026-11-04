# ADR 0011 — Single writer per Tabelion home: the daemon
Date: 2026-11-03 · Status: accepted (2026-11-03; the sibling `AtomicStore` trait confirmed at review) · Touches: NEVER-BREAK §3 (ledger: one writer, op code 17 added), §6 (new trait beside `Store`; `Store` unchanged)

## Context
Each MCP client launches its own `tabelion door`. Since SPEC-04 every door has kept the ledger chain, grant usage counters and pending requests in its own memory and written them to the shared SQLCipher file. SPEC-06 reproduced the consequence: two doors open at once overwrite each other's ledger entries, losing records silently, and an interleaving breaks the chain so that no door opens again. SPEC-06 worked around stale projections with a per-call catch-up, but a ledger chain can't be merged after the fact. Owner actions taken from the CLI (approve, grant, forget) were also invisible to the ledger, because the door was its only writer and the CLI couldn't safely append.

## Decision
1. **One writer process per home.** `tabelion serve` (the daemon) is the only process that appends events, ledger entries, grant usage and request records. It holds an exclusive OS lock on `<home>/daemon.lock` (`File::try_lock`) for its whole life and writes its pid into it. A second daemon fails to take the lock and exits.
2. **Socket.** The daemon listens on `<home>/door.sock`, mode 0600, inside the 0700 home; it refuses to start if the home is group/world accessible. *(Amended 2026-11-04: an open home owned by the current user is repaired instead (directories 0700, files 0600, logged); the daemon refuses only when the home or anything in it has another owner.)* Protocol `tabelion.ipc.v1`: newline-delimited JSON. The first line is a `hello` naming a role:
   - `door` (with agent name and key): after `welcome` the stream carries the client's MCP JSON-RPC unchanged; the daemon serves it with the identity resolved from `door.json` at connect time.
   - `owner`: request/response operations (`remember, forget, grant, revoke, approve, deny, flush, status, shutdown`).
   - `app` (SPEC-07): receives `request` events as grant requests are deferred and sends `decide` messages. `Request` and `Decision` are defined now (SPEC-06b §4).

   A peer with an unknown protocol version gets an `error` line and is disconnected. New versions are served alongside, as in NEVER-BREAK §5.
3. **`tabelion door` is a proxy.** It connects to the socket, starting the daemon if there is none (detached process group; the lock makes concurrent starts safe: losers exit, everyone connects to the winner), then copies stdin↔socket.
4. **The daemon stops when idle.** With no connections for `daemon_idle_secs` (door.json, default 300; `TABELION_IDLE_TIMEOUT` or `serve --idle-timeout` override), it flushes the ledger, removes the socket and exits. SIGTERM does the same.
5. **Readers.** CLI read commands (`list, show, grants, agents, requests, ledger …, doctor`) open the store with `Vault::open_reader`, which never writes (no open-time repairs; those are left to the writer). Ledger reads first ask a running daemon to `flush`.
6. **Owner decisions are ledger entries** with actor `Member(owner)`:

   | owner op | ledger op | object_ids | content_hash |
   |---|---|---|---|
   | remember | MemoryProposed + MemoryAccepted | [memory] | SHA-256(content) |
   | forget | MemoryForgotten | [memory] | SHA-256(id) |
   | grant | GrantIssued | [grant] | SHA-256(grant terms) |
   | revoke | GrantRevoked | [grant] | SHA-256(id) |
   | approve | GrantIssued | [grant, request] | SHA-256(request terms) |
   | deny | **GrantDenied (op 17, new)** | [request] | SHA-256(request terms) |

   Op 17 is appended under ADR-0008 §4 (append-only codes; older verifiers read it as `Other(17)` and still verify). Its code is pinned by the serialization fixture test.
7. **Atomic approve.** New trait `AtomicStore: Store + KeyStore` with `append_with_kv(space, events, kv_ops)`: events and KeyStore operations in one transaction. `Vault::issue_grant_with(space, grant, kv_ops)` uses it, so the `GrantIssued` event and the `pending → decided` move commit together or not at all. `Store` and `KeyStore` are unchanged. `PostgresStore` returns `Unimplemented`, like the rest of its key storage.
8. **SPEC-06's catch-up is removed** (`Vault::is_behind`, `refresh`, `refresh_space`, and the per-call check in the door). With one writer, the daemon's projection is authoritative.

## Consequences
- Every door call crosses one local socket hop. Owner commands start the daemon if needed, which unlocks once (Keychain/env; for an interactive passphrase the CLI passes it to the daemon's stdin, never on disk or argv).
- If the daemon dies, the door proxy keeps the client's MCP session: in-flight calls fail with `daemon_restarted` and the next call reaches a new daemon (ADR-0012 §5). Entries enqueued but not committed are lost (the write-after-respond window, unchanged). Committed batches are intact: SQLite rolls back a partial transaction.
- `door.json` changes (`agent add/rekey`) apply to new connections; open connections keep the identity they had.
- Open-time repairs now run only in the writer. A reader may briefly see a state that the writer has not yet repaired (e.g. an interrupted forget), but never writes.

## Migration path
No data format changes. Ledger op 17 is additive. Existing homes work unchanged: the first door or owner command starts a daemon. Client configs written by SPEC-06 (`tabelion door --dir … --agent …`) keep working, because `door` keeps its arguments.
