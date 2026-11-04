# SPEC-07 report — Desktop app v1: menu bar, approval prompt, record

Status: approved with changes (review below); ADR-0014 accepted; merged `--no-ff`. Workspace `cargo test` 297 passed / 0 failed / 15 ignored; `clippy -D warnings` and `fmt --check` are clean (pinned 1.99). CI runs Linux (whole workspace, app included) and a macOS job for the app.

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
- **Packaging**: `package-macos.sh` bundles the CLI into the .app. With a Developer ID identity it signs inside out (CLI as `org.tabelion.cli`, then the app; hardened runtime, secure timestamp; Tauri also signs its binary), notarizes the app and the .dmg with the notarytool profile, staples both and runs `spctl --assess`. Identity and profile come from `TABELION_SIGN_IDENTITY` (default: first "Developer ID Application") and `TABELION_NOTARY_PROFILE` (default `tabelion-notary`); `TABELION_NOTARIZE=0` signs only; nothing is committed. `scripts/sign-cli.sh` signs `cargo install`ed binaries so dev rebuilds keep Keychain trust. A Homebrew cask whose zap never touches `~/.tabelion`. No auto-update.

## Acceptance
- **Day-2 scenario** (`tests/app_flow.rs`, real daemon and socket, an agent speaking MCP): request `contact` → app event in 0.2–0.4 ms → Allow 10 min → search succeeds → the record has the agent, read, request, refusal and owner approval. Live on this Mac with a real `tabelion door`: the prompt came up on screen and both requests were approved through *Allow for 10 min*. **The owner confirmed clicking Allow on both prompts** (review item 7), so this is the intended path, not a bug. **Not tried with the real Claude Desktop**: please run it once.
- **App closed**: the request stays pending, `approve` works, and a relaunched app shows it decided.
- **No memory text in the record view**: asserted on the serialized views.
- **Lock**: every call answers `locked`, one entry each; a daemon started on a locked home starts locked.

## Review changes (2026-11-04)
1. ADR-0014 accepted. The protocol additions are documented in `docs/door/ipc.v1.md` (new reference; version unchanged), ADR-0009's reason list and the conformance README.
2. **Allow once with narrowed labels**: `{"allow_once":{"labels":[…]}}` (additive). The session grant and its decided record carry the narrowed set, and the ledger hash covers the labels granted. CLI `approve --once --labels`. Tested in the daemon tests.
3. **Lock and unlock are ledger entries**: ops 20 `Locked` and 21 `Unlocked`, actor owner, recorded only on a change. Codes are pinned by the serialization fixture test.
4. **Auto-lock**: 60 min away (default), plus on sleep and on **screen lock** (macOS I/O Registry `CGSSessionScreenIsLocked`; Linux logind `LockedHint`). Each is a separate setting.
5. Text editing is out of v0.1; ROADMAP v0.2 has "edit = new memory with supersedes".
6. `rebuild_10k`: the 2 s budget applies in release; debug gets 5 s.
7. The demo approvals were the owner's (above).

## Deviations (conservative readings)
1. Spec §9 (door → app socket) is replaced by SPEC-06b's daemon socket, as directed. With the app closed, requests stay pending.
2. **Edit = relabel only** in v0.1 (forget `reason: relabel` + copy with `supersedes`); text editing is on the v0.2 roadmap.
3. Redaction "patterns" are literal strings (`redaction.flagged`), not regexes.
4. Allowing and owner writes need the app unlocked; Deny never does. Import and install run the bundled CLI.
5. Signing and notarization landed after review (2026-11-04), from the owner's Developer ID; first run result below in *Signed build*.

## Signed build (2026-11-04)
First run of `package-macos.sh` on the owner's Mac: the CLI (`org.tabelion.cli`) and the app (`org.tabelion.desktop`) are signed with hardened runtime and a secure timestamp and pass `codesign --verify --deep --strict`. Apple accepted both notarizations (app ~1 h on a first submission, .dmg minutes), both are stapled, and `spctl --assess --type execute` on the .app says **accepted, source=Notarized Developer ID**; the .dmg passes `--type open` the same way. (`spctl` on the bare CLI says "not an app": expected for a command-line binary; its signature verifies.)

## Before this branch, on main (79f2882, CI green)
`init` creates the home 0700 and `keyfile.json` 0600. The daemon repairs an open home it owns (and logs it); it refuses only when another user owns something in it. `doctor` reports the same decision.

## Open questions (answered at review, 2026-11-04)
1. Auto-lock with the app closed: **yes**, the daemon enforces it with the same settings and defaults. Done on main: the presence code moved to `tabelion_door::presence`; the daemon checks at start and every 10 s while no app is connected; its locks are `System` entries.
2. First run: **`tabelion init` stays for v0.1**; app onboarding is v0.2.
3. Long home paths: **a short socket under `$TMPDIR` with a symlink in the home**. Done on main; clients follow the symlink.
