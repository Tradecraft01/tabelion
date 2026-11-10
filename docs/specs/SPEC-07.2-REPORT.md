# SPEC-07.2 report — One prompt, not five

Status: approved at review (PR #3); owner's manual Claude Desktop run passed 2026-11-10 (one prompt, no typed follow-up, email in the answer; deny path correct; ledger rows 366–374 denied/requested/issued/searched, label count 1); merged to `main`. Review answers implemented (ADR-0021, SECURITY.md). CI green on the branch (ci, desktop-macos, fuzz). Workspace `cargo test` 357 passed / 0 failed / 15 ignored; desktop crate passes; clippy and fmt clean (pinned 1.99). ADR-0019 (blocking approval, vocabulary, supersede) and ADR-0020 (redaction per label) accepted.

## What shipped
1. **Blocking approval.** A read refused for lack of access asks the owner (one prompt) and the same call completes: results on allow; `owner_denied` on deny; `owner_away` + hint after the wait (request stays pending). `request_grant` waits too. Labels asked: the search's, else those of the ≤ 5 memories matching its query, else for a pack the non-protected labels in use. Reason: the new optional `reason` argument, else "<agent> wants to read <labels>". The wait is `approval_wait_secs` in `door.json` / `TABELION_APPROVAL_WAIT`.
2. **Vocabulary** (`core::vocabulary`, 14 names) in the instructions and the three label descriptions; `unknown_label` with the vocabulary and "contacts → contact" in the hint (conformance C10).
3. **Redaction per label**: `shown_in` (default `contact`); protected labels can't be added; IBANs and flagged strings stay hidden; Settings checkboxes; prompt note "Emails and phone numbers will be hidden" (`contacts_hidden`).
4. **One request per agent**: same terms reused, other terms supersede (op 24 `request_superseded`, System; the app's prompt closes); expiry after own TTL; Requests screen has Deny / Allow (10 min) per request.
5. **Instructions** start with the requested text (conformance C1 checks it).
6. **Label counts**: `ledger tail` resolves request ids (the denial now names the request it raised).
7. **QUICKSTART**: "Always allow" once per tool; the wait; contact details.

Acceptance, automated: stdio e2e (`one_question_one_prompt_and_the_answer`): "what's my dentist's email" → exactly one request, approved from another process while the call waits, the same call returns `dr.ruiz@clinic.es`; `ledger tail`: access_denied, grant_requested, grant_issued, context_searched, LABELS 1 each. Daemon tests: allow, deny, away, supersede, unknown labels.

## Deviations
1. **Default wait 50 s, not 90 s.** Claude Desktop cancels MCP tool calls at ~60 s (TypeScript SDK default) and ignores progress notifications and timeout settings (anthropics/claude-code #63379, #58687, #22542). 90 s would lose every answer given after 60 s. Recorded in ADR-0019.
2. **Search terms are OR-ed** (and split at non-letters, stop words dropped). Not asked, but without it "dentist email" matched nothing even after approval, so the acceptance could not pass.
3. **Only canonical labels can be requested** by agents (custom labels via app/CLI grants): accepting the owner's custom labels would let an agent probe which exist.
4. **"Addresses"** aren't detected by the redactor today (only emails, phones, IBANs), so there was nothing to un-redact.
5. **No ledger "labels field" exists**: the count is resolved at read time; filled for request-naming entries without a format change.
6. Expired requests are dropped silently (no ledger entry).

## Review answers (2026-11-10)
1. **Partial grant, unlabelled search, matches outside the grant: ask the owner** (ADR-0021). Only when the scoped result is empty; nothing matching anywhere stays an immediate empty result. Test: `an_empty_scoped_search_with_matches_outside_asks_the_owner` (allow → result; deny → `owner_denied`).
2. **Existence signal accepted for v0.1**, documented in SECURITY.md with the rationale (owner-installed agents; "something matched", never what or which label) and marked **revisit before Teams**, with the mitigation: prompt on every ungranted unlabelled search, match or not, with a per-agent prompt rate limit.
3. Client-side prompts: QUICKSTART only (done).

## Open questions
None.
