# ADR 0016 — Import v2: memories-file provenance, extractor derivations, attribution before proposal
Date: 2026-11-05 · Status: accepted (2026-11-10, SPEC-05b review; §5–6 added at review) · Touches: NEVER-BREAK §9 (provenance *values*, no new field), §2 (no plaintext leaves the device: local models only), §4 (space model: **not** changed)

## Context
SPEC-05b imports Claude's v2 export, whose memories file is a better source than conversations, and runs extraction through a pluggable `Extractor` (a local model, or a heuristic). ADR-0013 fixed `provenance.source = import:<vendor>` with the location in `origin_ref`, and its v4→v5 upcast splits a legacy `import:<vendor>:<ref>` string when `origin_ref` is absent. Shared accounts mean an export can hold another person's facts.

## Decision
1. **Sub-source.** Memories-file candidates carry `source: import:claude:memories`, `origin_ref: memories/<file id>` (as SPEC-05b asks). A source with a part is accepted by the daemon **only with an `origin_ref`**, so ADR-0013's split (which runs only without one) can never read the part as a conversation id. Conversations keep `import:claude`.
2. **Derivation values.** `memories_v1/<extractor>` and `conversations_v2/<extractor>`, where the extractor id is `heuristic_v1` or `ollama:<model>`; v1 stays `extract_v1`. The ipc `import` item gains optional `derivation` (additive; default `extract_v1`). No event-schema change: these are values of existing fields.
3. **Local models only.** The model adapter (CLI `adapters/`) talks to a loopback server and refuses any other host. Model output is untrusted: facts must be grounded in the source text (≥ 70 % of content words) and labels must be in the known set.
4. **Attribution happens before proposal.** Groups flagged "possibly more than one person" are decided by the owner before anything is sent to the daemon; "another person" and "role-play" groups are dropped. In review, tagging a conversation as someone else's rejects its waiting proposals (ADR-0013 reject: shred + fingerprint). **No space is created for other people's material**: that would touch the space model (NEVER-BREAK §4) and needs its own decision.
5. **Attribution decisions persist (review).** Each decision (`me`, `other` + optional name, `roleplay`) is sealed with `Vault::seal_record` in the KeyStore namespace `attribution`, key `<space>/<hex SHA-256("tabelion/v1/attribution\0" ‖ origin)>`: the origin id is not stored and the record is bound to its key. Written only by the daemon (owner ops `attribution_set`, `clear_attribution`; read with `attribution_get`). A re-import applies stored decisions before asking; `--tag` overrides and is stored. Like rejection fingerprints, these are import bookkeeping: no event type. *(Amended by ADR-0018: each save is an owner ledger entry `attribution_set` (origin hash + tag, never the name) and a clear is `attribution_cleared`.)* Unkeyed SHA-256 is enough: origins are random conversation UUIDs, and the export holding them is the owner's.
6. **Conversations are opt-in for every export (review).** v1 ChatGPT and Claude conversations, like v2, are read only with `--conversations`; by default only memory sections are read. `extract_v1` and its output are unchanged when conversations are read.

## Consequences
- `review --from import:claude` matches both conversations and memories (prefix); `import:claude:memories` narrows to the file.
- Re-importing does not ask again about a decided origin (§5); `review clear-attribution` makes it ask again.
- A future Apple Foundation Models adapter is another `Extractor` id, nothing else.

## Migration path
None: additive values and an optional ipc field. Older daemons refuse a part source (validation error) rather than mis-store it.
