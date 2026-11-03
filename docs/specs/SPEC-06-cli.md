# SPEC-06 — CLI: first-run, visibility, client install

Crate: `crates/tabelion-cli`. Estimated: 3 days. Depends on: SPEC-04, SPEC-05. Driven by the day-2 manual test (2026-11-03).

## Scope
1. **Visibility.** `tabelion list [--labels a,b] [--pending]` (id prefix, labels, first 60 chars, provenance source); `tabelion show <id>`; `tabelion forget <id>`; `tabelion agents` (name, created, grants with remaining TTL); `tabelion grants [--agent X]`; `tabelion requests` (pending grant requests with reason/labels/ttl) + `approve <id> [--ttl]` / `deny <id>`.
2. **Client install.** `tabelion agent add <name> --install claude-desktop|cursor` writes/merges the MCP entry into the client's config using a JSON-aware merge (backup written first, `*.bak`); prints what it changed. `--print` shows the entry without writing. Detect PATH problems: if `~/.cargo/bin` isn't on PATH, warn with the one-line fix.
3. **Help and errors.** `--help`/`-h` and bare `tabelion` print usage to stdout, exit 0 (not as an error). Errors are one line, actionable, no stack traces. Colours only when stdout is a TTY.
4. **Ledger ergonomics.** `tabelion ledger export [--out file]` writes the pubkey to `<file>.pubkey` as well as stderr; `tabelion ledger verify [file]` wraps tabelion-verify using the stored pubkey; `tabelion ledger tail [-n 20]` prints a human table (seq, time, agent, op, labels count) — ids only.
5. **Doctor.** `tabelion doctor`: binary on PATH, Keychain item present, vault opens, head verified, each client config valid and pointing at the right binary and agent.
6. **Docs.** QUICKSTART rewritten against these commands: no hand-edited JSON, no placeholders that look like shell syntax, a note on the two permission layers (client's own tool approval vs Tabelion grants), "open .md in any editor". Verified by a fresh macOS user following it without help.

## Acceptance
- Integration tests drive the CLI binary for every command.
- `--install` round-trips: install → doctor OK → uninstall restores backup.
- QUICKSTART followed start to finish by one person other than the author.
