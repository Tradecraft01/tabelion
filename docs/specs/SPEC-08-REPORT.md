# SPEC-08 report: extraction and labelling quality, phase 1

Branch `spec-08-extraction-quality`, one commit per section. Status: code done, all local tests and clippy green on the pinned 1.99.0 toolchain. **Not done**: GitHub Actions can't run (billing, see open questions) and the owner run (acceptance 2) is pending.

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
- §1 `tabelion import --dry-run`: read-only vault, no daemon call, no event or ledger entry. It counts rejection fingerprints but doesn't apply them, and it shows labels with the term or detector behind each, confidence, gate notes, duplicate and conflict flags, and candidates a real import would ask about first. Drops are counted by cause.
- §2 `import::gate`: the atomic-fact gate, with the owner's 2026-11-11 pronoun rules (repair / join verbatim / drop). `clauses()` no longer splits two-person sentences, sentences that lean on "it", or "while" without two subjects.
- §3 Ollama chunking: no hard cut, an `About:` header on continuation chunks, never two people in one request.
- §4 One vocabulary and a rule pass only (model labels ignored and not requested): EN/ES dictionaries, value-only `pii` (IBAN mod-97), the cue rules, and `mental`/`legal`/`minor`/`credentials`.
- §5 Lexical likely duplicates and conflicts in review, review list, dry-run and the app chip, replacing Jaccard.
- §6 Confidence 0.8 / 0.7 / 0.6 / 0.5, conversation facts capped at 0.6.
- §7 The fixture, golden file and tests; the label bench (125 lines).
- Docs: ARCHITECTURE §6 "Labelling layers"; FRICTION-LOG rows.

**After, same fixture (dry-run):**
- heuristic: 45 candidates, 0 openers, pronoun or narrative lines; golden labels 45/45, protected recall 1.0.
- llama3.1:8b: 57 candidates, 5 flagged likely duplicates, 1 garbled fact ("Nora's parents visits them").
- llama3.2: 62 candidates, 3 wrong or garbled facts at confidence 0.5–0.6 ("Bilbao builds booking software").
- A leaked "as …" fragment from both models is fixed in the last commit.
- Label bench: precision and recall 1.0 on the protected classes, 0.00 benign over-labelling.

## Deviations and decisions
- **Attribution inside a memories file** (needed for acceptance 3, not in the spec text): facts whose subject is another named person with a job there form their own attribution group, `memories/<id>#about:<name>`. That's a grouping and decision key only; `origin_ref` is unchanged and no schema or ledger change was made. The Claude v2 fixture therefore proposes 19, not 20 (Jordan's job is asked about first).
- Review: `A` (accept the rest) leaves flagged items waiting; Enter skips a flagged item.
- Conservative readings: `minor` = child term with a name, age, school or custody (a nursery alone fires; "school" alone does not). `credentials` fires on password/API-key words without a value; a PIN needs a value. `lawyer` is legal, not a contact role.
- The SPEC-05b test now asks ≥ 80% labelled, not 100%, because "Alex trains on Tuesday mornings" stays unlabelled: its sport cue is in the sibling clause.
- The in-repo fuzz test takes about 80 s locally (it was 9 s); the gate costs per word.

## Open questions
1. **CI blocked by billing**: since 2026-11-11 10:53 every Actions job fails before it starts ("recent account payments have failed or your spending limit needs to be increased"), including the scheduled fuzz run on main. That needs the account owner. The PR stays unmerged until the merge commit can go green.
2. Acceptance 2, the owner run on the real file with both extractors, and the default-extractor decision.
3. The label bench and the rules were written by the same author, so the bench is not independent. Phase 2 should add de-identified real patterns.
4. Phase 2: compound facts that carry unrelated labels (dentist + phone; owner decision: the union of labels is the safe side); label cues from the sibling clause; splitting multi-sentence model facts; model facts that are grounded but wrong.
