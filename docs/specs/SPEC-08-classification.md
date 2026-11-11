# SPEC-08 — Extraction and labelling quality (classification, phase 1)

Crates: `tabelion-core` (`import::extract2`, `import::labeler`, `import::sensitivity`, `import::dedup`, `vocabulary`), CLI (`import_cmd`, `adapters/ollama`, review). Estimated: 3–4 days. Depends on: SPEC-05b, SPEC-07.2 (vocabulary). Design: docs/PROTECTED-LABELS.md, ARCHITECTURE §6 (this spec adds the subsection "Labelling layers" there).

Rewritten 2026-11-11 from the extractor benchmark of 2026-11-10. The first draft (seven layers, 500-item benchmark, learning loop, two weeks) is now phase 2 at the end of this file. Phase 1 is what blocks the v0.1 share bar: an import whose review costs the owner under 15 minutes and leaves nothing sensitive unlabelled.

## Why (benchmark, same real memories file, owner-scored)
| | heuristic | llama3.1:8b | llama3.2 |
|---|---|---|---|
| candidates | 22 | 67 | 17 |
| clean standalone facts | ~18 | ~22 | ~5 |
| fragments / narrative | 4 | ~30 | ~12 |
| missed duplicates of accepted | ~2 | ~8 | ~4 |
| labels right | 15/22 | ~half | worse |

Heuristic stays the default extractor. A model is worth switching to only when it beats the heuristic on this table after the fixes below.

## Non-goals
No event-schema, ledger, door or Store change (no ADR expected; if one turns out to be needed, stop and ask). No embeddings or model dependency in the core. No learning loop. No app UI beyond what review already shows.

## 0. Diagnose before fixing (first commit, in the report)
The handoff attributed fragments ("and …") to 1,200-character cuts. The code says otherwise: `memory_chunks`/`pack` already cut at sentence ends, and `HeuristicExtractor` splits sentences into `clauses()`. Find the real source of each fragment class on the synthetic fixture (§7) before changing anything: clause splitting, model output, or a hard cut of a sentence longer than the chunk. Report the count per cause.

## 1. `tabelion import <path> --dry-run`
Reads, extracts, labels and de-duplicates exactly as a real import, proposes nothing, writes no event and no ledger entry. Ignores rejection fingerprints (says how many it ignored). Prints to the owner's terminal only: one line per candidate with text, labels, the term or detector that produced each label, confidence, and a duplicate/conflict flag with the id of the accepted memory; then a summary (candidates, dropped as malformed by cause, exact duplicates, likely duplicates, per-label counts). `--extractor` and `TABELION_EXTRACT_MODEL` apply. This is the measuring tool for the acceptance run and for every later extractor change. Nothing of it goes to `tracing`.

## 2. Atomic-fact gate (core, applied to every extractor's output)
`extract2::well_formed(text, parent_sentence) -> Result<String, Malformed>`, called in `memory_candidates` and `conversation_candidates` after `bounded`/`grounded`. A fact must:
- start with a subject: a capitalised name, "I"/"My"/"Mi"/"Yo", or a noun phrase; never a conjunction or connector (and, but, or, which, who, that, because, while, also; y, e, o, pero, que, porque, mientras, también) and never a bare pronoun (he, she, they, it; él, ella, ellos);
- contain a finite verb (extend `VERBS` with ES forms) and at least three content words;
- hold one statement: no dangling end (", and", ":", "such as", "including");
- not be a heading, meta or narrative line ("The user asked…", "In this conversation…", "Recently…/Recientemente…" time-bound states, list intros).
Repair before reject: a clause that fails only on its opening gets the subject of its parent sentence (`subject()`), once; if the repaired text is not grounded or still fails, keep the **unsplit sentence** when it passes the gate, else drop. Dropped facts are counted by cause in the summary. Rule: an unsplit sentence is better than a fragment.

