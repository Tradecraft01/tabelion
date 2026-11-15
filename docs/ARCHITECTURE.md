# Tabelion Architecture

Status: v0.1 draft (2026-11-02). Governs the 10-week build to v0.1. See NEVER-BREAK.md for the rules that cannot change.

## 0. Design principles
Local-first. Server never sees plaintext. Every AI read/write goes through one door. Every door event is logged in a chain nobody can edit. One codebase serves a laptop, a family and a company.

## 1. System view

```
 Claude Desktop / Cursor / ChatGPT / Gemini / Ollama / agents
                 │  MCP  (stdio local · HTTPS remote, OAuth 2.1 + PKCE)
                 ▼
 ┌──────────── DOOR  (tabelion-door) ─────────────────────────────┐
 │ caller identity → grant lookup → label filter → redaction →   │
 │ response → LEDGER entry                                       │
 └──────────────────────────────┬────────────────────────────────┘
                                ▼
 ┌──────────── VAULT (tabelion-core) ─────────────────────────────┐
 │ event log (source of truth) → projections                     │
 │ Store trait: SQLCipher (device) | Postgres (server)           │
 │ local vector index (sqlite-vec) · Markdown export             │
 └──────────────────────────────┬────────────────────────────────┘
                                ▼ optional
 ┌──────────── SYNC relay (EU, zero-knowledge) ───────────────────┐
 │ ciphertext blobs + encrypted CRDT ops; keys never leave devices│
 └────────────────────────────────────────────────────────────────┘
```

## 2. Data model (all objects are projections of events)

| Object | Fields | Notes |
|---|---|---|
| Space | id, kind {personal,family,team}, members[], policies[], licence | personal = 1 member |
| Member | id, space_id, pubkey, role, wrapped_space_key | roles: owner, admin, member, child, agent |
| Memory | id, space_id, type {fact,preference,event,decision,document_ref}, content(enc), labels[], provenance{source,actor,ts,derivation}, confidence, schema_version | labels drive scoping |
| Document | id, space_id, blob_ref(enc), chunks[], labels[] | content-addressed blobs |
| Agent | id, name, pubkey / oauth_client, owner_member | one per assistant/agent instance |
| Grant | id, agent_id, space_id, labels[], ops{read,write,act}, ttl, limits{rate,budget,count}, issued_by, status | the permission unit |
| LedgerEntry | seq, ts, actor, op, object_ids[], content_hash, prev_hash, sig | append-only |
| Event | seq, ts, kind, payload(enc), schema_version | the log itself |

**Invariant: events carry no `space_id`.** An event belongs to a space only through its storage key `(space_id, seq)`. Each space has its own gap-free `seq`, starting at 1. The payload envelope's associated data binds the ciphertext to `(space_id, seq, ts, schema_version, kind)`, so an event copied to another space or position fails to decrypt. Code that moves events (sync, export, import) must therefore carry the space id alongside them and must never re-sequence them. Adding `space_id` to `Event` would be an event-schema change (NEVER-BREAK §1).

## 3. Keys
- master_key: 32 random bytes (ADR-0007), or supplied by a `KeyProvider` (OS keychain / passkey). On macOS `MacKeychainProvider` stores it as a generic password (service `tabelion`, account = vault id = hex of the key-file verifier); `tabelion init` stores it and the door reads it. `TABELION_PASSPHRASE` is a Linux/CI fallback. A sidecar key file outside the database holds:
  - master_key wrapped under KEK = Argon2id(passphrase; m=64 MiB, t=3, p=1);
  - the same master_key wrapped under the 12-word recovery code;
  - the salt and a verifier.

  Changing the passphrase rewraps only the passphrase blob; no data is re-encrypted.
