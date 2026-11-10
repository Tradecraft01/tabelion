# SPEC-08 — Classification and labelling (the moat)

Crates: `tabelion-core` (module `classify`), CLI, app. Estimated: 2 weeks, benchmark first. Depends on: SPEC-05b. Design: docs/PROTECTED-LABELS.md, ARCHITECTURE §"Layered labelling".

## Goal
Labels decide what is protected and what is reachable. Be measurably good at both failure modes: sensitive under-labelled (irreversible) and benign over-labelled (abandonment). The model proposes; detectors and the owner decide; corrections make each vault's labelling better over time, locally.

## Layers (in order; later layers may add labels, never remove protected ones)
1. **Source**: connector/import origin implies default labels and sensitivity (HR → protected; mail → `contact` candidates).
2. **Pattern detectors** (deterministic, auditable): identifiers (IBAN, DNI/NIE, passport, card numbers, phone, email), money (salaries, balances), health terms (conditions, medications, appointments), mental-health terms, legal (case, lawsuit, contract terms), minors (ages, school, child names if known), credentials. ES and EN from v0.1; dictionary files versioned.
3. **Model proposer**: local model (Ollama / Apple FM when available) suggests topic labels with confidence; grounded-in-text check as in SPEC-05b.
4. **Owner confirmation**: new labels and any protected label require explicit accept in review; bulk by group.
5. **Policy** (spaces): per-label visibility rules as data; Teams admin rules; enforced by per-label keys (NEVER-BREAK §4, §9).
6. **Fail-closed defaults**: unlabelled/low-confidence → owner-only.
7. **Explainability**: every label carries `why` (source / pattern:<id> / model:<conf> / owner) shown in review and app; one-tap relabel; relabel = receipt.

## Learning loop (local, private)
- Owner corrections (accept/relabel/reject) are stored as examples in the vault (sealed); the proposer uses them as few-shot context first; small per-vault adapters later (v0.3). Nothing leaves the device. Pooled, consented, anonymised policy for Teams (v0.3).

## Benchmark (first deliverable)
- `bench/labels/`: ≥ 500 synthetic memories (ES/EN) with ground-truth labels, built from the fixture generator plus de-identified patterns from real imports (never real text).
- Metrics in CI: precision/recall per label; **protected-class recall is the headline** (target ≥ 0.95 at v0.1 for pattern-detectable classes); over-labelling rate for benign classes (target ≤ 0.10).
- Any PR that lowers protected-class recall fails CI.

## Acceptance
- Benchmark in CI with the targets above.
- Day-3 import replayed through SPEC-08: gym/sleep/supplements → `health`; "My parents…" → `family`; trading → `finance`; another person's employer → attribution path; "I'm uploading…" → dropped.
- Protected labels never appear in context packs (test); never in standing grants unless the owner opts in per label (test).