Bare-pronoun and null-subject sentences (decided 2026-11-11 after the §0 diagnosis; "She is allergic to shellfish", "Nació el…", "Y también…"):
1. Antecedent = the subject of the nearest preceding sentence in the same paragraph, as that sentence stands after its own repair; never the paragraph's first sentence by default. A pronoun inside a sentence refers to that sentence's own subject. Superseded for the document subject by rule 8.
2. Repair only when unambiguous: exactly one named person appears in the antecedent sentence, the antecedent subject contains that person, and the pronoun agrees with it where the text tells us (she/he, ella/él; a plural pronoun or "it" is never repaired). Spanish null-subject openers follow the same rule; an opener with a clitic ("le gusta…") is not rewritten.
3. Ambiguous: join the sentence verbatim to its preceding sentence as one fact when the pair is ≤ 300 characters and passes the gate. Verbatim text, no invented attribution.
4. Otherwise drop, counted as "pronoun, no clear referent".
5. The clause subject repair uses the same test: a sentence that names more than one person is not split (no subject is carried to a clause about someone else), nor one whose later clause leans on an object pronoun ("…and avoids it"). "while"/"mientras" is a split point only when both sides have their own subject. Relative openers (which, who, that, que, donde) are never repaired.
6. Repaired facts have confidence 0.6 and the dry-run shows "subject repaired: <name>"; joined pairs 0.7, shown as "joined with the previous sentence".
7. The fixture's golden file has lines for each branch (repaired, joined, dropped), including a two-person paragraph whose right answer is "joined", and the Ane/Unai sentence kept unsplit.
8. **Document subject** (owner, 2026-11-11, after the real-file run; supersedes "never across paragraphs"). In a memories file the subject of the file's first sentence is the document subject. In any paragraph that names no other person (owner, review J: only a capitalised name that is a sentence or clause subject, follows a kinship or role word — wife, brother, friend, colleague, boss; mujer, hermano, amigo, jefe — or is referred to by a pronoun of the other gender; never a name after at/for/with/of/in, inside parentheses, or a known company, product or tool; a hyphenated word with a lowercase part, "Career-strategy", is never a name, review O), he/she/they/his/her/their/él/ella/su resolve to it across paragraphs and headings: "He…" → "<Name>…" (with "They work" → "<Name> works"), "His X…" → "<Name>'s X…", "Su X…" → "El/La X de <Name>…". A pronoun that disagrees with the gender the text gives the subject (its kin words, else the majority of its opening pronouns) is not resolved. A paragraph that names another person keeps rules 1–4.
9. **Openings** (owner, same day). A fact never opens with a possessive pronoun (his, her, their, its, su, sus) or a lowercase letter. Repair with rule 8 where it applies (or rules 1–2 for a possessive); otherwise keep the unsplit parent sentence; otherwise drop ("pronoun, no clear referent" / "lowercase opening"). A whole sentence that opens with a possessive and can't be repaired is joined like a bare pronoun (rule 3); a lowercase one is never joined.
10. **Narrative about conversations** ("Several one-off conversations covered…", "Separate sessions covered…", "<Topic> tasks appeared regularly", "In recent conversations…"): kept, marked `[narrative]`, confidence 0.4, listed last in its group. Other meta lines ("The user…", "…this account…", "asked about…", list intros, "Recently…") are still dropped. From conversations, narrative is dropped.
11. **Long sentences** (owner, review I). A sentence over 300 characters is split at its own structure: semicolons and ", and <verb>" with the subject carried; each piece must pass the gate (its opening is repaired as above). A piece is the subject plus one contiguous span of the source, never stitched (owner, review P): lists are not split, and a fact whose verb group is malformed ("was which", "continued later having") is not emitted. If no split passes, the whole sentence is kept up to 600 characters, marked `[long]`, confidence 0.5; over 600 it is dropped and listed "too long". Invariant, tested for any extractor: every sentence of the prose is a candidate, inside one, a repeat, or in the drop list; one an extractor skipped is listed "not extracted". The summary prints "N sentences read, M accounted for".

## 3. Chunking (Ollama adapter)
Never send a piece that can't hold a fact (owner, 2026-11-11, after a run died at request 10/11): a heading with nothing under it is left out; a chunk under 40 characters of text once headings are removed joins a neighbour about the same subject, or else is split by the heuristic extractor. A chunk whose answer is invalid or runs into the cap is asked once more with twice the cap, then split by the heuristic extractor; the import goes on and the summary says so ("1 of 11 chunks fell back to the heuristic extractor"). Facts from a fallback carry the heuristic's derivation. Only Ollama itself failing (unreachable, no such model) ends an import. A larger model is named only when the one in use is a small one.

Keep the sentence-boundary packing; remove the hard cut for a sentence longer than the chunk (send it alone, cap `num_predict` accordingly). Each chunk after the first of a paragraph is prefixed with a one-line context header ("About: <subject of the paragraph's first sentence>") that is excluded from grounding. Model facts go through §2 like any other. Paragraphs whose "About:" subjects differ are never packed into one request (a shared-account paragraph about another person goes alone).

