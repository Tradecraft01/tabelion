# SPEC-08 report: extraction and labelling quality, phase 1

Branch `spec-08-extraction-quality`, PR #4. Status: code, review items 1–5 and the real-file review A–H done; local tests and clippy green on the pinned 1.99.0 toolchain. **Not merged**: waits for the owner's real-file run (acceptance 2) and green Actions.

## §0 Diagnosis (synthetic `memories_shape_v1`, before any change)
The 1,200-char cut was not the cause (0 hard cuts). Problem lines: heuristic 18/58 (`clauses()` 4, non-standalone source sentences 7, verbless list items 2, meta 5); llama3.1:8b 41/82 (connector splits and verbless pieces 17, bare pronouns 17, wrong 2, meta 5); llama3.2 20/26 plus a lost chunk (merged sentences 9, splits 3, pronouns 3, meta 5).

## What shipped
- §1 `import --dry-run`: read-only vault, no daemon call, no event or ledger entry; labels with the term or detector behind each, confidence, gate notes, duplicate/conflict flags, groups a real import asks about first; drops counted by cause.
- §2 `import::gate`, with the owner's pronoun rules (repair / join verbatim / drop). §3 Ollama chunking: no hard cut, `About:` header, never two people per request.
- §4 One vocabulary, rule pass only: EN/ES dictionaries, value-only `pii` (IBAN mod-97), cue rules, `mental`/`legal`/`minor`/`credentials`. §5 Lexical likely duplicates and conflicts. §6 Confidence 0.8/0.7/0.6/0.5, conversations capped at 0.6. §7 Fixture, golden file, label bench (125 lines).

**After review A–H (dry-run on both synthetic fixtures; `v2` has the real export's shape):**
| | v1 candidates | v1 golden recall | v1 problem lines | v2 candidates | v2 golden recall | v2 problem lines |
|---|---|---|---|---|---|---|
| heuristic | 46 | 46/46 | 0 | 17 | 17/17 | 0 |
| llama3.1:8b | 61 | 31/46 | 1 ("Nora's parents visits them") | 27 | 7/17 | 0 |
| llama3.2 | 66 | 28/46 | 3 at 0.5–0.7 ("Bilbao builds booking software"…) | 23 | 10/17 | 2 ("The older one plays basketball…", "The person had several one-off conversations…") |
Golden recall uses the fixture test's rule (same text after normalising, or token Jaccard ≥ 0.8): the models split finer than the golden, so their atomic versions count as missed. No candidate opens with a pronoun, a possessive, a connector or a lowercase letter in any column. Label bench (147 lines): protected recall and precision 1.0, benign over-labelling 0.00.

## Review items (2026-11-11)
1. **`#about:<name>`**: only its hash reaches KeyStore names, the ledger and tracing; no change needed. Tests: `tabelion-door/tests/about_key.rs` (capturing subscriber) and the CLI test (ledger export, `daemon.log`, origin).
2. **SPEC-05b test**: exactly two lines may stay unlabelled: "Alex trains on Tuesday mornings" and "Alex speaks Spanish, Basque and English" (no label for languages; the first report missed it).
3. **Fuzz test** 9.4 s (f88c97f) → 80–143 s (f1551b8) → 42 s: not the duplicate check (never called there) but a 3× larger seed and per-fact gate/detector work, all linear. Fixed: dictionary indexed by first word (5×), `Doc::locate` by word, a redundant health scan, `opt-level = 1` for `tabelion-core` under `cargo test`. The duplicate check *was* quadratic in review/dry-run/app: now `LikelyIndex` (≥ 2 shared content words, also in `likely_duplicate`, §5); 5,000 candidates < 2 s is a test (0.14 s).
4. Model columns re-run: table above.
5. **CI trim**, minutes per run (job time; macOS billed 10×):
| workflow | before: runs per PR push / per run | after: runs per PR push / per run |
|---|---|---|
| ci | 2 (push + PR) / 12.5–16 min | 1 / not yet measured (both runs hit the mirror outage) |
| desktop-macos | 2 / ~3 min macOS | 0 unless `apps/desktop/**`, packaging or its workflow (or by hand) / 2.5 min |
| fuzz | 1 per PR push + every push to main / ~16 min (2 jobs) | 1 only if core `import/` or `fuzz/` / ~21 min |
| retry-queued | 1 per non-green run / ≤ 1 min | only for cancelled runs |
A typical PR push goes from ~45 Linux + 6 macOS minutes (≈ 105 billed-equivalent) to one ci run. Also: superseded PR runs cancelled, `rust-cache`, the fuzz build cached per target, the apt step bounded at 8 min. CLAUDE.md: every workflow that ran is green, and desktop-macos green on main after the merge.

## Real-file review A–H (2026-11-11)
- **A** Document subject (SPEC-08 §2 rule 8): resolves he/she/they/his/her/their/él/ella/su across paragraphs and headings where a paragraph names no one else; a pronoun of the other gender (kin words, else the majority of opening pronouns) is not resolved. **B** No possessive or lowercase opening (rule 9). **C** Proper names masked for the dictionary; trading vocabulary (§4). **D** A memories file is never flagged; "Treating '<Name>' as you", `--tag` overrides; only other named people with a job are asked about. **E** The dry-run lists every dropped line with its cause. **F** Narrative kept, 0.4, `[narrative]`, last in its group (rule 10). **G** `memories_shape_v2` + golden. **H** No piece that can't hold a fact is sent; an invalid answer is retried with twice the cap, then that chunk goes to the heuristic (summary note, heuristic derivation); a larger model is named only when the one in use is small (§3).
- Deviations: a whole sentence opening with a possessive that can't be resolved is **joined** like a bare pronoun (rule 3), not dropped; a sentence repairs from, and joins, its predecessor **as repaired** ("El correo personal de Nora es … Nació el…"), since the raw "Su correo…" can no longer stand; options/shares/acciones/opciones need a trading cue (alone they label "shares a flat", "sus acciones en el equipo"), and bare `acciones` moved from the ES dictionary to that detector; review has no narrative marker without a schema change, so it sorts by its 0.4 (last among unflagged; the dry-run puts it strictly last); `extract2::Fact` gains `by` (in memory only).
- Known loss on v1: "Su hermana pequeña vive en Donostia…" is dropped. Its paragraph names Unai, and the sentence before it ("Nació el…") has no subject, so rules 1–4 give no antecedent. The owner may want rule 8 to apply to possessives in a paragraph whose only other people are the subject's own kin ("su hijo Unai").

## Open questions
1. Acceptance 2: the owner's re-run on the real file with both extractors, and the default-extractor decision.
2. CI: on 2026-11-11 the ubuntu-latest runners could not resolve the Ubuntu mirrors for over an hour (two attempts on f400337 failed in the apt step, no code ran). If it persists: pin `ubuntu-24.04` or cache the packages (owner's call).
3. The label bench and the rules have one author; phase 2 should add de-identified real patterns.
4. Phase 2: compound facts with unrelated labels (union of labels kept), cues from a sibling clause, a "languages" label or not, model facts grounded but wrong, an unsplit sentence kept beside its joined pair (flagged as a likely duplicate today).
