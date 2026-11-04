# Friction log

Every stumble a real user hits, dated, with the spec that absorbs it. Never delete; mark fixed.

| Date | Friction | Spec | Status |
|---|---|---|---|
| 2026-11-03 | `.md` opened in Xcode on macOS; user didn't know how to read QUICKSTART | SPEC-06 §6 | fixed (SPEC-06) |
| 2026-11-03 | `~/.cargo/bin` not on PATH → `command not found: tabelion` | SPEC-06 §2 | fixed (SPEC-06) |
| 2026-11-03 | No way to list/see own memories (`list`/`show` missing) | SPEC-06 §1 | fixed (SPEC-06) |
| 2026-11-03 | Editing `claude_desktop_config.json` by hand in a huge file | SPEC-06 §2 | fixed (SPEC-06) |
| 2026-11-03 | Confusion between recovery code (12 words) and agent key | SPEC-06 §6 docs; app onboarding | docs and CLI wording fixed (SPEC-06); app onboarding open (SPEC-07) |
| 2026-11-03 | `--help` prints usage as an error | SPEC-06 §3 | fixed (SPEC-06) |
| 2026-11-03 | `<hex>` placeholder read as shell redirect | SPEC-06 §4, §6 | fixed (SPEC-06) |
| 2026-11-03 | Grant request "pending on your device" has no UI to approve | SPEC-07 §3 | open; CLI path `tabelion requests`/`approve`/`deny` added in SPEC-06 |
| 2026-11-03 | Two permission layers (client's tool approval + Tabelion grants) not explained | SPEC-06 §6 | fixed (SPEC-06) |
| 2026-11-03 | Model searched Gmail when Tabelion was empty; no "what's available" summary | SPEC-04 `get_context_pack` v2 | open |
| 2026-11-04 | Daemon refused to start because `~/.tabelion` was group/world-readable; the client only showed "daemon did not start … chmod 700" | fix on main (daemon repairs a home the user owns, `init` creates it 0700, `doctor` predicts the decision) | fixed |
| 2026-11-04 | Every unsigned rebuild of `tabelion` re-triggers the macOS Keychain "allow access" prompt (the item's ACL is bound to the binary's signature) | Phase 3 (signed builds; SPEC-07 §10 packaging) | open |
