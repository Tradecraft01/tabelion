# SPEC-05 — Import: ChatGPT and Claude exports → review queue

Crate: `crates/tabelion-core` (module `import`) + CLI. Estimated: 4 days. Depends on: SPEC-01..04.

## Goal
Turn a ChatGPT or Claude data export into candidate memories the owner reviews, labels and accepts. No LLM required in v1 (deterministic extraction); a `Labeler` trait allows LLM-suggested labels later.

## Scope
1. Parsers (pure functions, fuzz-tested): `chatgpt::parse(zip | conversations.json)`, `claude::parse(zip | conversations.json)`. Output `Vec<Conversation { id, title, ts, messages[{role, text, ts}] }>`. Unknown fields ignored; malformed input → explicit error, never panic.
2. Extraction v1 (deterministic): from user messages, sentences matching first-person declarative patterns ("I am…", "my … is", "I prefer…", "we live in…", "I work at…"), plus explicit memory statements in ChatGPT exports' memory section when present. Each candidate carries provenance `{source: chatgpt|claude, conversation_id, message_ts, derivation: "extract_v1"}` and `confidence` 0.3–0.8.
3. `Labeler` trait: `suggest(text) -> Vec<Label>`. v1 impl: keyword map (work/family/health/finance/contact/preferences/projects). `LlmLabeler` stub behind a feature flag.
4. Review queue: candidates become `MemoryProposed` events (actor = owner-import). CLI `tabelion review` lists pending with suggested labels; `accept <id> [--labels …]`, `reject <id>`, `accept-all --label X` for a filtered batch.
5. Dedup: candidates identical (normalized text) to an existing accepted memory are dropped; near-duplicates (token Jaccard > 0.8) flagged `possible_duplicate`.
6. Size: a 50 MB export parses in < 10 s; memory bounded (streaming JSON).

## Out of scope
Gemini/Copilot (v0.2); documents/attachments; LLM extraction.

## Acceptance
- Fixtures: one synthetic ChatGPT export and one synthetic Claude export committed (no real data). Parsers produce the expected candidate counts.
- Fuzz: `cargo fuzz` targets for both parsers run 1M iterations clean.
- Nothing from an import enters search until accepted (test).
- Provenance present on every accepted memory.