## 4. Labels: one vocabulary, a separate rule pass
- One source of truth: `vocabulary::CANONICAL` (14 names). `extract2::KNOWN_LABELS`, the adapter's `LABELS` and the label list in both prompts are derived from it or deleted. `sensitivity::SENSITIVE` becomes the whole protected tier plus `contact`, most sensitive first: credentials, pii, minor, mental, health, legal, finance, family, contact.
- Labels come only from the rule pass (`SensitiveLabeler` and its detectors). Labels proposed by a model are ignored in phase 1 (half were wrong); the prompts stop asking for them, which also shortens the output. A candidate with no label stays unlabelled, which is owner-only (fail closed).
- Dictionaries per language, EN and ES from now, as versioned const tables (`labeler/en.rs`, `labeler/es.rs`); accents folded before matching.
- New detectors, minimal and deterministic: `mental` (therapy, therapist, psychologist, anxiety, depression, burnout; terapia, psicólogo, ansiedad, depresión), `legal` (lawsuit, court, contract dispute, lawyer as *my* lawyer; demanda, juzgado, abogado), `minor` (a child's name or age when a `family` child term is present, school, nursery; colegio, guardería, "años" next to hijo/hija), `credentials` (password, passcode, API key, token, recovery code, PIN followed by a value; contraseña, clave). `food` and `travel` get small maps (allergies stay `health`).
- Precision rules (the over-firing found on the real import):
  - `pii` only from a value, never from a word alone: an email, a phone, an IBAN, an ID number, a full date of birth, a street **with a number**. A town or region ("lives in Bilbao") is `contact`, not `pii`. Uppercase tickers and codes (AAPL, ES-2026, model numbers) are not IBANs: require a valid IBAN length for the country prefix and the mod-97 check.
  - `health` needs a medical or body term. Ambiguous words fire only with a cue in the same fact: "operation(s)" needs surgery/hospital/doctor nearby, else no label; "training/trains" needs gym/run/workout; fitness and wellness as a **business or product** (studio, opening, clients, pricing, franchise) is `work`/`projects`, not `health`. First-person body facts (gym routine, sleep, supplements, diet for a condition) remain `health`.
  - `finance` needs money, an instrument or an account: "credit" alone, "rent a car", "tax" in a product description do not fire.
  - `contact`: drop "number", "address", "@" and "live in" as bare triggers; fire on an email/phone value, or a named person or business with a role (dentist, landlord, school) plus a way to reach them or a place.
  - `preferences`: "like" as a comparison ("like a…", "looks like") does not fire.
  - Proper names (owner, 2026-11-11): dictionary words of the **protected** labels never match inside a capitalised multi-word name that is not at a sentence start ("the Sagrada Família", "the Museo de la Familia", "Hospital Cruces"); general labels (work, projects, preferences, food, travel, contact) still do, so "Territory Manager" gives `work` (review K). All-caps tokens are not name words.
  - Review Q: `health` adds breastfeeding, fever, vaccination/vaccine, congestion (not traffic or network), postpartum, prenatal, contractions, labour induction, newborn care (lactancia, fiebre, vacuna, posparto, prenatal, contracciones); "worked through" / "worked on …" do not give `work`, "works/worked at|for|as" do; a name in quotes or followed by "(an … service|app|tool|product)" gives `projects`.
  - Review L: paternity/maternity/parental leave (permiso/baja de paternidad, maternidad) → `family` + `work`; mood statements (discouraged, discouragement, burned out, overwhelmed, stressed; desánimo, desanimado, agobiado, quemado, with negatives for a physical burn) → `mental`; `work` adds worked, works at/for/in, professional background, role titles; trabajó, trabaja en.
  - `finance` trading vocabulary (same day): portfolio, broker/brokerage/bróker, ETF, P&L, lockup, cartera, "stock options", "opciones sobre"; calls/puts within three words of a ticker; position(s) within four words of a ticker; a broker's name (Interactive Brokers, DEGIRO, eToro…); options/shares/acciones/opciones only with a trading cue (a ticker, a trading word, or a company name after "de/of/in"), because alone they label "shares a flat", "two options for dinner", "sus acciones en el equipo".
  Each rule ships with positive and negative lines in the fixture (§6). When precision and protection conflict on an unambiguous sensitive term, protection wins.

## 5. Duplicates and conflicts
`dedup` gains `likely_duplicate(a, b)`: content words (stop words EN/ES removed, accents folded, plural folded), both sides ≥ 3 words, ≥ 2 content words in common, containment `|A∩B| / min(|A|,|B|) ≥ 0.75`. Many-to-many checks go through an index by content word, so a fact is compared only with facts sharing ≥ 2 content words (owner's review decision: 5,000 candidates de-duplicate in under 2 s). Guard: facts that differ in a number or in a negation are a **conflict**, not a duplicate ("has two children" / "has three children"), and are flagged as such. A conflict needs a value on both sides that the other lacks; a value present in one fact and absent from the other ("joined in 2021" / "joined in 2021 after five years") is a likely duplicate (owner, review M). Checked against accepted memories, against pending proposals, and within the batch across sources (memories file vs conversations vs ChatGPT). Exact duplicates are dropped as today; likely duplicates and conflicts are proposed, flagged with the other memory's id, and listed last in their review group with skip as the default action. This is lexical; it is called "likely duplicate", not "semantic", in code and copy. The Jaccard flag in review is replaced by it.

## 6. Confidence
No uniform value. Whole sentence kept verbatim 0.8; clause after subject repair 0.6; model fact that is a verbatim span 0.7; model fact that only passes grounding 0.5; conversation facts keep their v1 score capped at 0.6. Review lists lower confidence later within a group. The field's meaning is documented in ARCHITECTURE §6.

## 7. Fixtures and CI
- `crates/tabelion-core/tests/fixtures/import/memories_shape_v1.json`: synthetic, never real text, in the shape of a real Claude memories file: bold headings, 600–2,000-character paragraphs, compound sentences joined by "and/while/which", a list intro, ES and EN mixed, a shared-account paragraph about another person, and every trap in §4 (towns, tickers, "operations", a pilates studio as a business, "credit", "rent a car", "looks like").
- Golden file beside it: the expected facts and labels. Test: heuristic extractor on the fixture yields no malformed fact, ≥ 90 % of the golden facts, labels equal to golden on ≥ 90 % of facts, and every golden protected label present (protected recall 1.0 on the fixture).
- `bench/labels/seed.jsonl`: ≥ 120 synthetic labelled lines (ES/EN, at least 8 per protected label, at least 40 benign). CI test prints precision/recall per label and fails under protected-class recall 0.95 or over benign over-labelling 0.10. Phase 2 grows this file; it never shrinks.
- Ollama adapter tests with the fake server: context header not grounded against, fragments from the model dropped and counted, no label field requested.

## Acceptance
1. CI green on the merge commit (ci, desktop-macos, fuzz), tests above included.
2. Owner run, real memories file, `tabelion import <export> --dry-run` with the heuristic extractor, scored by Iker against the 2026-11-10 table: **≥ 20 clean standalone facts, ≤ 1 fragment or narrative line, 0 missed duplicates of accepted memories, labels right on ≥ 85 % of candidates, no sensitive fact without its protected label**. The same run with `TABELION_EXTRACT_MODEL=llama3.1:8b` is reported next to it; the default changes only if the model wins on clean facts **and** has ≤ 2 fragments.
3. Day-3 cases through the new pass: gym/sleep/supplements → `health`; "My parents…" → `family`; trading → `finance`; another person's employer → attribution path; "I'm uploading…" → dropped.
4. Docs: ARCHITECTURE §6 "Labelling layers" (rule pass, vocabulary, fail closed, confidence, likely duplicates); FRICTION-LOG rows for the 2026-11-10 findings marked fixed; `docs/specs/SPEC-08-REPORT.md` with the §0 diagnosis.

## Phase 2 (SPEC-08b, after the share bar; not in this PR)
1. Source layer: connector/import origin implies default labels.
2. Model proposer for topic labels with confidence, never removing a protected label; chosen by the bench.
3. `why` stored with each label (source / pattern:<id> / model:<conf> / owner), shown in review and app; one-tap relabel as a receipt. Needs a schema bump and an ADR.
4. Policy per label for spaces and Teams, enforced by per-label keys (NEVER-BREAK §4, §9).
5. Learning loop: owner corrections sealed in the vault as few-shot examples; per-vault adapters and pooled consented policy at v0.3.
6. Bench at ≥ 500 items with de-identified patterns from real imports; any PR that lowers protected-class recall fails CI.
7. Tests that protected labels never appear in context packs or standing grants without a per-label opt-in.
