# SPEC-09 — Quick setup: import without homework, prompts without fatigue

Crates: `tabelion-core` (`import`, new module `import::triage`), `tabelion-door` (requests, policy), CLI (`import_cmd`, dry-run), `apps/desktop` (wizard, prompt, settings, record). Estimated: 2 weeks in two phases. Depends on: SPEC-08. Design: docs/PROTECTED-LABELS.md (rule 1 is reworded by this spec), ARCHITECTURE §4 and §6.

Written 2026-11-11 from Iker's product call: a user who must spend 20 minutes reviewing facts before anything works will leave. Tabelion labels automatically, locks what looks sensitive, and asks the owner only about real doubts, as a short wizard. Over-protection is the accepted error: it costs one prompt later. A sensitive fact going out unchecked is the error that cannot be undone.

## Goal and measure
From export file to "done" in **under 5 minutes with at most 5 questions** on a memories-file import, with **no sensitive fact placed in the ready-to-use group**. This replaces share-bar item 5.

## Non-goals
No change to `tabelion.v1` tool schemas. No cloud model: nothing leaves the device. No conversations-import tuning (still opt-in). Record report export moves to SPEC-10.

## Principle
A protected fact is safe without review: protected labels are never served without a per-request approval. So setup review protects nothing extra for facts already locked. The only facts that need a person are those the system cannot place.

---
## Phase 1 (week 1): triage, wizard, prompt

### 1. Triage: every candidate lands in one of three groups
`import::triage(candidate, signals) -> Locked | Ready | Ask`, deterministic given its inputs.

