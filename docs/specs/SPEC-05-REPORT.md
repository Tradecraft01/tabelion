# SPEC-05 report — Import: ChatGPT and Claude exports → review queue

Status: implemented on `spec-05-import`, **not merged, awaiting review**. Built after SPEC-06/06b as directed, so writes go through the daemon. Workspace `cargo test`: 269 passed / 0 failed / 13 ignored. `clippy -D warnings` (including `--features llm-labeler`) and `fmt --check` are clean.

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

## Deviations (conservative readings)
1. **The conversation id rides in `provenance.source`** (`import:chatgpt:<id>`), because `Provenance` has no field for it and adding one is an event-schema change (v5). Should it get its own field?
2. **Reject = forget** (crypto-shred), since there is no reject event (ADR-0010). As a result a rejected sentence **comes back on re-import**: its text is gone, so it can't be matched. A fix would keep a keyed hash of rejected texts; that is a new KeyStore record, so I'm asking first.
3. **Accept with other labels** = forget the proposal + propose and accept a copy (labels are sealed in the body; there is no relabel event). The memory id changes; provenance and confidence are kept.
4. Patterns add obvious variants (*I'm*, *I live in*, *I work for/as*). The ChatGPT memory section is read from `memories.json` / `memory.json` in the zip, which is my reading of "when present"; the official export format doesn't document it.
5. `accept-all` requires `--yes` off a TTY, and asks on one.

## Open questions
- Should near-duplicates of *pending* proposals also be flagged? Today it's only against accepted memories, as the spec says.
- Should import candidates get a lower ceiling than 0.8 when the owner has never reviewed anything from that source?
