# SPEC-05b report — Import v2

Status: **approved** (review 2026-11-10), review additions below, merged into `main` (`--no-ff`). ADR-0016 **accepted** (§5–6 added at review). Workspace `cargo test`: 335 passed / 0 failed / 15 ignored (pinned 1.99); desktop crate 10 passed. `clippy -D warnings` and `fmt --check` clean.

## What shipped
- **Input** (`import::read_any`, `import::v2`): manifest, its folder, a zip of the parts (nested, ≤ 512 MiB each), a single part, or a v1 export. Only `memories` (and `conversations-*` with `--conversations`) are opened; the other categories are counted, never read (the fixture's "Secret Corp" sentinel never appears).
- **Memories first**: `Extractor` trait; `HeuristicExtractor`; Ollama adapter (CLI `adapters/`, loopback only, grounded facts only). Provenance `import:claude:memories`, `origin_ref: memories/<id>`, `derivation: memories_v1/<extractor>`.
- **Conversations** (`--conversations`): no role-play, drafted text, transient states or openers.
- **Attribution**: grouped by origin; employer/profession conflicts flagged; asked on a TTY (m/o/p/d), held back off one, `--tag` decides; non-owner groups dropped before reaching the daemon; review **t**.
- **Sensitivity**: `SensitiveLabeler` (`pii` detector); review groups by most sensitive label, A/R per group, `reject-all --label`.

## Review additions
1. **Real manifest schema** (`{instructions, created_at, total_files, data_files[{batch_index, export_url, category, part, filename}]}`): `manifest_parts()` reads `data_files[].filename` (tolerant list kept; `export_url` never fetched). The generator emits exactly that shape; parts are now `<category>-NNN.zip` (`conversations-000.zip`, …). Schema noted in SPEC-05b §1.
2. **Attribution decisions persist**, sealed in the KeyStore namespace `attribution`, key `<space>/<SHA-256(domain ‖ origin)>` (the origin id isn't stored; the name for "another person" is inside the envelope). Daemon owner ops `attribution_get|set`, `clear_attribution` (ipc.v1.md, additive). `--tag`, the prompt and review **t** store; re-imports apply stored decisions without asking, and the summary still says "3 about Jordan" plus "decided in an earlier import". `tabelion review clear-attribution --yes` resets. Tests: door (sealed, replaced, validated, cleared), CLI (re-import drops without asking; cleared → held back again; review **t** remembered across `clear-rejected`).
3. **v1 conversations are opt-in** (`--conversations`), as for v2. By default a v1 export gives only its memory section (ChatGPT `memories.json`); of `conversations.json` only the head is read, to detect the vendor. A v1 Claude export has none, so it says "no saved memories" and points to `--conversations`. QUICKSTART, README and the CLI tests updated; with `--conversations`, v1 output is unchanged.
4. **ROADMAP v0.2**: non-owner material from shared-account imports goes to a separate space (Family). v0.1 summary reports count and name.

## Deviations (conservative readings)
1. **No ledger entry for attribution decisions or their clearing**: a new ledger op would extend the frozen op table (NEVER-BREAK §3). They are import bookkeeping, like rejection fingerprints (whose *clearing* does have op 19). Easy to add later as op 22 if you want it audited.
2. **Unkeyed origin hash** (SHA-256 with a domain prefix): a keyed one would need a new HKDF info string (key hierarchy, NEVER-BREAK §2). Origins are random conversation UUIDs.
3. Part file names other than `conversations-000.zip` are assumed (`memories-000.zip`, …); classification is by prefix, so bare `memories.zip` still works.
4. From the first report, still valid: non-owner material is dropped, not stored; attribution asked during `import`; no Apple Foundation Models adapter.

## Not verified here
- No live Ollama run (adapter tested against a fake loopback server).

## Open questions
1. Should attribution decisions (and `clear-attribution`) be ledger entries (new op)?
