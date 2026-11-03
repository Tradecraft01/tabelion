# SPEC-07 — Desktop app v1: menu-bar presence, approval prompt, ledger view

App: `apps/desktop` (Tauri 2, Rust backend, minimal web UI). Estimated: 1.5 weeks. Depends on: SPEC-04, SPEC-06. Priority raised after the day-2 test: "pending on your device" currently leads nowhere.

## Principles
Infrastructure, not an assistant: no chat, no dashboards. Calm. The permission prompt is the brand moment. macOS first; Linux build must compile.

## Scope
1. **Menu-bar app** (no Dock icon by default): status icon; badge when requests are pending; menu: Requests (n), Agents, Record, Context, Settings, Lock, Quit.
2. **Unlock.** On launch, obtain the master key via `KeyProvider` (Keychain); if absent, passphrase prompt; auto-lock after N minutes (default 60) or on sleep (configurable).
3. **Approval prompt** (the core screen): fires when a `request_grant` arrives (door → app via local IPC, Unix socket under `~/.tabelion/`); shows agent, labels, ops, TTL, reason; buttons: **Allow for TTL** · **Allow once (this session)** · **Deny**; optional "narrow labels" chips. Decision becomes a `GrantIssued`/denied event; door proceeds. Never auto-approve. If the app isn't running, requests stay pending and the CLI `requests` works.
4. **Requests list.** Pending and recent decisions.
5. **Record view** (hero): "This week: N agents, N reads, N actions, N denied". Table by agent/day; click → entry details (ids, op, time; never memory text unless the owner opens the memory). Export and Verify buttons.
6. **Context browser.** List by label; show/edit/forget memory; review queue for proposed memories (accept/reject, edit labels). Import button (SPEC-05 pipeline).
7. **Agents.** List, grants with TTL, revoke, "install into client" (SPEC-06 --install).
8. **Settings.** Auto-lock, launch at login, redaction patterns, export all as Markdown, recovery code check.
9. **Door ↔ app IPC.** Door runs as a child of the client (stdio); for prompts it connects to the app's socket if present; falls back to pending state. Protocol versioned.
10. **Packaging.** Signed and notarized `.dmg`; Homebrew cask; auto-update off in v0.1 (manual).

## Out of scope
Sync, family UI, knowledge map, Windows, mobile.

## Acceptance
- Day-2 scenario end to end with the app: Claude Desktop requests `contact` → prompt appears within 1 s → Allow 10 min → next search succeeds → record shows all of it.
- App closed: request remains pending; `tabelion requests` + `approve` works; app on relaunch shows it as decided.
- No memory text appears in the record view by default.
- Lock: after lock, door calls fail closed (`locked`) and are recorded as such.
