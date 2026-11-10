# SPEC-05b — Import v2: Claude manifest exports, memories first, attribution, sensitivity

Status: draft (2026-11-05), from a real import of the owner's Claude export. Builds on SPEC-05 (import v1, ADR-0013). Branch `spec-05b-import-v2`; one PR; not merged until reviewed.

## Why
SPEC-05 assumed one zip with `conversations.json`. The owner's Claude export (2026-11) is different, and the v1 extractor on it was mostly noise:
1. The export is a **manifest JSON listing 7 zips**: `light_metadata`, `projects`, `conversations-NNN` (one or more parts), `memories`, `design_chats`, `claude_code_cloud`, `feedback`.
2. `memories/<id>.json` = `{"conversations_memory": "<prose>"}` is Claude's own summary of the person. It is the best source and v1 ignored it.
3. First-person sentences from conversations are mostly transient ("I'm uploading…", gym sets, last night's sleep), openers and opinions ("My concern is…"), or text drafted or role-played for someone else.
4. **Accounts are shared.** One export held facts about more than one person (two employers, two professions). v1 put all of it into the owner's space as if it were theirs.

## Scope
### 1. Input
`tabelion import <manifest.json | folder | zip>`:
- a manifest (any JSON object listing the part zips, by name or path, relative to the manifest);

  **Real manifest schema (verified 2026-11-05, review):** `{"instructions", "created_at", "total_files", "data_files": [{"batch_index", "export_url", "category", "part", "filename"}]}`. Categories seen: `light_metadata`, `projects`, `conversations`, `memories`, `design_chats`, `claude_code_cloud`, `feedback`; file names like `conversations-000.zip`. `manifest_parts()` reads `data_files[].filename` (other list keys and entry shapes stay accepted); the part kind comes from the file name; `export_url` is never fetched (the parts are read from beside the manifest). The fixture generator emits exactly this shape, with parts named `<category>-<part:03d>.zip` (only the `conversations-000.zip` form was seen; the others are assumed alike, and bare `memories.zip` still classifies). **A part with an unexpected name** is still opened, reading only `memories/…` entries (and conversations with `--conversations`), and the import warns with its name; one that isn't a zip is skipped and counted (decision 2026-11-10);
- a folder holding the manifest and/or the part zips;
- a zip holding them (nested zips), a single part zip, or a v1 export (`conversations.json`, ChatGPT or Claude; unchanged).

Conversations may span several `conversations-NNN` parts; they are read in part order and streamed as in v1. In a part, `conversations.json` (array) and `conversations/<id>.json` (one object each) are accepted. Parts other than conversations and memories are counted and not read (least data). Unknown fields are ignored; malformed input is an `ImportError` that never quotes content; the 4 GiB decompression cap applies per part, and a nested part above 512 MiB asks for the export to be unzipped first.

### 2. Memories file — primary source
Each `memories/<id>.json` with `conversations_memory` is split into **atomic** memories by an `Extractor`:
- `trait Extractor { fn id(); fn split_memories(prose); fn conversation_facts(conversation) }` in `tabelion-core::import::extract2`; core has no network code.
- Default selection (`--extractor auto`): a **local** model through Ollama (`TABELION_OLLAMA_URL`, loopback only; model `TABELION_EXTRACT_MODEL`, else the first installed), else Apple Foundation Models when an adapter is available, else the **sentence-level heuristic**, with a warning that a local model gives better splits. `--extractor heuristic|ollama` forces one.
- Model output is untrusted: each fact must be ≤ 300 chars and **grounded** (most of its content words appear in the source); others are dropped.
- Provenance: `source: import:claude:memories`, `origin_ref: memories/<id>`, `derivation: memories_v1/<extractor id>`, confidence 0.8 (heuristic 0.7).

### 3. Conversations — secondary, off by default
Only with `--conversations`. Same `Extractor`; first-person **durable** facts from the user's messages only. Excluded: transient states (uploads, workouts, sleep, "today/right now/last night"), opinions and openers ("My concern is…", "My question is…"), and drafted or role-played text (letters, replies, "pretend/act as/in character"). Provenance `source: import:claude`, `origin_ref: <conversation id>`, `derivation: conversations_v2/<extractor id>`. The v1 deterministic extractor stays only as the zero-dependency fallback inside the heuristic.

### 4. Attribution — shared accounts are normal
- Candidates are **grouped by origin** (each conversation; each memories file).
- **Incompatible facts** are detected: two different employers or professions, within a group or between a group and the owner profile (the memories file if present, else the majority). Such groups are flagged **"possibly more than one person"**, with the conflicting facts shown.
- The owner tags a group as **me / another person (named) / role-play**. On a terminal, flagged groups are asked during import (keys m / o / p / d); off a terminal they are held back and listed, and `--tag <ref>=me|other:<name>|roleplay` decides them. In `tabelion review`, **t** tags the current proposal's whole conversation.
- **Non-owner material never goes into the owner's space**: "another person" and "role-play" groups are dropped at import (counted, named in the summary); tagging an already proposed conversation in review rejects its waiting proposals (crypto-shred, and future imports skip them). A separate space for other people's material is an open question (it touches the space model).

### 5. Sensitivity
Candidates are auto-labelled `health`, `finance`, `family`, `contact` (keywords, as v1) and **`pii`** (emails, phone numbers, IBANs, ID/passport numbers, dates of birth, street addresses). Since a memory is served only when *all* its labels are granted (ADR-0009), a `pii` memory needs a `pii` grant. `tabelion review --by-label` (and the session) groups proposals by their most sensitive label (`pii > health > finance > family > contact > other`), with **A**/**R** = accept/reject the whole group; `review reject-all --label X --yes` joins `accept-all`.

### 6. Daemon (additive, `tabelion.ipc.v1`)
`import` items gain optional `derivation` (default `extract_v1`; `[a-z0-9_.:/-]{1,64}`), and `source` may be `import:<vendor>:<part>` **only with** an `origin_ref`, so it can never be read as a v4 joined string (ADR-0013's split runs only when `origin_ref` is absent). No event-schema change.

## Fixtures and acceptance
Synthetic, in `crates/tabelion-core/tests/fixtures/import/claude_v2/`: a manifest with all 7 zips, including a memories file and a mixed-person conversation, plus the expected facts of the memories file.
1. With the heuristic (no model, as in CI): **≥ 90 %** of the memories-file facts become candidates carrying ≥ 1 label.
2. The mixed-person conversation is flagged "possibly more than one person".
3. Nothing from a group tagged another person or role-play lands in the owner's space (checked in the space after import and after review tagging).
4. Transient, opener and drafted sentences in the fixture produce no candidates with `--conversations`.
5. v1 fixtures import exactly as before.

## Not in scope
Projects, design chats, Claude Code sessions and feedback content; ChatGPT changes; persisting attribution decisions across imports; a space for other people.
