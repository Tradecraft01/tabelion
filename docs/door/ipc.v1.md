# `tabelion.ipc.v1` — the local protocol to the daemon

The contract between the daemon (`tabelion serve`, the single writer, ADR-0011) and its local clients: door proxies, the owner's CLI and the desktop app. Its sources of truth are `crates/tabelion-door/src/ipc.rs` (types; wire format pinned by `ipc::tests::wire_format_is_stable`) and `daemon.rs`. **Additive changes only.** A breaking change is a new version served alongside v1 (NEVER-BREAK §5). The agent-facing MCP tools are a separate contract: `tools.v1.json`, conformance in `crates/tabelion-door/tests/conformance/`.

## Transport
Unix socket `<home>/door.sock` (mode 0600, home 0700). If that path is longer than a socket path may be (103 bytes on macOS, 107 on Linux), the daemon binds `$TMPDIR/tabelion-<16 hex of SHA-256(home)>/door.sock` instead (`/tmp` without `$TMPDIR`; the directory is 0700 and must be the home owner's) and makes `<home>/door.sock` a symlink to it. Clients connect to the symlink's target (`ipc::connect_path`), never to a path they computed, because their environment can differ from the daemon's. Newline-delimited JSON, at most 1 MiB per line. The client sends `hello` within 5 s.

```
→ {"v":1,"hello":{"role":"door","agent":"cursor","key":"…","resumed":["search_context"]}}
→ {"v":1,"hello":{"role":"owner"}}
→ {"v":1,"hello":{"role":"app"}}
← {"v":1,"welcome":{"daemon":"0.1.0","pid":123}}
← {"v":1,"error":{"code":"unsupported_version"|"bad_hello"|"internal","message":"…"}}   (then close)
```

- **door**: after `welcome`, the stream is the client's MCP JSON-RPC, served with the identity from `door.json`. `resumed` lists the tools of calls the proxy answered with `daemon_restarted` (ADR-0012).
- **owner**: request/response calls, every op below.
- **app**: the calls `pending`, `decide`, `status`, `lock`, `unlock`, plus pushed events. Other ops answer `not_allowed`.

## Calls
`→ {"id":n,"op":"…",…}` and `← {"id":n,"ok":{…}}` | `{"id":n,"err":{"code","message"}}`. Error codes: `invalid`, `not_found`, `not_allowed`, `internal`.

| op | fields | ok | since |
|---|---|---|---|
| `remember` | `content`, `labels[]` | `{memory_id}` | SPEC-06b |
| `forget` | `memory_id` | `{}` | SPEC-06b |
| `grant` | `agent_id, labels[], ops{read,write,act}, ttl_secs, limits?` | `{grant_id, expires_at}` | SPEC-06b |
| `revoke` | `grant_id` | `{}` | SPEC-06b |
| `approve` | `request_id, ttl_secs?, labels?` | DecidedRequest | SPEC-06b |
| `deny` | `request_id` | DecidedRequest | SPEC-06b |
| `decide` | `request_id, decision` | DecidedRequest | SPEC-06b; `allow_once.labels` SPEC-07; `{always: {labels?}}` (a ten-year standing grant, general labels only; DecidedRequest `always: true`) SPEC-09 §5 (ADR-0024) |
| `pending` | — | `{requests: [Request]}` | SPEC-06b |
| `import` | `items[]` (≤ 1000): `{content, labels[], source, origin_ref?, ts, confidence, derivation?}` | `{proposed[], duplicates, rejected, item_ids[]}` (`item_ids`: one per item, its proposal or `null`; ADR-0024) | SPEC-05; `derivation?` (default `extract_v1`, `[a-z0-9_.:/-]{1,64}`) and `source: import:<vendor>:<part>` (only with `origin_ref`) SPEC-05b (ADR-0016) |
| `accept` | `memory_id, labels?` | `{memory_id}` | SPEC-05 |
| `quick_setup` | `accept[]` (≤ 5000): `{memory_id, supersedes?}`, `counts{locked, ready, ask, set_aside, skipped}` | `{accepted}` | SPEC-09 §3 (ADR-0024): ledger op 27 with the channel marker, then each fact accepted with `tabelion:via-qck` (replacing `supersedes`); facts no longer proposed are skipped |
| `replace` | `memory_id` (a proposal), `old_id`, `labels?` | `{memory_id}` (the accepted copy) | SPEC-09 §7b.1: accepted with `provenance.supersedes = old_id`; the old one forgotten (`reason: relabel`) |
| `rerequest` | `request_id, labels[]` | `{completed}` or `{completed: false, request_id}` | SPEC-09 §8b.5 (ADR-0026): after "not sensitive", complete the waiting call if the agent holds `labels` (decided `resolved: true`, no grant), else replace the request with one for the labels it lacks |
| `corrections` | — | `{ready_to_sensitive, ask_to_sensitive, not_sensitive}` | SPEC-09 §6: counts only (ADR-0024 §6) |
| `reject` | `memory_id` | `{}` | SPEC-05 |
| `clear_rejected` | — | `{cleared}` | SPEC-05 |
| `attribution_get` | `origins[]` (≤ 1000; 1–256 chars, no control chars) | `{decisions: {origin: {tag, name?}}}` (stored ones only) | SPEC-05b review (ADR-0016 §5) |
| `attribution_set` | `decisions[]` (≤ 1000): `{origin, tag: me\|other\|roleplay, name?}` (`name` only with `other`, ≤ 64 chars) | `{saved}` | SPEC-05b review (ADR-0016 §5) |
| `clear_attribution` | — | `{cleared}` | SPEC-05b review (ADR-0016 §5) |
| `owner_names_get` | — | `{names}` | SPEC-09 §7 |
| `owner_names_set` | `names[]` (≤ 8, each 1–64 chars with a letter; `[]` deletes them) | `{names}` (cleaned) | SPEC-09 §7: sealed in the KeyStore namespace `owner`; no event; owner ledger entry `owner_names_set` with the channel marker (ADR-0023) |
| `relabel` | `memory_id, labels[]` (≥ 1) | `{memory_id}` (the new one) | SPEC-07 (ADR-0014) |
| `set_redaction` | `flagged[]` (≤ 256 strings, 1–256 chars), `shown_in[]?` (labels whose emails/phones are shown; protected labels refused) | `{flagged}` | SPEC-07 (ADR-0014); `shown_in` SPEC-07.2 (ADR-0020) |
| `lock` / `unlock` | — | `{locked}` | SPEC-07 (ADR-0014) |
| `flush` | — | `{ledger_seq}` | SPEC-06b |
| `status` | — | `{pid, version, protocol, uptime_secs, connections, idle_timeout_secs, ledger_seq, locked}` (`locked` since SPEC-07) | SPEC-06b |
| `shutdown` | — | `{}` | SPEC-06b |

Owner `hello`: `{"role": "owner", "client"?: "cli" | "app"}` (`client` additive since ADR-0018, default `cli`): the channel marked on the owner's lock, unlock and revoke ledger entries; the desktop app's short owner connections send `app`. Self-declared.

`DecidedRequest` = `{request, approved, grant_id?, ttl_secs?, labels?, scope, decided_at, channel?}`. `channel` (SPEC-07.1, additive) is where it was decided: `app` (an `app` connection's `decide`), `cli` (an `owner` connection), `system`; absent in records decided before.

- `Request = {request_id, agent, labels[], ops, ttl_secs, limits{rate_per_min?,count?,budget?}, reason?, at, contacts_hidden, matching[]}`. `reason` is the agent's text (or, for a request the door raised itself, "<agent> wants to read <labels>"): untrusted. `contacts_hidden` (SPEC-07.2, additive): a grant for these labels would hide emails and phone numbers (ADR-0020). `matching[]` (SPEC-09 §5, additive): ids of up to 5 locked facts the agent's search matched, the reason for the prompt; the app reads their text itself. `pending` lists only requests within their own TTL; a request superseded by a newer one from the same agent is announced as `decided` with `approved: false` (ADR-0019).
- `Decision = {"allow":{"ttl_secs"?,"labels"?}} | {"allow_once":{"labels"?}} | "deny"`. TTL can only shorten and labels can only narrow (a non-empty subset). `allow_once` is accepted only while the requesting door connection is open. It issues a session grant for `min(requested, 3600 s)` with the labels decided (ADR-0012, ADR-0014 §6).

## Events (app role)
```
← {"event":"request","request":Request}                  a request is waiting (sent once it is stored)
← {"event":"decided","request_id":"…","approved":true}   decided on any channel (SPEC-07)
← {"event":"lock","locked":true}                          locked or unlocked on any channel (SPEC-07)
```
Events can be missed under load. On (re)connect, `status` and `pending` give the current state. Clients ignore events they don't know.

## Ledger
Every owner op is an entry with actor `Member(owner)` (ADR-0011 §6). `lock`/`unlock` record ops 20 `Locked` and 21 `Unlocked`, and only when the state changes. While locked, every door `tools/call` is refused `locked` and recorded as `AccessDenied` (ADR-0014).
