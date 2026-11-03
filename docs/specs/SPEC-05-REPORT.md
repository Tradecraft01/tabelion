# SPEC-05 report — Import: ChatGPT and Claude exports → review queue

Status: approved with changes; changes below; merged (`--no-ff`). Built after SPEC-06/06b as directed, so writes go through the daemon. Workspace `cargo test`: 275 passed / 0 failed / 15 ignored (two more frozen-fixture generators). `clippy -D warnings` (including `--features llm-labeler`) and `fmt --check` are clean.

## What shipped
- **Parsers** (`tabelion-core::import::{chatgpt, claude}`) take a `.zip` (the `conversations.json` inside it, plus ChatGPT's `memories.json` when present) or a bare `conversations.json`, and produce `Conversation { id, title, ts, messages[{role, text, ts}] }`.
  - The format is auto-detected; `--from` overrides it.
  - ChatGPT keeps only the active branch (walking `current_node` → parents, cycle-safe).
  - Unknown fields are ignored. Malformed input is an explicit `ImportError` whose message never quotes the content.
  - Parsing streams one conversation at a time, so memory is bounded by the largest conversation. There is a 4 GiB decompression cap against zip bombs.
- **Extraction `extract_v1`** (deterministic) works on user messages only. It takes sentences beginning *I prefer / I live in / we live in / I work at·for·as* (0.7), *my … is·are* (0.6), and *I am / I'm* minus intentions and feelings (0.5), plus memory-section entries (0.8). It skips questions and code blocks. Hedges and very long sentences lose 0.2; confidence is clamped to 0.3–0.8.
- **`Labeler` trait**, implemented by `KeywordLabeler` over work, family, health, finance, contact, preferences and projects. `LlmLabeler` is a stub behind `--features llm-labeler`.
- **Review queue.** The CLI parses and extracts, then sends candidates to the daemon (owner op `import`, ≤ 1000 per call). The daemon drops exact duplicates of known memories (normalized text) and appends `MemoryProposed` with provenance `{source: import:<vendor>:<conversation id>, actor: owner-import, ts: message time, derivation: extract_v1}`, plus an owner ledger entry each.
  - `tabelion review [--label] [--from]` lists proposals with `dup?` (token Jaccard > 0.8 against accepted memories). That covers agent proposals too, closing the SPEC-06 gap.
  - `review accept <id> [--labels]`, `review reject <id>`, and `review accept-all --label X [--yes]`.

## Acceptance
- **Fixtures** (synthetic, `tests/fixtures/import/`): the ChatGPT zip gives exactly 8 candidates (5 from conversations, with the edited-away branch excluded, plus 3 memories); the Claude zip gives exactly 5. The bare JSON gives the same conversation candidates.
- **Fuzz:** 1,000,000 mutated inputs per parser plus 50,000 mutated zips, release build, no panic (ChatGPT 5.5 s, Claude 2.7 s). **Not with `cargo fuzz`**: this machine has Homebrew Rust with no rustup or nightly, and I didn't install a toolchain. The cargo-fuzz targets are committed in `fuzz/` (outside the workspace); the run used the stable in-repo mutation fuzzer (`tests/import_fuzz.rs`, `TABELION_FUZZ_ITERS=1000000`).
- **Nothing searchable until accepted:** tested in the vault (empty search), in the door (an agent granted the labels sees no proposals), and through the CLI with a real agent session (0 results, then exactly the 4 accepted).
- **Provenance on every accepted memory**, including relabelled ones (tested). **Size:** 50 MB parses and extracts in 0.60 s in release (budget 10 s).

## Review changes (2026-11-03; ADR-0013, event schema v5)
1. **Structured provenance.** `{source, actor, ts, derivation, origin_ref?, supersedes?}`; imports write `source: import:<vendor>` + `origin_ref: <conversation id>`. The `upcast_v4_to_v5` step splits the v4 joined string; snapshots written before v5 are split when loaded (tested). NEVER-BREAK §9 is updated. **Fixtures:**
   - `events_v4.json` was frozen by the v4 code *before* the bump (commit 7c8c5ca), with a v4 import string and a session grant.
   - `events_v3.json` was generated retroactively in a worktree of 9ac88de, the last v3 build (b91651a); its generator source is kept beside it.
   - `events_v5.json` is frozen in the bump commit.
   - Each one has a test replaying it under v5. CLAUDE.md now requires a fixture frozen in the same commit as every bump.
2. **Rejections.** `MemoryRejected` (proposed → status `rejected`, gone like forgotten) appends the event, deletes the object key and stores `HMAC-SHA-256(HKDF(space_key, "tabelion/v1/reject-hash"), normalize(text))` in the KeyStore namespace `rejected`, all in one transaction.
   - Import skips a match under any held key generation; still holds after rotation (tested).
   - `tabelion review clear-rejected [--yes]` resets.
   - Ledger ops 18 `MemoryRejected` and 19 `RejectionsCleared`, both pinned.
   - The new info string has a known-answer test cross-checked with Python `hmac`/`hashlib`.
3. **Relabel lineage.** The old memory's forget carries `reason: relabel`; the accepted copy carries `provenance.supersedes = old id`. `tabelion show` prints both.
4. **"Allow once" does not survive a daemon restart.** The decision is recorded in ARCHITECTURE §4 and in `tabelion --help` next to `approve --once`.
5. **CI fuzz job** (`.github/workflows/fuzz.yml`): ubuntu, nightly, `cargo fuzz run <target> -- -max_total_time=60` for `chatgpt` and `claude`, seeded from the fixtures, uploading artifacts on failure; on push to main, on PRs, and nightly. **Not run here** (no nightly locally); the fuzz crate compiles against the new code (`cargo check`).

## Deviations (conservative readings)
## Deviations (conservative readings)
1. ~~Conversation id in `source`~~ and 2. ~~reject = forget~~: replaced by the review changes above.
3. **Accept with other labels** still gives the accepted memory a new id (labels are sealed in the body); the lineage is now explicit (`supersedes`, `reason: relabel`).
4. Patterns add obvious variants (*I'm*, *I live in*, *I work for/as*). The ChatGPT memory section is read from `memories.json` / `memory.json` in the zip, which is my reading of "when present"; the official export format doesn't document it.
5. `accept-all` requires `--yes` off a TTY, and asks on one.

## Open questions
- The first run of the CI fuzz job will be its first real test; please check it once on GitHub.
- Should near-duplicates of *pending* proposals also be flagged? Today it's only against accepted memories, as the spec says.
- Should import candidates get a lower ceiling than 0.8 when the owner has never reviewed anything from that source?