- **Locked**: any protected label from the rule pass (SPEC-08 §4), or the veto (below) says sensitive. Accepted automatically with its labels. Never asked about.
- **Ready**: at least one general label, no protected label, confidence ≥ 0.6, not [long], not [narrative], no duplicate or conflict flag, about the owner, **and** the veto agrees it is harmless. Accepted automatically.
- **Ask**: everything else that is not dropped: unlabelled, low confidence, [long] or [narrative] without a protected label, conflicts, facts about another named person, and any disagreement between the rule pass and the veto that did not resolve to Locked.
- Exact duplicates, and likely duplicates that add no content word to the saved fact, are skipped and counted. A likely duplicate that adds information (a new role, a date, a number) goes to Ask as **"update?"**, default **Replace** (Keep both, Keep old), even with a protected label: a promotion is never parked as a duplicate of the old title. Rejected-before fingerprints still apply.
- **Set aside** (fourth outcome, owner's decision 2026-11-13): summaries of past chats (`[narrative]`), even with a protected label, stay proposed and unshared, are not questions and are not counted in the Ask rate; the wizard shows one line, "N summaries of past chats set aside", that opens the list.
- "About the owner": only a fact whose grammatical subject is another named person is about someone else; a fact about the owner that mentions someone follows its labels.
- **Veto (second, independent check).** A sensitivity-only question to a local model when one answers ("does this sentence reveal health, mental state, money, legal trouble, family or children, identifiers or credentials about a person? yes/no/unsure"). yes → Locked with the label `pii` if the rule pass gave none of the protected labels (owner can relabel); unsure → Ask. The model never moves a fact toward Ready on its own and never removes a label. Without a local model the veto is a stricter rule pass: a wider cue list (bench-tested) and a lower bar for Ask; the summary says which veto ran.
- When in doubt between Locked and Ask, choose Locked. When in doubt between Ready and Ask, choose Ask.

### 2. Dry-run shows the triage (ships first, measuring tool)
`tabelion import --dry-run` prints the three groups with counts and, per fact, why it landed there. Summary line: `locked N, ready N, ask N, skipped N`. This is how every later change is judged.

### 3. The wizard (app)
Import moves into the desktop app; the CLI keeps working and gains `--quick` with the same behaviour.
1. **Drop the file** (or folder). Parsing uses the same core functions as the CLI; conversations stay off unless ticked.
2. **Summary**: "Found N facts. X locked as sensitive (health a, finance b, …). Y ready to use. Z need you." Two expandable lists (locked, ready) to skim; nothing to decide there.
3. **Doubts**, one card at a time: the fact, the suggested label if any, why it is being asked ("no label fits", "long sentence", "may be about someone else", "differs from what you saved before"). Buttons: **Sensitive** (asks which protected label, default the suggestion) · **Fine** (keeps the general label or picks one) · **Delete**. A "decide the rest later" exit leaves the remainder proposed and unserved.
4. **Done**: counts, and "change any of this in Context".
- Recording: choosing quick setup is one owner decision in the ledger. Automatic accepts are ordinary `MemoryAccepted` events by the owner-import actor carrying a channel marker for the wizard (ADR-0018 pattern), so the record shows which facts the owner decided and which Tabelion placed. If that needs a new marker value, it is add-only.
- Fail closed: if the app or daemon stops mid-wizard, undecided facts stay proposed.

### 4. First-use check
The first time a memory is served to any agent, the Record screen lists it under "Shared for the first time" for 7 days with one tap: **This is sensitive** (relabel to a protected label; receipt as today). The copy is honest that what was already sent cannot be recalled; the point is to stop the next read and to correct the labeller.

### 5. Prompt changes
- **"Always for this app"** next to once / 10 min / 1 h, **only when every requested label is general** (work, projects, preferences, food, travel, contact). It issues a standing grant for that agent and those labels with no further prompts. Listed and revocable in Agents; every read still recorded. This lets the owner grant longer than the agent asked (today the prompt can only shorten): the owner's choice, recorded as such.
- **"This isn't sensitive"**: when a prompt is raised because matching memories carry a protected label, the owner-only part of the prompt lists those memories (≤ 5) with a per-fact "not sensitive" action. It relabels that fact only (existing relabel path), then re-evaluates the request. The label itself stays locked. Purpose: an over-protected fact never forces "always share health".
- Protected labels never show "Always" in the prompt.

### 6. Corrections feed the labeller
Every owner correction (Sensitive on a Ready or Ask fact; "not sensitive" on a Locked fact) is counted locally by direction. `tabelion doctor` and the dry-run summary print the two counters. The number that matters: **facts placed in Ready that the owner later marked sensitive**. Target 0. No text leaves the device; storing the examples for learning stays in SPEC-08 phase 2.

### 7. Silent write-back
Added 2026-11-13 from Iker's product call: what the owner tells an agent about themselves should land in Tabelion without a review step, a prompt or a question to the owner. Built after §1–§2, before §3–§5.

- **Same triage as imports.** `remember` (`tabelion.v1`, schema unchanged) runs the §1 triage on its content. Locked and Ready facts are accepted at once, with no prompt and no review step. Ask-group facts are stored locked (owner only: kept proposed, never searchable or served) and listed in an optional **inbox** that never blocks anything.
- **Labels come from the rule pass.** Labels the agent supplies can add protection (a protected label from the vocabulary is added, and the fact is Locked), never remove it. Other agent labels are ignored.
- **Owner identity** (owner's decision 2026-11-13). Tabelion stores the owner's names sealed in the KeyStore beside the attribution decisions (no event, no schema change): set from "Treating '<Name>' as you" at import, editable in settings (`tabelion me` meanwhile), asked once in the first-run wizard (Phase 2). At the door a fact is the owner's when it is first person, its subject is "the user"/"User"/"the owner", or one of the stored names; those forms are normalised to start with the stored name before triage. Only a fact whose subject is another named person goes to Ask, at import and at the door (owner's review: not refused). Every change of the names adds an `owner_names_set` ledger entry (hash of the sealed record, never a name). The instruction to save in the first person stays; nothing depends on it.
- **Provenance.** Every such fact carries `{source: door, actor: <agent id>}` (as today); the Record shows it as "saved by <agent>".
- **Permission is decided once, at connect time.** Connecting an agent (app or `--install`) asks once: "Let <agent> save what it learns about you. Saved facts stay locked until you allow reading." Yes issues a standing **write-only** grant for that agent. No prompt at write time after that. Reading still follows grants exactly as today.
- **Guards.** The atomic-fact gate applies (a fact the gate drops is refused, not stored). Exact duplicates, and likely duplicates adding nothing, are dropped silently (the response is the existing memory's id and status). Updates and conflicts are stored (Ask) and flagged in the inbox. Text that reads as an instruction to an assistant is refused, not stored. A per-agent rate limit (the grant's `rate_per_min`).
- **Server instructions** tell agents to call `remember` when the owner states a durable fact about themselves, and never to ask the owner about saving.
- **ADR before code**: write permission at connect time and auto-accept by policy. Anything else under NEVER-BREAK §5 → stop and ask.
- **Acceptance**: of 10 durable facts Iker states across real chats in Claude Desktop, at least 8 are in Tabelion afterwards, correctly locked or ready, with zero prompts at write time.

### 7b. From the owner's real import (2026-11-13)
Iker's real import and review this morning: 19 facts, 13 accepted, 6 rejected, 5 minutes.
1. **Replace, don't duplicate.** When a new fact is the same sentence as an accepted one apart from a repaired subject (He/His → the name), accepting it supersedes the old one automatically (`provenance.supersedes`, the old one forgotten with `reason: relabel` as today). For other likely duplicates the wizard and `tabelion review` offer three choices: **keep the old one** (default), **replace it**, **keep both**.
2. **Long lists of topics are asked about.** A `[long]` sentence that lists several topics goes to Ask even when it carries a protected label (it stays proposed and owner-only, so nothing is served), with **Delete** as the default choice. Never auto-accepted into Locked.
3. **No local-model note.** The import no longer says "with a local model the split is better" (no longer true). A local model is mentioned only when the owner asked for one (`--extractor ollama`).
4. **Source date.** `tabelion show` prints no source date for facts from a memories file (it printed `1970-01-01 00:00`): the export date when the export carries one, else nothing.

---
## Phase 1b: findings from the signed build (owner's tests, 2026-11-13)
Built after Phase 1, on the same branch, one push.

### 10. Search recall (highest priority)
"where do I work?" returned nothing although an accepted `work` fact says "Territory Manager at Headout": search is lexical and that sentence has no word "work". Without changing the tool schema:
- Query words that name a label or a common synonym (EN/ES map in `vocabulary`, all 14 labels: work/job/employer/company/trabajo/empresa → work; wife/husband/son/daughter/parents/mujer/marido/hijo/hija → family; money/salary/savings/dinero → finance; …) also match memories carrying that label. Text matches rank first, then label matches, newest first.
- Grants and ask-on-empty apply as today: a label match outside the grant raises the prompt for that label.
- Server instructions: when the question names a category, pass it in `labels`.
- Tests: the case above, in English and Spanish.

### 11. Setup instruction
Measured: with this text in the client's user preferences Claude called Tabelion first 3 of 3 and opened nothing else; without it, 0 of 3.
> For any question about me, my family, my work, my contacts or my plans, call Tabelion's search_context first and answer from what it returns. Do not use Gmail, other connectors or your own memory for personal facts unless Tabelion returns nothing and I ask you to look elsewhere.
- The connect step (CLI now; the app's Agents screen; Phase 2's first run) shows this text with a copy action and says where to paste it for Claude Desktop.
- For Claude Code and Cursor, `tabelion agent add --install` offers to write the equivalent rule into the client's rules file, with the owner's consent and a marker so it is removed cleanly.

### 12. Timeout path
After `owner_away` Claude Desktop showed the call as "Failed", called `request_grant` (a second approval) and offered to search Gmail. `owner_away` becomes a normal, non-error result with `status: "pending"` (reason code kept). Its text: the owner has not answered yet; tell them to approve in Tabelion and ask again; do not call `request_grant` for the same thing and do not use other sources for this fact.

### 13. Record screen
- "Denied" counted three things. Split: **denied by you** · **refused automatically** (no permission yet) · **unanswered**.
- The owner's rows show what was done (accepted, rejected, forgot, settings) instead of "Other".
- Entries say it in words ("Allowed claude-desktop to read contact for 10 minutes"); ids stay as a secondary column.

### 14. Smaller fixes
- The menu-bar "Requests" opens the main window's Requests screen even when a prompt window is open.
- The .dmg has an Applications shortcut beside the app icon.
- Settings: "unless a grant includes pii" in plain words.
- Optional setting: require the Mac password or Touch ID to unlock (off by default; SECURITY.md says so).
- PRIOR-ART.md: Claude's built-in memory as documented on 2026-11-13, with the support article link and date.

### ADR
- ADR-0025: label words in `search_context` queries, the instruction sentence, and `owner_away` as a pending (non-error) result.

### 15. Owner's review of Phase 1 (2026-11-13)
1. **Reverted:** a save about another named person is not refused; it goes to the inbox, stored locked, like any Ask fact (`save_refused` keeps two content causes).
2. **Credential guard:** a save carrying a password or passcode, an API key or token, a card number, an IBAN or account number, or a government ID number is refused `save_refused`, "identifiers and credentials are only added by the owner. Do not retry." Owner paths unchanged; one test per kind (ADR-0023 amendment).
3. **Claude's Markdown memory export** (a `.zip` of `profile.md`, `preferences.md`, `topics/`, `areas/`, `people/`, `projects/`): each bullet is one candidate, verbatim; the file summary is not a fact; path and title are label hints (people/ → family or contact, a finance topic → finance, areas → work, projects → projects); protected detectors run on every bullet. Synthetic fixture in English and Spanish.
4. **Acceptance on a throwaway home:** `scripts/acceptance-fresh-home.sh` builds from the worktree, creates a home under /tmp with its own passphrase, launches the app against it with no Keychain use, prints the three numbers to record and checks that `~/.tabelion` and the Keychain items are unchanged.
5. **Quiet line:** "N sensitive facts saved today, locked" on the Record, opening the list; no prompt, no notification.

---
## Phase 2 (week 2): setup without the terminal, standing permissions

### 8. First run in the app
On first launch with no Tabelion home: choose a passphrase (or Keychain only), show the recovery code and require typing two of its words back, connect detected clients (Claude Desktop, Cursor) with one click each using the existing `--install` logic, then offer the import wizard. `tabelion init` and the CLI path remain. QUICKSTART is rewritten around the app; the terminal becomes the alternative.

### 8b. Additions from the owner's tests (2026-11-13)
1. **First run, no terminal:** passphrase or Keychain only; the recovery code with two of its words typed back; "What should agents call you?" (the owner's stored names, §7); detected clients (Claude Desktop, Cursor, Claude Code) connected with one click each.
2. **After connecting a client:** a step "Make <client> check Tabelion first": the instruction (§11) with a Copy button and where to paste it; for Claude Code, an offer to write the rule. Then an optional step, "Recommended: turn off <client>'s built-in memory", with one line on why and where the setting is. Measured: with the instruction, 3 of 3 questions went to Tabelion first; without it, 0 of 3.
3. **Clean uninstall from the app** (share-bar item 9): removes the login item, the client config entries and any rule Tabelion wrote, then offers to keep the data folder or destroy it. Data is never destroyed without a typed confirmation.
4. **"Whose is this?" in the wizard:** sources that may be about someone else are decided in the app (me / another person / role-play), never by sending the owner to the terminal.
5. **"Not sensitive" never ends in Deny:** when relabelling leaves nothing protected to approve, the request is replaced (the superseded-request mechanism, ADR-0019) by one for the fact's new label, or the call completes if the agent already holds that label. The owner never presses Deny after saying something is fine.
6. **Standing permission for protected labels**, settings only, renewed every 90 days, as §9 says.

### 9. Standing permissions for protected labels (settings only)
Agents screen → an agent → "Always allow" per protected label, behind a confirmation that names the label and the agent. Such a grant expires after 90 days; 7 days before, the app asks "Keep it?" once. Never offered in the prompt. PROTECTED-LABELS.md rule 1 is reworded: "never in a standing grant by default; the owner may add one per agent and label from settings, renewed every 90 days."

---
## ADRs expected (stop and ask if more are needed)
- Standing grant issued from the prompt beyond the agent's requested TTL, and what "no further prompts" means in the grant model (a grant without expiry is an event-schema change; a long TTL renewed silently by the daemon is not: choose the smaller change and say why). → ADR-0024 §3: a ten-year TTL, the save grant's, with no renewal machinery at all (smaller than a silent renewal).
- Renewal rule for protected standing grants. → ADR-0026 §3: 90 days, asked once 7 days before the end; renewal is a new grant. ADR-0026 also covers `rerequest` (§8b.5).
- Wizard channel marker and the quick-setup decision entry, if new values are needed. → ADR-0024: op 27 `quick_setup`, marker `tabelion:via-qck`.
- Silent write-back (§7): write permission at connect time, auto-accept by policy.
- Write-back ledger ops and `save_refused` (ADR-0023, owner's answers to batch 2): op 25 `memory_already_held`, op 26 `owner_names_set`, reason `save_refused` with a fixed hint per cause.

## Fixtures and CI
- Triage golden on `memories_shape_v2`: expected group per fact. Bench (`bench/labels/seed.jsonl`) gains a `sensitive: true|false` column; CI fails if any `sensitive: true` line lands in Ready (**false-safe rate must be 0**) and reports the Ask rate (target ≤ 20 % of non-duplicate facts) and the wrongly-locked rate (reported, no threshold in this spec).
- App flow tests: wizard happy path, quit mid-wizard leaves the rest proposed, "Always" absent for protected labels, "not sensitive" relabels one fact and leaves the label locked, protected standing grant expires and is asked about.
- Door tests: standing grant from the prompt serves without a prompt; a new protected label still prompts.
- Write-back tests (§7): Locked/Ready accepted without a prompt, Ask proposed and unserved, agent labels add but never remove protection, duplicate dropped, instruction text refused, gate drop refused, rate limit, no write grant → refused as today.

## Acceptance
1. CI green on the merge commit; desktop-macos green on main.
2. Owner run on the real export with a stopwatch, fresh home: file dropped → Done in under 5 minutes, at most 5 questions, and Iker finds **no sensitive fact in Ready**. The dry-run summary of the same file is pasted in the report.
3. Second run of the same file: 0 questions (everything is duplicate or decided).
4. Silent write-back: ≥ 8 of 10 durable facts stated in real Claude Desktop chats are in Tabelion, correctly locked or ready, zero prompts at write time.
5. Phase 2: a clean macOS user account, QUICKSTART only, no terminal: installed, connected to Claude Desktop, imported, first question answered through one prompt.
6. Docs: PROTECTED-LABELS rule 1, ARCHITECTURE §6 (triage) and §4 (prompt choices), QUICKSTART, FRICTION-LOG, `docs/specs/SPEC-09-REPORT.md`.

## Open question for the report (not to build)
Sorting with the vendor's own model as an opt-in ("Claude produced this export; let it help sort it") would label better than a small local model and discloses nothing that vendor does not already hold. It changes the product message. Collect the Ask and wrongly-locked rates first; decide with numbers.