- space_key: random, one per space generation. It is wrapped per member with an X25519 sealed box. object_key: random, one per memory, wrapped by the space's object-wrap key. Wrapped keys live in the erasable `KeyStore` (ADR-0006), never in the event log.
- HKDF-SHA-256 tree (frozen info strings in `keys::constants`, pinned by a fixture test):
  - from master: `db` (SQLCipher), `device-wrap` (identity and signing seeds), `verify`;
  - from each space_key generation: `payload` (event and snapshot payload keys; members holding the space key can read the log), `object-wrap`;
  - from recovery entropy: `recovery`;
  - kid = HKDF(key, `kid`)[..16].
- Envelope `{v, alg, kid, nonce, ct}`; v1 alg = XChaCha20-Poly1305. Decryption is routed by `kid`. SPEC-01 data stays readable through `keys::legacy_v0`, which is decrypt-only.
- `forget` destroys the object_key (crypto-shred). The sealed body stays in the log but cannot be opened.
- Device signing key (Ed25519) for ledger entries; public keys exported for verification.
- Rotation: a new space_key generation is wrapped for active members and the old one is retired. Revocation always rotates. Object keys are re-wrapped lazily; events keep their original generation.

## 4. The Door (MCP server)
Transport: stdio (local), Streamable HTTP + OAuth 2.1 (remote).

Tools (`tabelion.v1`):
- `search_context(query, labels?, limit)` → ranked memories within grant
- `get_context_pack(task, max_tokens)` → precomputed scoped briefing
- `remember(content, labels?, provenance)` → silent write-back (SPEC-09 §7, ADR-0022): refused `save_refused` with one fixed hint per cause (ADR-0023) if it carries a credential or an account or identity number, reads as an instruction, is several sentences or fails the atomic-fact gate; a fact about another named person is kept for the owner (Ask); normalised to the owner's stored name; an exact duplicate (or a likely one adding nothing) is dropped with the saved fact's id and recorded as op 25 `memory_already_held`; otherwise triaged like an import: Locked and Ready accepted at once, Ask proposed (owner only). Labels from the rule pass; agent labels only add protection. Needs a write grant; the save grant (write only, every canonical label, 10 years, 6 a minute) is issued when the owner connects the agent and says yes
- `forget(memory_id)` → tombstone + crypto-shred if the agent created the memory under a grant it still holds; otherwise a `ForgetProposed` event for owner review (ADR-0010)
- `log_action(description, object_ids?, external_ref?)` → agent declares an action it performed
- `request_grant(labels, ops, ttl, limits)` → human approval via tray prompt

Policy engine: identity → grants → label filter → redaction (PII patterns, user-flagged entities) → response. Default deny. Limits enforced per grant (rate, count, budget).

