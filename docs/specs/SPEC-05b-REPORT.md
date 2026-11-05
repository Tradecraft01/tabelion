# SPEC-05b report — Import v2

Status: implemented on `spec-05b-import-v2`, **not merged, awaiting review**. Workspace `cargo test`: 330 passed / 0 failed / 15 ignored (pinned 1.99). `clippy -D warnings` and `fmt --check` clean. ADR-0016 **proposed**.

## What shipped
- **Input** (`import::read_any`, `import::v2`): manifest JSON (lists part zips by name or object), its folder, a zip of the parts (nested zips, ≤ 512 MiB each, else "unzip and import the folder"), a single part zip, or a v1 export (unchanged path). Conversations span parts in order; `conversations.json` and `conversations/<id>.json` both read. `light_metadata`, `projects`, `design_chats`, `claude_code_cloud`, `feedback` are counted, never opened (the fixture's "Secret Corp" sentinel in them never appears).
- **Memories first**: `Extractor` trait (core, no I/O); `HeuristicExtractor` (sentence + clause splitter with subject carry-over, abbreviation-aware); **Ollama adapter** in CLI `adapters/` (loopback-only HTTP, JSON mode, temperature 0, model from `TABELION_EXTRACT_MODEL` or the first installed). `--extractor auto` (default) falls back to the heuristic with a note. Model facts must be grounded (≥ 70 % content words in the source) and labels from the known set. Provenance `import:claude:memories`, `origin_ref: memories/<id>`, `derivation: memories_v1/<extractor>`.
- **Conversations** only with `--conversations`; excludes role-play conversations, drafted messages, transient states and openers; `derivation: conversations_v2/<extractor>`.
- **Attribution** (`import::attribution`): groups by origin; employer/profession slots; profile = memories file, else majority; flagged groups asked on a TTY (m/o/p/d), held back off a TTY, decided by `--tag REF=me|other:NAME|roleplay`. Non-owner groups are dropped before anything reaches the daemon. Review **t** rejects a conversation's waiting proposals.
- **Sensitivity**: `SensitiveLabeler` = keywords (+ inflections) + `pii` detector. Review session and `review list --by-label` group by most sensitive label; **A/R** (+ `y`) for the rest of a group; `review reject-all --label X`.
- **Daemon**: `import` item `derivation?`, `import:<vendor>:<part>` only with `origin_ref` (ipc.v1.md, additive).

## Acceptance (synthetic fixture `claude_v2/`, generator `make_fixture.py`, deterministic)
1. Memories facts → labelled candidates with the heuristic: **18/19 (95 %)**; the miss ("speaks Spanish, Basque and English") has no keyword label.
2. Mixed-person conversation flagged ("is a nurse (elsewhere: engineer)"; "works at hospital cruces (elsewhere: acme robotics)"); no other group flagged.
3. Non-owner material: held back by default, dropped with `--tag …=other:Jordan`, and rejected by review `t`; tests assert its texts never appear among the owner's proposals. A `=me` control imports them.
4. Transient, opener, drafted and role-play sentences yield nothing. Fuzz: 300k mutated inputs + 15k mutated zips, no panic.
5. v1 fixtures: same candidates and counts as before.

## Deviations (conservative readings)
1. **Non-owner material is dropped, never stored in a separate space**: creating spaces touches the space model (NEVER-BREAK §4). The name given for "another person" appears only in the summary.
2. **Attribution is asked during `import`**, not only in `review`: if flagged groups were proposed first, another person's facts would already be in the owner's space. `review` adds `t` for what slipped through.
3. **Apple Foundation Models: not built** (Swift-only framework; needs a helper). `auto` says so.
4. **v1 exports unchanged**: ChatGPT and v1 Claude conversations are still read by default with `extract_v1` (now labelled with `pii` too).
5. `import:claude:memories` follows your wording but extends ADR-0013's `import:<vendor>`; guarded as above (ADR-0016).

## Not verified here
- **No live Ollama run**: Ollama is installed but not serving and has no model; the adapter is tested against a fake loopback server. Please try `ollama serve` + `ollama pull llama3.2` + `tabelion import <folder> --extractor ollama` once.
- The manifest's real field names are a guess (tolerant parser); please check against the real `manifest.json`.

## Open questions
1. A space for other people's material (family member on a shared account), or drop forever?
2. Persist attribution decisions so re-imports don't ask again (sealed, KeyStore)?
3. Should v1 conversations also become opt-in (`--conversations`), as for Claude v2?
