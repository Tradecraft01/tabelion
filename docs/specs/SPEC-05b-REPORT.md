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
1. ~~No ledger entry for attribution decisions~~ — **decided 2026-11-10**: ledger ops 22 `attribution_set` (origin hash + tag marker, never the name) and 23 `attribution_cleared` (ADR-0018).
2. **Unkeyed origin hash** — **kept** (decision 2026-11-10); reasoning in SECURITY.md (random UUIDs, no text hashed, the ledger must stay verifiable without keys).
3. Part names other than `conversations-000.zip` are assumed — **decided 2026-11-10**: unexpected names are warned about and still opened (memories entries; conversations with the flag); a non-zip is skipped.
4. From the first report, still valid: non-owner material is dropped, not stored; attribution asked during `import`; no Apple Foundation Models adapter.

## After merge (2026-11-10)
- **Ollama adapter** (first real run failed with "zip: extractor: Resource temporarily unavailable (os error 35)"): on macOS a socket read timeout is EAGAIN, and the client gave up on it; the model list had only 800 ms. Reads now block in 5 s slices and retry EAGAIN/timeouts until a deadline (model list 20 s, generate 300 s), with "Loading the model … (the first answer can take a minute)" once, a clear "did not answer within N s" message, and "Ollama has no model X (ollama pull X)" on 404. Extractor errors are no longer labelled `zip:`. Tests with a slow fake server (1.2 s, 50 ms slices), a silent one, and a 404.
- **Ollama runaway generation** (second real run: "did not answer within 300 s"; Ollama's log showed llama3.2 generating 11,585 tokens with context shifts until cancelled): requests are now one per chunk (memories by paragraph, heading kept with it; conversations a few messages at a time; ≤ 1,200 chars, ~300 tokens), each with `num_predict` sized to its input (192–768), `temperature 0`, and `format` = the answer's JSON schema (Ollama ≥ 0.5, else `"json"`). Replies are streamed (NDJSON); reading stops when the JSON closes and aborts, dropping the connection, past the cap or on non-JSON output: "the model produced N tokens without a valid answer; try a larger model (ollama pull llama3.1:8b) or --extractor heuristic". Facts merge across chunks without repeats. The 300 s deadline stays as the backstop. `--verbose` prints per-request counts (chars in, prompt and output tokens, cap, seconds; never text). Tests: endless stream (cut at cap + 1), non-JSON output, per-chunk replies merged, chunking/caps, and the CLI `--verbose` line.
- **Failed import**: says "Nothing from this import was added. N older candidates are still waiting…" (or how many it added before stopping).

## Not verified here
- No live Ollama run in CI (fake loopback servers only). Please re-run `tabelion import ~/Downloads/claude-export --extractor ollama`.

## Open questions
None.
