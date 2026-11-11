# SPEC-08 report: extraction and labelling quality, phase 1

Branch `spec-08-extraction-quality`, PR #4. Status: code, review items 1–5 and the real-file reviews A–H and I–N done; local tests and clippy green on the pinned 1.99.0 toolchain. **Not merged**: waits for the owner's real-file run (acceptance 2) and green Actions.

## §0 Diagnosis (synthetic `memories_shape_v1`, before any change)
The 1,200-char cut was not the cause (0 hard cuts). Problem lines: heuristic 18/58 (`clauses()` 4, non-standalone source sentences 7, verbless list items 2, meta 5); llama3.1:8b 41/82 (connector splits and verbless pieces 17, bare pronouns 17, wrong 2, meta 5); llama3.2 20/26 plus a lost chunk (merged sentences 9, splits 3, pronouns 3, meta 5).

## What shipped
- §1 `import --dry-run`: read-only vault, no daemon call, no event or ledger entry; labels with the term or detector behind each, confidence, gate notes, duplicate/conflict flags, groups a real import asks about first; drops counted by cause.
- §2 `import::gate`, with the owner's pronoun rules (repair / join verbatim / drop). §3 Ollama chunking: no hard cut, `About:` header, never two people per request.
- §4 One vocabulary, rule pass only: EN/ES dictionaries, value-only `pii` (IBAN mod-97), cue rules, `mental`/`legal`/`minor`/`credentials`. §5 Lexical likely duplicates and conflicts. §6 Confidence 0.8/0.7/0.6/0.5, conversations capped at 0.6. §7 Fixture, golden file, label bench (125 lines).

