# SPEC-08 report: extraction and labelling quality, phase 1

Branch `spec-08-extraction-quality`, PR #4. Status: code and review items 1–5 done; local tests and clippy green on the pinned 1.99.0 toolchain. **Not merged**: waits for the owner's real-file run (acceptance 2) and green Actions.

## §0 Diagnosis (synthetic `memories_shape_v1`, before any change)
The 1,200-char cut was not the cause: **0 hard cuts** (longest sentence 209 chars; every chunk ended at a sentence end).
| problem lines by cause | heuristic | llama3.1:8b | llama3.2 |
|---|---|---|---|
| candidates | 58 | 82 | 26 |
| model split at a connector / verbless piece | – | 13 / 4 | 3 / 0 |
| model bare-pronoun subject | – | 17 | 3 |
| model fact grounded but wrong | – | 2 | 0 |
| model merged 2–3 sentences | – | 0 | 9 |
| `clauses()` (lost referent ×2, missed "while", wrong subject carried ×1) | 4 | – | – |
| source sentence not standalone ("She…", "Nació…", "Y también…") | 7 | – | – |
| list item without a verb | 2 | – | – |
| narrative/meta line | 5 | 5 | 5 |
| **total** | **18** | **41** | **20 + a lost chunk** |

## What shipped
- §1 `import --dry-run`: read-only vault, no daemon call, no event or ledger entry; labels with the term or detector behind each, confidence, gate notes, duplicate/conflict flags, groups a real import asks about first; drops counted by cause.
- §2 `import::gate`, with the owner's pronoun rules (repair / join verbatim / drop). §3 Ollama chunking: no hard cut, `About:` header, never two people per request.
- §4 One vocabulary, rule pass only: EN/ES dictionaries, value-only `pii` (IBAN mod-97), cue rules, `mental`/`legal`/`minor`/`credentials`. §5 Lexical likely duplicates and conflicts. §6 Confidence 0.8/0.7/0.6/0.5, conversations capped at 0.6. §7 Fixture, golden file, label bench (125 lines).

**After, same fixture (dry-run, re-run after the "as" fix):**
| | candidates | golden recall | problem lines | likely dups flagged |
|---|---|---|---|---|
| heuristic | 45 | 45/45 | 0; golden labels 45/45 | 0 |
| llama3.1:8b | 56 | 32/45 | 1 garbled ("Nora's parents visits them") | 5 |
| llama3.2 | 61 | 31/45 | 3 at 0.5–0.7: "Bilbao builds booking software", "Nora's parents visits them", "Nora redesigned that flow" | 3 |
Golden recall uses the fixture test's rule (same text after normalising, or token Jaccard ≥ 0.8), so a model's reworded or split version of a golden fact counts as missed. No connector, pronoun or meta opener left in any column. Label bench: protected recall and precision 1.0, benign over-labelling 0.00.

## Review items (2026-11-11)
1. **`#about:<name>` key**: verified, no change needed. The door hashes every origin (KeyStore record name `<space>/<SHA-256 hash>`, value sealed; `AttributionSet.content_hash` = the digest). Tests: `tabelion-door/tests/about_key.rs` (KeyStore names and values, ledger as JSONL/CSV/CBOR, and every span and event field through a capturing global subscriber) and the CLI test (ledger export, `daemon.log`, `show` origin = `memories/shape`).
2. **SPEC-05b test**: exact allowed set, two lines: "Alex trains on Tuesday mornings" (sport cue in the sibling clause) and "Alex speaks Spanish, Basque and English" (no canonical label for languages; unlabelled before SPEC-08 too; the first report missed it).
3. **Fuzz test**: the cause was not the duplicate check (the fuzz test never calls it). The new 5 kB seed makes inputs ~3× larger, and the gate and detectors add per-fact work. Fixed waste: dictionary terms indexed by first word (labeler pass 5× faster), `Doc::locate` indexed by word, `health`'s second dictionary scan skipped when nothing matched, and `tabelion-core` built at `opt-level = 1` under `cargo test` only. Wall time, same machine, `cargo test --test import_fuzz`: 9.4 s before SPEC-08 (f88c97f), 80–143 s as first pushed (f1551b8), 42 s now; the remaining 4× is the larger seed and the per-fact gate and detectors, all linear. The duplicate check *was* quadratic where it is used (review, dry-run, app): now `LikelyIndex`, compares only facts sharing ≥ 2 content words (that rule also added to `likely_duplicate`, SPEC-08 §5 updated); 5,000 candidates in < 2 s is a test (0.14 s here; it compares the counts the index already holds, no set intersection).
4. Model columns re-run: table above.
5. **CI trim**, minutes per run (job time; macOS billed 10×):
| workflow | before: runs per PR push / per run | after: runs per PR push / per run |
|---|---|---|
| ci | 2 (push + PR) / 12.5–16 min | 1 / measured on the batch run |
| desktop-macos | 2 / ~3 min macOS | 0 unless `apps/desktop/**`, packaging or its workflow (or by hand) / 2.5 min |
| fuzz | 1 per PR push + every push to main / ~16 min (2 jobs) | 1 only if core `import/` or `fuzz/` / ~21 min |
| retry-queued | 1 per non-green run / ≤ 1 min | only for cancelled runs |
A typical PR push (no app or parser change) goes from ~45 Linux + 6 macOS minutes (≈ 105 billed-equivalent) to one ci run. Also: a superseded PR run is cancelled, `Swatinem/rust-cache`, the fuzz build is cached per target (each job compiled for ~8–9 min before its 60 s run; a new nightly misses once a day), and the apt step is bounded at 8 min (two runs on 2026-11-11 crawled to the 60-min timeout on "Temporary failure resolving archive.ubuntu.com"). CLAUDE.md now says: every workflow that ran is green, and desktop-macos green on main after the merge.

## Open questions
1. Acceptance 2: the owner's run on the real file with both extractors, and the default-extractor decision.
2. The label bench and the rules have one author; phase 2 should add de-identified real patterns.
3. Phase 2: compound facts with unrelated labels (union of labels kept), cues from a sibling clause, a "languages" label or not, model facts grounded but wrong, an unsplit sentence kept beside its joined pair (flagged as a likely duplicate today).