v1 contract and enforcement (ADR-0009): schemas in `docs/door/tools.v1.json` (bare MCP tool names; namespace = server identity `tabelion.v1`). Agents are identified by `--agent <name>` + key (hash in `door.json`); unidentified callers may only `request_grant`. A memory is visible through a grant only if all of its labels are granted. Refusals are tool results `{"error","reason"}` with no data, plus a fixed `hint` (call `request_grant` directly) on refusals a grant would fix, and are recorded like every other call; an agent whose grant ran out gets `grant_expired`, not `no_grant` or `label_not_granted` (ADR-0017). **Blocking approval (ADR-0019):** a read refused for lack of access raises the owner prompt itself (labels asked, or those of the memories matching the query), waits up to `approval_wait_secs` (default 50 s, under Claude Desktop's ~60 s tool-call limit) and completes the same call; `owner_away` / `owner_denied` otherwise. An unlabelled search whose scoped result is empty while memories outside the agent's grants match asks the owner the same way (ADR-0021). Agents may ask only for the canonical label vocabulary (`unknown_label` otherwise); one pending request per agent (same terms reused, other terms supersede: op 24). In the daemon, checking for that pending request and storing a new one happen under a per-agent gate, across all of that agent's connections. Two doors of one client asking the same thing at once therefore raise one request and one prompt, and both calls get its outcome. Redaction is per label (ADR-0020): emails and phone numbers are served in memories whose labels are all in the policy's `shown_in` (default `contact`, never a protected label). Conformance suite: `crates/tabelion-door/tests/conformance/`.

One writer per home (ADR-0011, SPEC-06b). `tabelion serve` (the daemon) is the only process that appends events, ledger entries, grant usage and request records; it holds `<home>/daemon.lock` (an OS lock, with its pid) for its life and listens on `<home>/door.sock` (0600; the home must be 0700: at start the daemon chmods an open home it owns to 0700 with files 0600 and logs it, and refuses a home with anything owned by another user; `doctor` reports the same decision). `tabelion door`, launched by each MCP client, is a stdio↔socket proxy: it starts the daemon if none answers (detached; concurrent starts are settled by the lock), then the daemon serves that client's MCP session with the identity from `door.json` (read per connection). Owner commands (`remember, forget, grant, revoke, approve, deny`) go to the daemon over the same socket and are ledger entries by the owner (`Member`); deny is op 17 `GrantDenied`. Approve appends `GrantIssued` and moves the request record in one transaction (`AtomicStore::append_with_kv`). Read commands open the store with `Vault::open_reader` (no writes, no repairs) after asking the daemon to flush. A home too deep for a socket path gets a short per-home socket under `$TMPDIR`, with a `door.sock` symlink in the home that clients follow (`docs/door/ipc.v1.md`). With no app connected, the daemon auto-locks on its own (input idle ≥ the app's `auto_lock_minutes`, default 60; sleep; screen lock; settings from `app.json`), recorded as `Locked` by `System`. The daemon exits after `daemon_idle_secs` (default 300) without connections, or on `tabelion stop`/SIGTERM, flushing first. Protocol `tabelion.ipc.v1` (reference: `docs/door/ipc.v1.md`; newline JSON: `hello` with role door/owner/app, `welcome`, then MCP or `{id, op}` calls); the app role receives `request` events and sends `decide` (SPEC-07). Pending grant requests from identified agents are kept sealed in the KeyStore namespace `requests` (`pending/<id>`, `decided/<id>`; at most 32 per agent). **Allow once** (ADR-0012): a grant with `scope: session` (event schema v4), bound to the door connection the request came from, lasting `min(requested, 3600 s)`; the daemon revokes it (actor `System`) when that connection closes, and revokes leftovers at start. **Decision (SPEC-05 review): "allow once" does not survive a daemon restart**, even if the same client's door reconnects; the agent asks again and the owner sees a new prompt. **Reconnect**: the door proxy keeps the client's MCP session across a daemon restart: it answers in-flight calls with the refusal `daemon_restarted`, reconnects, replays `initialize`, and the new daemon records one `AccessDenied` per failed call.

