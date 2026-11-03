# SPEC-06b report — Daemon: one writer per home

Status: approved; review additions below; merged (`--no-ff`). ADR-0011 accepted (sibling `AtomicStore` trait confirmed); ADR-0012 added. Workspace `cargo test`: 250 passed / 0 failed / 13 ignored; the process-level suites passed 5 runs out of 5 after the additions. `clippy -D warnings` and `fmt --check` are clean.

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

## Review additions (2026-11-03)
- **Door reconnect** (`tabelion-cli::proxy`). The proxy now works on MCP messages: it keeps the client's `initialize`, tracks in-flight requests, and on daemon loss answers them at once. Tool calls get the refusal `daemon_restarted`; other requests get a JSON-RPC error. It then reconnects (replaying `initialize` and swallowing the answer) and reports the failed tools in `hello.resumed`, and the new daemon records one `AccessDenied` each. `daemon_restarted` is an additive stable reason (ADR-0009 note, conformance README). Tests:
  - the daemon is `kill -9`ed between two calls, and the second call succeeds in the same client process and session;
  - a 400-call pipelined burst is killed mid-way: every request is answered (14–67 per run fail with `daemon_restarted`), the ledger holds exactly one refusal per failed call, and the chain verifies.
- **Allow once = session grant** (ADR-0012, **event schema v4**). `GrantIssued.scope` is `standing | session`, omitted when standing so v3 bytes are unchanged; there is an identity replay step and a v2→v4 fixture test. Each door connection to the daemon gets a random id, and a request records which connection it came from. `allow_once` is accepted only while that connection is open, and it issues a session grant for `min(requested, 3600 s)` in the same transaction as the request move. The daemon revokes it (actor `System`) when the connection closes, and revokes any leftovers at start. CLI: `tabelion approve <id> --once`. Tests cover:
  - ending on disconnect (daemon in process, and through the CLI and real processes);
  - expiry at 3600 s while still connected (ManualClock);
  - a request for a TTL over 3600 s capped at 3600;
  - refusal once the requesting connection is gone;
  - the sweep at start.
- **SECURITY / ROADMAP.** Known limitation: the owner channel trusts any process running as the user (v0.1). v0.2: a peer-credential check on the socket plus a per-app token from the tray app.

## Open questions
1. A daemon restart ends every session grant, and the agent must ask again. Should a session grant instead survive a restart while the same proxy session reconnects (bound to a proxy session id rather than the connection)?
2. There is no frozen `events_v3.json` fixture (ADR-0010 didn't freeze one). The v3→v4 step is the identity and is tested from the v2 fixture. Should a v3 fixture be frozen from the merged v3 build?