**After review I–N (dry-run on both synthetic fixtures; `v2` has the real export's shape):**
| | v1: candidates / golden recall / sentences accounted / problem lines | v2: candidates / golden recall / sentences accounted / problem lines |
|---|---|---|
| heuristic | 47 / 47 of 47 / 52 of 52 / 0 | 27 / 27 of 27 / 25 of 25 / 0 |
| llama3.1:8b | 64 / 30 of 47 / 50 of 52 (2 listed "not extracted") / 1 | 37 / 14 of 27 / 24 of 25 / 1 ("The older one plays basketball…") |
| llama3.2 | 61 / 28 of 47 / 52 of 52 / 3 ("Bilbao builds booking software"…) | 27 / 14 of 27 / 22 of 25 / 2; 3 "John Doe" facts dropped as "name not in the text" |
Golden recall uses the fixture test's rule (same text after normalising, or token Jaccard ≥ 0.8): the models split finer than the golden, so their atomic versions count as missed. No candidate opens with a pronoun, a possessive, a connector or a lowercase letter in any column. Label bench (157 lines): protected recall and precision 1.0, benign over-labelling 0.00.

## Review items (2026-11-11)
1. **`#about:<name>`**: only its hash reaches KeyStore names, the ledger and tracing; no change needed. Tests: `tabelion-door/tests/about_key.rs` (capturing subscriber) and the CLI test (ledger export, `daemon.log`, origin).
2. **SPEC-05b test**: exactly two lines may stay unlabelled: "Alex trains on Tuesday mornings" and "Alex speaks Spanish, Basque and English" (no label for languages; the first report missed it).
3. **Fuzz test** 9.4 s (f88c97f) → 80–143 s (f1551b8) → 42 s: not the duplicate check (never called there) but a 3× larger seed and per-fact gate/detector work, all linear. Fixed: dictionary indexed by first word (5×), `Doc::locate` by word, a redundant health scan, `opt-level = 1` for `tabelion-core` under `cargo test`. The duplicate check *was* quadratic in review/dry-run/app: now `LikelyIndex` (≥ 2 shared content words, also in `likely_duplicate`, §5); 5,000 candidates < 2 s is a test (0.14 s).
4. Model columns re-run: table above.
5. **CI trim**, minutes per run (job time; macOS billed 10×):
| workflow | before: runs per PR push / per run | after: runs per PR push / per run |
|---|---|---|
| ci | 2 (push + PR) / 12.5–16 min | 1 / 6.4 min warm cache (4f86545; 14.5 min the first, cold run) |
| desktop-macos | 2 / ~3 min macOS | 0 unless `apps/desktop/**`, packaging or its workflow (or by hand) / 3 min |
| fuzz | 1 per PR push + every push to main / ~16 min (2 jobs) | 1 only if core `import/` or `fuzz/` / ~4.3 min (2 jobs, build cached) |
| retry-queued | 1 per non-green run / ≤ 1 min | only for cancelled runs |
A typical PR push goes from ~45 Linux + 6 macOS minutes (≈ 105 billed-equivalent) to one ci run. Also: a PR's superseded runs are cancelled; each push to main has its own concurrency group keyed by commit (until 2026-11-11 they shared one, and a later push replaced an earlier commit's pending run: dcb77aa's ci was cancelled, then re-run); `rust-cache`, the fuzz build cached per target, the apt step bounded at 8 min. CLAUDE.md: every workflow that ran is green, and desktop-macos green on main after the merge.

## Real-file review A–H (2026-11-11, run 1)
Rules now in SPEC-08 §2 (8–10), §3, §4: document subject across paragraphs (A), no possessive or lowercase opening (B), proper names and trading (C), the subject treated as you (D), every drop listed (E), narrative kept at 0.4 (F), fixture v2 (G), no unsendable Ollama piece and per-chunk fallback (H). Deviations: an unresolvable whole sentence opening with a possessive is joined like a bare pronoun, not dropped; a sentence repairs from, and joins, its predecessor as repaired; options/shares/acciones/opciones need a trading cue; review sorts narrative by its 0.4 (no marker without a schema change). Known loss on v1: "Su hermana pequeña vive en Donostia…" (its paragraph names her son Unai; the sentence before it has no subject).

## Real-file review I–N (2026-11-11, run 2)
**I** no silent loss: long sentences split at their structure, else `[long]` ≤ 600 at 0.5, else listed "too long"; every sentence read accounted for, for any extractor ("not extracted" otherwise), tested; the summary prints "N sentences read, M accounted for". **J** only subjects and kin/role-marked names are another person. **K** name masking for protected labels only. **L** leave, mood and work terms. **M** a conflict needs differing values on both sides. **N** fixture v2 extended. Added while measuring: a model fact naming someone absent from the file is dropped ("name not in the text"); a glued "Heading:" is stripped; ~46 more English verbs.

## Real-file review O–Q (2026-11-11, run 3: 24/24 sentences accounted for)
- **O** A hyphenated word with a lowercase part ("Career-strategy", "Work-related") is never a name: no "name not in the text" drop, no other person for rule A; such sentences pass unchanged (the second as narrative). **P** Long sentences are never stitched: a piece is one contiguous span, at most with its subject carried, so lists are not split (kept whole, `[long]`); the gate rejects a malformed verb group ("was which", "continued later having"). **Q** health: breastfeeding, fever, vaccination, congestion (not traffic or network), postpartum, prenatal, contractions, labour induction, newborn care (ES too); "worked through/on" no longer `work`, "works/worked at|for|as" does; a quoted name or "Name (an … app|service|tool|product)" gives `projects`. Fixture v2 holds all these shapes (31 golden facts, 30/30 sentences accounted for).

## Open questions
1. Acceptance (replacing "≥ 20 clean facts"): on the owner's file, sentences read = accounted for, 0 wrong drops, 0 fragments, labels right ≥ 85 %, 0 missed duplicates, every mood or health line with its protected label; and the default-extractor decision.
2. CI: on 2026-11-11 the runners could not resolve the Ubuntu mirrors for over an hour (two attempts on f400337 failed in the apt step, no code ran); 008ef9f was green once they recovered.
3. The label bench and the rules have one author; phase 2 should add de-identified real patterns.
4. Phase 2: compound facts with unrelated labels (union of labels kept), cues from a sibling clause, a "languages" label or not, model facts grounded but wrong, an unsplit sentence kept beside its joined pair (flagged as a likely duplicate today).
