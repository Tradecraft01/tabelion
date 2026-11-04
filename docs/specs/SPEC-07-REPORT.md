# SPEC-07 report — Desktop app v1: menu bar, approval prompt, record

Status: on `spec-07-tray-app`, **not merged, awaiting review**; ADR-0014 *proposed*. Workspace `cargo test` 295 passed / 0 failed / 15 ignored; `clippy -D warnings` and `fmt --check` are clean (pinned 1.99). CI runs Linux (whole workspace, app included) and a macOS job for the app.

## What shipped
- **`apps/desktop`**: Tauri 2.12, plain HTML/CSS/JS, strict CSP. Agent text is only ever a text node. The library `tabelion_desktop` holds everything but drawing; `main.rs` is the shell. The app is a daemon client: one `app` connection for events, owner connections for writes, and a read-only vault for its screens.
- **Menu bar** (no Dock icon, `LSUIElement`): a badge with the number waiting; menu Requests (n), Agents, Record, Context, Settings…, Lock/Unlock…, Quit.
- **Approval prompt** (primary screen): opens by itself. It shows the agent, its reason, what it could do, label chips (tap to leave one out) and the TTL and limits. Buttons **Deny · Allow once · Allow for <TTL>**. Nothing is pre-selected, Enter does nothing, and clicks are ignored for 700 ms after it appears (click-through guard). A CLI decision closes it.
- **Unlock and lock**: Keychain, else passphrase. Auto-lock after 60 min with no keyboard/mouse input (macOS `HIDIdleTime`) and on sleep; both configurable.
- **Screens**:
  - Requests: waiting and recent decisions.
  - Record: "This week: N agents, N reads, N actions, N denied", a day × actor table, entry ids/op/time, Verify, Export.
  - Context: by label, with who can read each; relabel; forget in two taps; the review queue (accept/relabel/reject); Import.
  - Agents: grants with time left and usage, revoke, install into Claude Desktop/Cursor.
  - Settings: lock, launch at login, redaction strings, Markdown export, recovery-code check.
- **Daemon (ADR-0014)**: refusal `locked`, checked before identity, grants or arguments and recorded; 0.57 µs per call (bench), search unchanged. Persisted as `<home>/locked`. Additive ipc: `lock`, `unlock`, `relabel`, `set_redaction`, `status.locked`, events `decided` and `lock`. CLI `tabelion lock|unlock`; doctor shows it.
- **Packaging**: `package-macos.sh` bundles the CLI into the .app, signs and notarizes when credentials are set, and builds the .dmg (unsigned run here: OK, 19.5 MB). A Homebrew cask whose zap never touches `~/.tabelion`. No auto-update.

## Acceptance
- **Day-2 scenario** (`tests/app_flow.rs`, real daemon and socket, an agent speaking MCP): request `contact` → app event in 0.2–0.4 ms → Allow 10 min → search succeeds → the record has the agent, read, request, refusal and owner approval. Live on this Mac with a real `tabelion door`: the prompt came up on screen and both requests were approved through *Allow for 10 min*, about a minute after each was made, apparently by someone at this Mac (I can't see or click the screen). **Not tried with the real Claude Desktop**: please run it once.
- **App closed**: the request stays pending, `approve` works, and a relaunched app shows it decided.
- **No memory text in the record view**: asserted on the serialized views.
- **Lock**: every call answers `locked`, one entry each; a daemon started on a locked home starts locked.

## Deviations (conservative readings)
1. Spec §9 (door → app socket) is replaced by SPEC-06b's daemon socket, as directed. With the app closed, requests stay pending.
2. **Edit = relabel only** (forget `reason: relabel` + copy with `supersedes`). Editing text needs `ForgetReason::Edit`, a schema bump. Add it?
3. **Allow once** grants the labels as asked (`AllowOnce` has no labels), so it is disabled once labels are narrowed. An optional field would be additive.
4. Redaction "patterns" are literal strings (`redaction.flagged`), not regexes.
5. Allowing and owner writes need the app unlocked; Deny never does. Import and install run the bundled CLI.
6. **Unsigned and not notarized** (no Developer ID here). The Keychain prompt reappears after every rebuild (friction log, Phase 3).

## Before this branch, on main (79f2882, CI green)
`init` creates the home 0700 and `keyfile.json` 0600. The daemon repairs an open home it owns (and logs it); it refuses only when another user owns something in it. `doctor` reports the same decision.

## Open questions
1. Should lock and unlock be ledger ops? Today the record shows only the refusals.
2. Is 60 min the right auto-lock default? After it, agents are refused until the owner unlocks.
3. With the app closed nothing auto-locks. Should the daemon enforce it?
4. First-run setup is still `tabelion init`.
5. Long home paths exceed the 104-byte socket limit (friction log).
