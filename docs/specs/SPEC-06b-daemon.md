# SPEC-06b — Daemon: one writer per Tabelion home

Crates: `tabelion-door` (daemon, protocol, owner ops), `tabelion-core` (`AtomicStore`, reader mode), `tabelion-cli`. Estimated: 3 days. Depends on: SPEC-06. Decision record: ADR-0011. Driven by the two-door ledger corruption found in SPEC-06.

## Scope
1. **`tabelion serve [--idle-timeout SECS]`.** One daemon per home. It owns the store, the ledger chain, grant counters and pending requests, and holds the `daemon.lock` OS lock (with its pid) for its life. It listens on `<home>/door.sock` (0600), refuses a group/world-accessible home, and exits after an idle timeout with no connections (default 300 s; door.json `daemon_idle_secs`, `TABELION_IDLE_TIMEOUT`). SIGTERM: flush and exit.
2. **`tabelion door`** becomes a stdio↔socket proxy with unchanged arguments. If there is no daemon, it starts one (detached), waits up to 10 s for the socket, then attaches. Concurrent starts are safe because of the lock.
3. **Owner operations go through the daemon.** These are `remember, forget, grant, revoke, approve, deny`. Each is an event (where applicable) plus a ledger entry with actor `Member(owner)` (ADR-0011 §6; new op 17 `GrantDenied`). Approve issues the grant and moves the request out of pending in one transaction (`AtomicStore`). Read commands open the store read-only (`Vault::open_reader`) and ask the daemon to flush before reading the ledger.
4. **Protocol `tabelion.ipc.v1`** (newline JSON). It is defined in full now; SPEC-07 uses the `app` role.
   - `→ {"v":1,"hello":{"role":"door","agent":"cursor","key":"…"}}` / `{"role":"owner"}` / `{"role":"app"}`
   - `← {"v":1,"welcome":{"daemon":"0.1.0","pid":123}}` or `{"v":1,"error":{"code","message"}}`, then close.
   - owner: `→ {"id":1,"op":"approve","request_id":"7c1e…","ttl_secs":600}` `← {"id":1,"ok":{…}}` | `{"id":1,"err":{"code","message"}}`
   - app: `← {"event":"request","request":Request}`; `→ {"id":n,"op":"decide","request_id":…,"decision":Decision}`; also `"op":"pending"` for those already waiting.
   - `Request = {request_id, agent, labels[], ops{read,write,act}, ttl_secs, limits{rate_per_min?,count?,budget?}, reason?, at}`
   - `Decision = {"allow":{"ttl_secs"?:u64,"labels"?:[…]}}` (an optional shorter TTL and an optional narrower subset of labels) `| {"allow_once":{}}` (defined; returns `unsupported` until SPEC-07) `| "deny"`.
5. **Remove SPEC-06's per-call catch-up** from the door and the core.
6. **Doctor** reports daemon status: running (pid, uptime, connections, ledger head) or not running ("starts with the first door or owner command"), and a stale socket or lock.

## Acceptance
- Two doors concurrently, 1,000 interleaved calls: the chain verifies and holds every call.
- `kill -9` of the daemon in the middle of writes; restart; the chain verifies, and new calls append to it.
- An injected failure between the grant event and the request move leaves neither (crash window).
- Owner decisions appear in `ledger tail` as owner entries.
- Doctor reports daemon status. Every CLI command is still covered by integration tests.
