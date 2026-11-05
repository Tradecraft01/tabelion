# Friction log

Every stumble a real user hits, dated, with the spec that absorbs it. Never delete; mark fixed.

| Date | Friction | Spec | Status |
|---|---|---|---|
| 2026-11-03 | `.md` opened in Xcode on macOS; user didn't know how to read QUICKSTART | SPEC-06 §6 | fixed (SPEC-06) |
| 2026-11-03 | `~/.cargo/bin` not on PATH → `command not found: tabelion` | SPEC-06 §2 | fixed (SPEC-06) |
| 2026-11-03 | No way to list/see own memories (`list`/`show` missing) | SPEC-06 §1 | fixed (SPEC-06) |
| 2026-11-03 | Editing `claude_desktop_config.json` by hand in a huge file | SPEC-06 §2 | fixed (SPEC-06) |
| 2026-11-03 | Confusion between recovery code (12 words) and agent key | SPEC-06 §6 docs; app onboarding | docs and CLI wording fixed (SPEC-06); app has a recovery-code check in Settings (SPEC-07); first-run onboarding in the app still open (setup stays `tabelion init`) |
| 2026-11-03 | `--help` prints usage as an error | SPEC-06 §3 | fixed (SPEC-06) |
| 2026-11-03 | `<hex>` placeholder read as shell redirect | SPEC-06 §4, §6 | fixed (SPEC-06) |
| 2026-11-03 | Grant request "pending on your device" has no UI to approve | SPEC-07 §3 | fixed (SPEC-07, approval prompt in the menu-bar app; CLI path kept) |
| 2026-11-03 | Two permission layers (client's tool approval + Tabelion grants) not explained | SPEC-06 §6 | fixed (SPEC-06) |
| 2026-11-03 | Model searched Gmail when Tabelion was empty; no "what's available" summary | SPEC-04 `get_context_pack` v2 | open |
| 2026-11-04 | Daemon refused to start because `~/.tabelion` was group/world-readable; the client only showed "daemon did not start … chmod 700" | fix on main (daemon repairs a home the user owns, `init` creates it 0700, `doctor` predicts the decision) | fixed |
| 2026-11-04 | Every unsigned rebuild of `tabelion` re-triggers the macOS Keychain "allow access" prompt (the item's ACL is bound to the binary's signature) | `scripts/sign-cli.sh` after `cargo install`; `package-macos.sh` signs + notarizes with the Developer ID (env `TABELION_SIGN_IDENTITY`, `TABELION_NOTARY_PROFILE`) | fixed for signed builds (one last *Always Allow* after the first signed build) |
| 2026-11-04 | A Tabelion home on a long path fails with "socket: path must be shorter than SUN_LEN" (Unix sockets are capped at 104 bytes on macOS); found running the app against a temp home | fix on main: short per-home socket under `$TMPDIR` with a `door.sock` symlink in the home | fixed |
| 2026-11-04 | One `tabelion doctor` run on an unsigned rebuild raised four Keychain password prompts (it read the item for its own check, again to open the data, and again before owner calls) | fix on main: one read per process (cached, zeroized on exit); `keychain status` and doctor check trust without prompting; QUICKSTART explains one prompt per rebuild until signing (Phase 3) | fixed (prompting itself remains until signed builds) |
| 2026-11-04 | Launching the app after a rebuild still raises **two** Keychain prompts (app process + the daemon it spawns are both new unsigned binaries) | Developer ID signing + notarization in `package-macos.sh`, stable identifiers (`org.tabelion.desktop`, `org.tabelion.cli`) | fixed for signed builds; unsigned dev builds still ask once per program |
| 2026-11-04 | Claude Desktop did **not** call `request_grant` after a denial; it asked the user "want me to send the request?" (yesterday it sent it unprompted). No request → no prompt; user thought the app was broken | SPEC-04 tool descriptions: `request_grant` description should say "call this directly when a read is denied; the owner decides on their device"; denial response should include a hint to call it | open |
| 2026-11-04 | Pending requests from the pre-daemon door (SPEC-04, in-process) were lost when the daemon replaced it; Claude still referred to them as "pending" | expected one-off migration; add to ARCHITECTURE: requests persisted by daemon since SPEC-06b | closed (no action) |
| 2026-11-04 | Agent requested a 60-min TTL for a one-off question; prompt offers only Deny / Allow once / Allow for <TTL> | SPEC-07 v1.1: quick TTL chips on the prompt (10 min / 1 h / agent's ask); default suggestion = shortest sensible | open |
| 2026-11-04 | "Recent decisions" shows the decision but not **who/where** decided (app, CLI, system auto-lock) | SPEC-07 v1.1: actor/channel column from the record | open |
| 2026-11-04 | Expired 10-min `contact` grant from 2026-11-02 made the dentist search return nothing; nothing told the user a grant had expired | SPEC-07 v1.1: Agents screen shows expired grants; denial reason `grant_expired` distinct from `label_not_granted`; prompt hint | open |
| 2026-11-04 | `.md` docs still open in Xcode by default on macOS; user needed a hint to read QUICKSTART | README top: "open in any text editor or on GitHub" | open |
| 2026-11-05 | The `cargo install`ed CLI is unsigned, so every CLI command and every door launch re-triggers Keychain prompts; reviewing an import cost one prompt per `review reject` | `scripts/install-cli.sh` (install + Developer ID signing); Tabelion.app links its signed CLI as `~/.local/bin/tabelion`; `--install` points client configs at a signed binary; `doctor` warns on unsigned binaries; interactive `tabelion review` (one unlock per batch) | fixed |