**Desktop app** (SPEC-07, `apps/desktop`, Tauri 2): a client of the daemon, not a writer. It keeps one `app` connection (events `request`, `decided`, `lock`; ops `pending`, `decide`, `status`, `lock`, `unlock`) and uses short `owner` connections for the owner's writes (forget, relabel, accept, reject, revoke, `set_redaction`). Its screens read a `Vault::open_reader` opened with the master key it holds while unlocked (Keychain, else passphrase). The approval prompt is the primary screen. **Lock** (ADR-0014): the daemon refuses every tool call with `locked` before identity, grants or arguments, records each refusal, and persists the state as `<home>/locked` so a restarted daemon starts locked; each lock and unlock is an owner ledger entry (ops 20 `Locked`, 21 `Unlocked`). The app locks on demand, after the idle time (default 60 min), on sleep and on screen lock (each configurable); `tabelion lock|unlock` do the same from a terminal. The app's library (`tabelion_desktop`) holds everything but drawing and is tested headless against a real daemon. **One app per home**: the app holds an OS lock on `<home>/app.lock` and publishes its pid, start time and whether our LaunchAgent started it (launchd sets `XPC_SERVICE_NAME=org.tabelion.desktop`) once it listens for SIGUSR1. A second launch exits before drawing an icon or starting anything. If it is a **login twin** (the LaunchAgent started it, or started the running app less than 2 minutes ago), it exits silently and leaves `<home>/login-twin`. Otherwise it is the owner's launch, and it signals the running app to come forward. **Start at login** is one per-user LaunchAgent (`org.tabelion.desktop`), moved along when the app moves. Tabelion never creates or silently removes an "Open at Login" item. When `login-twin` is there, Settings shows "Tabelion is also in macOS Login Items" with a button that opens System Settings at Login Items, and `doctor` warns. The app clears the marker after a login with no twin. Only uninstall tries to remove such an item (an automation consent, never a password). Nothing asks for elevation (NEVER-BREAK §13). **Client configs launch the installed app's CLI** (`…/Tabelion.app/Contents/MacOS/tabelion`, which an update replaces in place and which always matches the app's daemon): `--install` prefers it over any other signed CLI, and the app runs `tabelion repoint` at every start, which points every client entry for its home at it (only `command` changes).

Context packs: built in background by the curation model (pluggable: Apple FM / local llama.cpp / API), cached per (space, label-set), refreshed on change. Door call returns cache.

## 5. Ledger
Hash-chained, Ed25519-signed, canonical serialization. Per-space chains, periodic chain-head anchoring (optional, v1.5). Views: per agent / day / label. Exports: JSON + CSV + verifier CLI (`tabelion-verify`).
v1 format (ADR-0008):
- Deterministic CBOR map with uint keys 0–7.
- hash = SHA-256(entry without sig); sig = Ed25519(hash); prev_hash = hash(previous).
- A genesis entry binds each chain to its space id and signing key.
- `tabelion-verify` depends only on `tabelion-ledger`. The core's device key implements the ledger's `Signer` trait.
- Signing-key rotation: op `KeyRotated` carries the new public key and is signed by the previous key; the verifier requires the new key from the next seq onward and the retired key never signs again (ADR-0008 §8).

Door obligations when it writes a chain (SPEC-04):
- **Head persistence (truncation).** With every append, the door writes the chain head `{seq, hash}` to the KeyStore (`ledger/head/<space>`) in the *same transaction* as the entries. On open it verifies the stored chain and requires it to reach that head (same seq and hash); otherwise it fails with `Truncated`. Deleting the tail of the chain, or the head record alone, is detected.
- **Channel markers (ADR-0018).** The owner's lock, unlock and revoke entries carry the reserved id `tabelion:via-app` or `tabelion:via-cli` after their real ids (and before the clock-adjusted marker), from the owner connection's `hello` (`client`, default `cli`) or the app role. `LedgerEntry::via()` reads it.
- **Monotonic time.** `ts` is clamped to `>=` the previous entry's `ts`. When it had to be raised, the entry is marked `clock_adjusted = true`. The frozen entry has no spare field, so the mark is a reserved id appended last to `object_ids`: `CLOCK_ADJUSTED_ID = b"tabelion:clk-adj"` (16 bytes; ADR-0008 §9). It is signed like any other field. `LedgerEntry::clock_adjusted()` and the CSV export report it; the frozen JSONL shows it as an ordinary object id.

## 6. Import
Parsers: ChatGPT export, Claude export (v1); Gemini, Copilot (v1.5). Pipeline: parse → candidate memories → suggested labels → human review → events.

v1 (SPEC-05): `tabelion-core::import`, the only vendor-specific code in the core. A `.zip` or `conversations.json` is streamed one conversation at a time. Deterministic extraction `extract_v1` takes first-person statements from user messages (and the ChatGPT memory section) with confidence 0.3–0.8, and a `Labeler` (v1: a keyword map; an LLM labeler is a feature-gated stub) suggests labels. Parsing runs in the CLI. Candidates go to the daemon (owner op `import`), which drops exact duplicates of known memories and appends `MemoryProposed` (provenance `{source: import:<vendor>, origin_ref: <conversation id>, actor: owner-import, ts: message time, derivation: extract_v1}`, an owner ledger entry each); it also skips texts the owner rejected before. Proposals are never searchable or served. `tabelion review` lists them with likely-duplicate flags (SPEC-08, below). Accept is `MemoryAccepted`. Accept with other labels forgets the proposal (`reason: relabel`) and accepts a copy whose provenance adds `supersedes: <old id>`. Reject is `MemoryRejected` (schema v5, ADR-0013): crypto-shred plus a keyed fingerprint (`HMAC(HKDF(space_key, "tabelion/v1/reject-hash"), normalized text)` in the KeyStore namespace `rejected`) so imports skip it; `review clear-rejected` resets them.

v2 (SPEC-05b, ADR-0016): `import::read_any` also takes a Claude v2 export (a manifest listing part zips; its folder; a zip of the parts; a single part) and opens only the `memories` part, plus `conversations-*` with `--conversations`. The memories file (`{"conversations_memory": prose}`) is split into atomic facts by an `Extractor` (`import::extract2`; a local model through the CLI's loopback-only `adapters/` when one answers, else `HeuristicExtractor`); model facts must be grounded in the source. Provenance `import:claude:memories` + `origin_ref: memories/<id>`, derivation `memories_v1/<extractor>`. `SensitiveLabeler` labels candidates (SPEC-08, below); review groups by the most sensitive label. `import::attribution` groups candidates by origin and flags incompatible identity facts; flagged groups are decided by the owner *before* proposal, and non-owner groups are dropped, never proposed into the owner's space. Decisions (from the prompt, `--tag`, or review `t`) are kept sealed in the KeyStore namespace `attribution` under `<space>/<SHA-256("tabelion/v1/attribution\0" ‖ origin)>` (owner ops `attribution_get|set`, `clear_attribution`; no event; ledger ops 22 `attribution_set` with the origin hash and a tag marker, never a name, and 23 `attribution_cleared`, ADR-0018), so a re-import applies them without asking; `review clear-attribution` resets them. Since the SPEC-05b review, conversations of **every** export (v1 ChatGPT and Claude too) are read only with `--conversations`; by default only memory sections (the v2 memories file, ChatGPT's `memories.json`) are read, and of a v1 `conversations.json` only the head, to tell the vendor apart.

### Triage (SPEC-09 §1)
`import::triage` places every candidate: **Locked** (a protected label, or the veto says sensitive: accepted with its labels), **Ready** (general label, confidence ≥ 0.6, not long or narrative, no flag, about the owner, veto harmless: accepted), **Ask** (the owner decides; a `[long]` list of topics with default Delete, an update of a saved fact with default Replace, both even when protected), **Set aside** (summaries of past chats: proposed, unshared, not questions). Exact duplicates and likely ones adding nothing are skipped. The veto is a local model through `adapters/` when one answers, plus the rule veto's strong cues; else the rule veto alone (strong cue → Locked with the cue's label, weak cue → Ask). `import --dry-run` lists every candidate under its group with why and the line `locked N, ready N, ask N, set aside N, skipped N`. Guarded by `bench/labels` (`sensitive` column: no sensitive line Ready) and the golden `memories_shape_v2.triage.json`.

### Claude's Markdown memory export
`import::markdown` reads a `.zip` of Markdown files (`profile.md`, `preferences.md`, `topics/`, `areas/`, `people/`, `projects/`): each bullet is one candidate, verbatim (`derivation: markdown_v1`, `origin_ref: memories/<path>`); headings and summary paragraphs are never facts. The rule pass labels every bullet; the folder and the title only add labels (`people/` → family when the rule pass finds it, else contact; `areas/` → work; `projects/` → projects; `preferences.md` → preferences; a title naming a label → that label). The dry-run shows them as `label←hint`.

### Quick setup (SPEC-09 §3–§6, ADR-0024)
`import --quick` (and the app's wizard, which runs it with `--json`) uses the dry-run's plan: everything placed is proposed; the owner's choice is one ledger entry (op 27 `quick_setup`, counts only) and Locked and Ready facts are accepted with the `tabelion:via-qck` marker, so the record tells Tabelion's placements from the owner's answers. A fact that repeats a held one with only its subject repaired ("He …" → "Aitor …") replaces it (`supersedes`). Ask cards: Sensitive (a protected label) · Fine (a general label) · Delete; an update or conflict offers replace · keep both · keep old (`replace` owner op). Undecided facts stay proposed (the inbox): fail closed. The Record lists memories served for the first time in the last 7 days with "This is sensitive". The prompt offers "Always for this app" (a ten-year standing grant) only when every label is general, and lists the locked facts behind a search's prompt (ids in the request record, text read by the app) with "Not sensitive" (relabel that fact). Owner corrections are counted by direction (KeyStore `corrections`; `doctor`, dry-run).

### Labelling layers (SPEC-08 phase 1)
Every extractor's facts (heuristic or model) pass the same core steps; nothing here is model-dependent or stored beyond the existing proposal fields.
- **Atomic-fact gate** (`import::gate`): a fact needs a subject, a finite verb (EN/ES), three content words, no dangling end, and must not be a heading, list intro, meta or narrative line. Repair before reject: a clause gets its sentence's subject when that sentence names exactly one person; a sentence opening with a bare pronoun or no subject gets the subject of the nearest preceding sentence in its paragraph only when exactly one named person is there and the pronoun agrees, else it is joined to that sentence as it stands after its own repair (≤ 300 chars), else dropped ("pronoun, no clear referent"). The **document subject** (the person the file's first sentence is about) takes pronouns and possessives across paragraphs and headings wherever a paragraph names no one else ("He…" → "Aitor…", "His wife…" → "Aitor's wife…", "Su hermana…" → "La hermana de Aitor…"). No fact opens with a possessive or a lowercase letter. A sentence over 300 characters is split at its structure (semicolons, ", and <verb>"; a piece is one contiguous span, never stitched, so lists stay whole), else kept whole up to 600 marked `[long]`, else listed "too long"; every sentence read is accounted for (a candidate, inside one, a repeat, or a listed drop, "not extracted" for one an extractor skipped). Narrative about conversations is kept, marked, at 0.4. An unsplit sentence beats a fragment. The Ollama adapter never cuts a sentence, marks a chunk that continues a paragraph with `About: <subject>` (context, never a fact), never mixes two people's paragraphs in one request, never sends a piece that can't hold a fact, and splits a chunk the model fails twice with the heuristic (recorded in that fact's derivation and in the summary) instead of ending the import.
- **Rule pass** (`import::sensitivity::SensitiveLabeler`): labels come only from here. EN and ES dictionaries (`labeler/en.rs`, `labeler/es.rs`, versioned const tables over accent-folded text, with negative phrases per label) plus detectors for what a word cannot decide: `pii` only from a value (email, phone, IBAN with country length and mod-97, ID number, full date of birth, street with a number); `contact` from a value, where someone lives, or a role with a place; `minor` (a child term with a name, age, school or custody); `credentials` (incl. a PIN with a value); health cues ("operations" needs a medical cue, "training" a sport cue, fitness in a business context is not health); trading (`finance` from tickers next to calls/puts/positions, broker names, options/shares with a trading cue). Dictionary words of the protected labels inside a capitalised multi-word proper name mid-sentence never match (general labels still do: "Territory Manager" is `work`). Model labels are ignored and never requested. The vocabulary is `vocabulary::CANONICAL`; `SENSITIVE` (review order) is the protected tier plus `contact`, most sensitive first.
- **Fail closed**: a candidate no rule labels stays unlabelled, so only the owner sees it once accepted (a memory is served only when all its labels are granted).
- **Confidence** is how much of the source a fact is: the whole sentence 0.8; a verbatim span or a joined pair 0.7; a subject carried or repaired 0.6; a model fact that only passes grounding 0.5; conversation facts their v1 score capped at 0.6. Review lists lower confidence later within a group.
- **Likely duplicates** (`dedup::likely_duplicate`, lexical): content words with EN/ES stop words removed, accents and plurals folded, both sides ≥ 3 words, ≥ 2 content words shared, containment ≥ 0.75; a different number on both sides (one side's extra value is not) or a negation makes it a **conflict**. Many-to-many checks (review, dry-run, the app) go through `dedup::LikelyIndex` (content word → facts), so only facts sharing ≥ 2 content words are compared. Checked at review time against accepted memories and proposals waiting earlier (so within a batch only the second of a pair is flagged); flagged proposals show the other memory's id, are listed last in their group, Enter skips them and accept-the-rest leaves them waiting. Exact duplicates are still dropped by the daemon.
- **Attribution in a memories file**: its document subject is presumed the owner ("Treating '<Name>' as you", `--tag` overrides) and the file is never flagged as "possibly more than one person"; facts whose subject is another named person with a job there (a shared account, a partner's employer) form their own attribution group `memories/<id>#about:<name>` (a grouping and decision key; `origin_ref` stays `memories/<id>`), asked about like a mixed-person conversation.
- **Measuring**: `tabelion import <path> --dry-run` runs all of the above read-only (`Vault::open_reader`, no daemon call, no event, no ledger entry), ignores but counts rejection fingerprints, and prints each candidate with its labels and the term or detector behind each, confidence, gate notes and duplicate flags, then drops by cause. Output goes to the terminal only, never to `tracing`. `bench/labels/seed.jsonl` (CI: protected recall ≥ 0.95 per class, benign over-labelling ≤ 0.10) and the synthetic `memories_shape_v1`/`v2` golden files guard regressions. The dry-run lists every dropped line with its cause.

## 7. Sync (v1.5)
Encrypted CRDT ops (Automerge) for small objects; content-addressed encrypted blobs for documents. Relay stores ciphertext only. EU providers, EU entity. Self-host via the same binary.

**Server-side stores and search (ADR-0004).** A server-side store never receives plaintext search text. The `Store` search index (`apply_index` upserts, `search`) is the only plaintext the trait carries, and only device stores (SQLCipher) accept it. `PostgresStore` returns `Unsupported` for `search` and for plaintext index upserts unless the node holds the space key (`KeyCustody::HoldsSpaceKey`: a self-hosted or hosted-EU node with customer-held keys). Relays and zero-knowledge hosted nodes are `KeyCustody::ZeroKnowledge`. Search runs on the device, and the door answers from the device's index.

## 8. Deployment modes
| Mode | Who | Runs where |
|---|---|---|
| Local | individual | app + door on device |
| Synced | personal/family | + EU zero-knowledge relay |
| Self-hosted | company | vault server + door behind their MCP gateway, their keys |
| Hosted EU | company | same, operated by us, customer-held keys |

## 9. Stack
Rust workspace (core, door, ledger, cli). SQLCipher + sqlite-vec on device; Postgres on server. Tauri for desktop (macOS first, then Linux, Windows). libsodium/ring for crypto. MCP via official Rust SDK. AGPL-3.0 + commercial.

## 10. Security posture
Threat model in SECURITY.md. No plaintext server-side ever. Reproducible builds. External cryptography review before any paid tier. Bug bounty when funded.

## 11. Performance budget
Local door call < 100 ms p95. Pack generation off the request path. Ledger write never blocks response.

## 12. What is explicitly NOT in v0.1
Sync, mobile, family UI, admin console, knowledge map, Windows, SSO. All have their scaffolds (see NEVER-BREAK) but no implementation.
