# CLAUDE.md — working rules for Claude Code in this repo

Read `docs/NEVER-BREAK.md` and `docs/ARCHITECTURE.md` before any change. Specs live in `docs/specs/`, numbered; build them in order unless told otherwise.

## Non-negotiables
- Anything in NEVER-BREAK.md changes only via an ADR in `docs/adr/` with a migration path. Ask before touching: event schema, key envelope, ledger serialization, door tool schemas, Store trait, space model.
- Default deny in the door. A grant must exist for every read/write/act.
- No plaintext leaves the device except through a door response inside a grant.
- Every mutation is an event. No direct table writes from business logic.
- Both Store backends (SQLCipher, Postgres) must pass the same test suite. Business logic contains no backend-specific SQL.
- No vendor-specific code outside `import/` parsers and `adapters/`.
- Ledger write never blocks the door response; it is durable within the same transaction boundary.
- Local door call p95 < 100 ms. Add a benchmark when touching the door hot path.

## Engineering conventions
- Rust 2021, `cargo clippy -D warnings`, `cargo fmt`, tests required for every public fn in core/door/ledger.
- Crypto only via `ring`/`libsodium` bindings; never hand-roll primitives. Any new algorithm = new `alg` id in the envelope, never a replacement.
- Errors: `thiserror` in libraries, `anyhow` in binaries. No `unwrap()` outside tests.
- Logging: `tracing`. Never log payloads, labels' contents, keys or memory text — only ids, sizes, timings.
- Schema changes: bump `schema_version`, add a replay migration, add a fixture test from the previous version. Every schema bump freezes a fixture (`tests/fixtures/events_vN.json`, written by the new code through an `#[ignore]` generator) in the same commit as the bump; frozen fixtures are never regenerated.
- Commits: conventional commits. One spec = one PR.

## Product rules (copy, UX, docs)
- Never describe Tabelion as "a vault" or "storage" in user-facing text. It is the door and the record. Storage is the floor.
- No AI chat inside the app. It is infrastructure.
- Permission prompts are the brand moment: calm, explicit, two taps.
- Model-agnostic wording: "works with every model, owned by none".

## Process
- CI triggers (owner's decision 2026-11-13, CI cost): `ci` (Linux) runs on every PR push; `desktop-macos` runs on pushes to main and by hand only; `fuzz` runs nightly and by hand only. Build and test the desktop app locally on this Mac before each PR push (and say so in the PR description).
- **Before a merge**, `ci`, `fuzz` and `desktop-macos` must all be green on the PR's final commit, the last two triggered by hand on it: `gh workflow run fuzz.yml --ref <branch>` and `gh workflow run desktop-macos.yml --ref <branch>`. A spec is not done until those are green and every workflow on the merge commit is green too (`desktop-macos` runs on main after the merge). Check with `gh run list` before writing the report. Lint and test with the pinned toolchain (`rust-toolchain.toml`), never only with whatever `cargo` is on the PATH.
- Before reporting a spec (or any task) done, run `gh run list -L 5` (or `scripts/ci-status.sh`, which adds a verdict per run). **Any red on main is blocking**, including an older run you didn't cause: fix it or get it re-run green first, and say so in the report. A job cancelled before a runner picked it up (no step ran) is not a code failure; `retry-queued.yml` re-runs it, but it still blocks until green.
- At the end of each spec, write `docs/specs/SPEC-NN-REPORT.md`: what shipped, what deviated from spec and why, open questions. Keep it under one page.
- If a spec is ambiguous, implement the most conservative reading (least data exposed, least surface) and flag it in the report.
