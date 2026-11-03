# SPEC-06b report — Daemon: one writer per home

Status: implemented on `spec-06b-daemon`, **not merged, awaiting review**. ADR-0011 is *proposed*. Workspace `cargo test`: 242 passed / 0 failed / 13 ignored (+1 ignored: the new Postgres suite case). The process-level suites passed 5 runs out of 5. `clippy -D warnings` and `fmt --check` are clean.

## What shipped
- **`tabelion serve`** (`tabelion-door::daemon`) is the only writer. It holds `daemon.lock` (an OS lock with its pid) and serves `door.sock` (0600) after refusing a home that isn't 0700. It exits after `daemon_idle_secs` with no connections (default 300; `--idle-timeout`, `TABELION_IDLE_TIMEOUT`), and on `tabelion stop` or SIGTERM/SIGINT. It flushes the ledger before exiting.
- **`tabelion door`** is a stdio↔socket proxy with unchanged arguments, so existing client configs keep working. If no daemon is running it starts one detached; concurrent starts resolve through the lock. If the daemon fails to start, the door prints why (from `daemon.log`).
- **Protocol `tabelion.ipc.v1`** (`ipc.rs`, wire format pinned by a test). It has three roles: door (then MCP), owner, and app. The app role gets a `request` event (sent only after the request is stored) and `pending`/`decide`. `Request` and `Decision` (`allow{ttl_secs?,labels?} | allow_once | deny`) are defined for SPEC-07; `allow_once` answers `unsupported` until then.
- **Owner decisions are ledger entries** (actor `Member`): remember, forget, grant, revoke, approve, and deny (new op 17 `GrantDenied`, pinned). Approve can shorten the TTL and narrow the labels (`--labels`). It issues the grant and moves the request in one transaction through the new `AtomicStore` trait beside `Store`; `Store` itself is unchanged.
- **Readers.** CLI read commands use `Vault::open_reader`, which makes no writes and no repairs; every mutation returns `ReadOnly`. Ledger reads flush a running daemon first. `doctor` reports the daemon (pid, uptime, connections, idle timeout), "not running", or a stale socket.
- SPEC-06's per-call catch-up is removed, from the door and from the core.

## Acceptance
- **Two doors, 1,000 interleaved calls** through two real `tabelion door` processes: one daemon, a verified chain of exactly `before + 1000` entries, 500 per agent. Latency through the proxy and daemon: p95 0.17 ms, max 1.5 ms (release, small data).
- **Concurrent starts:** 4 doors launched together produce one daemon, and all of them work.
- **`kill -9` mid-write** during a 300-call pipelined burst: the door exits, `ledger verify` and `doctor` pass, and a new daemon continues the same chain (`+10` exactly).
- **Crash window:** a fault injected inside the transaction, after the event row and before the request move, leaves neither (no event, nothing applied in memory, request still pending). After that, the next commit takes the same seq. Covered by the store suite (both backends) and a vault unit test.
- **Release, 50k memories (in-process door):** overall p95 11.1 ms. `remember` p95 is 0.5 ms; **correction to SPEC-06-REPORT:** its 5.5 ms "also on main" came from a comparison run on stale build artifacts, and the slowdown was most likely SPEC-06's catch-up. An owner grant + revoke + search round takes 26.5 ms.

## Deviations
1. **New sibling trait `AtomicStore`** (Postgres: `Unimplemented`) and a `test-hooks` feature for fault injection (`SqliteStore::exec_test_sql`, never in release builds). I judged that a sibling trait is not "touching" `Store`, following the precedent of ADR-0006 and ADR-0009. Please confirm.
2. **The owner role is unauthenticated beyond socket permissions.** Any process running as the user can connect, as it already could read the Keychain item (T5). Documented in SECURITY.
3. **Unlock.** The daemon unlocks itself (Keychain or env). If the CLI has to ask for the passphrase, it passes it to the daemon's stdin, never in argv or on disk.
4. Fixed while doing this: `grant --ttl` lost its `u64` type when the call moved to JSON, so negative TTLs would have parsed. There is a regression test.

## Open questions
1. **When the daemon dies, connected clients must be restarted.** The proxy could reconnect and replay the MCP `initialize`; is that worth doing before SPEC-07?
2. Should `allow_once` be scoped to the requesting door connection, with revocation on disconnect, as SPEC-07 assumes?
3. The README copy change is committed on `main` (`49800ac`) but **not pushed**, since you only asked to commit it.
