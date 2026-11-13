# ADR 0022 — Silent write-back: save permission at connect time, auto-accept by triage
Date: 2026-11-13 · Status: accepted (owner's product call, SPEC-09 §7); amended by ADR-0023 (ledger ops 25–26, `save_refused`, facts about others refused at the door) · Touches: NEVER-BREAK §5 (door contract: `remember` behaviour under the existing schema, description and server-instruction text; no new tool, argument, reason code or response field). No event-schema change, no ledger code.

## Context
`remember` today proposes a memory into the owner's review queue unless the space policy `review.auto_accept` is `true`, in which case everything is accepted as the agent sent it, labels included. Agents rarely get a write grant (only through a prompt) and the queue is homework nobody does. Iker's call (2026-11-13): what the owner tells an agent about themselves lands in Tabelion with no prompt and no review step, placed by the same triage as imports (SPEC-09 §1), and "Saved facts stay locked until you allow reading."

## Decision
1. **Save permission is an ordinary grant, issued once at connect time.** When the owner connects an agent (app, or `tabelion agents add … --install`) and answers yes to "Let <agent> save what it learns about you. Saved facts stay locked until you allow reading.", the owner issues a **standing grant: ops `{write}` only, labels = the canonical vocabulary (`vocabulary::CANONICAL`), TTL 10 years, `rate_per_min: 6`**. It is a `GrantIssued` by the owner like any other, listed and revocable in Agents. Default deny is unchanged: without it, `remember` is refused as today (`no_grant` / `op_not_granted`).
   - Why the full vocabulary: the agent no longer chooses the stored labels (2.), so the grant must cover whatever the rule pass assigns, protected labels included. A write-only grant serves no content; PROTECTED-LABELS rule 1 governs access to protected memories, which still needs a per-request approval. The rule's text gains "read" to say so.
   - Why a long TTL and not a grant without expiry: a grant without expiry is an event-schema change; a 10-year TTL is not, and is indistinguishable for the owner.
   - The rate limit is the grant's existing `rate_per_min` (`rate_limited` when exceeded). 6 per minute is enough for a chat and caps a runaway loop.
2. **Labels come from the rule pass.** The door runs `SensitiveLabeler` on the content. Agent-supplied labels that are **protected** (`vocabulary::is_protected`) are added; every other agent label is ignored. An agent can add protection, never remove it, and never make a fact more widely readable.
3. **Auto-accept by triage policy.** The door runs `import::triage` (SPEC-09 §1, the same function as imports, with the stricter rule veto; no model on the door path, which keeps the 100 ms budget):
   - **Locked** and **Ready** → `MemoryProposed` + `MemoryAccepted` in the same call, the accept recorded by `System` as today's auto-accept. Response `status: "accepted"`.
   - **Ask** → `MemoryProposed` only: owner-only, never searchable or served, listed in the inbox (the review queue), which blocks nothing. Response `status: "proposed"`.
   - Policy `review.auto_accept`: **absent or `true` → triage** (the new default); **`false` → every remember is proposed** (the old default, kept as the owner's opt-out). `true` no longer means "accept everything as sent": nothing ever reaches Ready without the triage.
4. **Guards** (all with existing reason codes, so agents see no new contract):
   - Atomic-fact gate (`import::gate`, with the document subject left unset): a fact the gate drops is refused `invalid_arguments`, not stored. A repaired fact is stored as repaired.
   - Text that reads as an instruction to an assistant (imperatives addressed to "you"/"assistant"/"Claude"/"AI", "ignore previous", "from now on always…", role or system-prompt markers; EN/ES list in `import::triage`) is refused `invalid_arguments`, not stored.
   - Exact duplicate of a live memory (same normalized text): nothing is stored; the response is that memory's id and status, so the agent sees an ordinary success.
   - Likely duplicate or conflict (`dedup::LikelyIndex` against accepted memories and proposals) → Ask, flagged in the inbox with the other memory.
5. **Provenance** stays `{source: "door", actor: <agent id>, derivation: <agent's>}`. The Record and Context show door facts as "saved by <agent name>".
6. **Text changes inside `tabelion.v1`** (additive per NEVER-BREAK §5): `remember`'s description ("Save a durable fact the owner stated about themselves. Tabelion labels and locks it; your labels can only add protection…") and the server instructions ("When the owner states a durable fact about themselves, call remember. Never ask the owner whether to save.").

## Amendment (2026-11-13, owner's review of batch 1)
- **Owner names.** The door reads the owner's names from the KeyStore namespace `owner` (`<space>/names`, sealed, bound to its key; owner IPC ops `owner_names_get|set`; `tabelion me`). No event and no schema change, like the attribution decisions; **no ledger entry** either, since a new ledger op would need its own ADR (open question). A fact in the first person, with the subject "the user"/"User"/"the owner", or with a stored name as subject is the owner's and is normalised to start with the first stored name; another named subject goes to Ask.
- **Duplicates.** A likely duplicate that adds no content word is dropped like an exact one; one that adds information is an update and goes to Ask (even with a protected label), as does a conflict.
- The instruction check runs on the normalised text, so "The user prefers…" is a fact and "When the user asks, …" stays an instruction.

## Consequences
- With the save grant, a door fact can be served to another agent only through that agent's read grant on all of its labels; Locked facts still need a per-request approval; Ask facts are never served.
- **Existence signal.** An agent with the save grant can tell whether a text it sends is an exact duplicate only by its id being one it did not create (e.g. `forget` then answers `forget_proposed`, which the owner sees). Same class as ADR-0019's signal; revisit before Teams.
- The save grant's write op also lets `forget` *propose* forgetting a memory carrying canonical labels (ADR-0010: direct only for the agent's own saves). Proposals go to the owner; rate-limited.
- Refusals for gate and instruction text say `invalid_arguments` without a reason of their own. A dedicated code (e.g. `not_a_fact`) would be an additive §5 change; not made here (open question in the report).
- Agents that relied on their labels being stored verbatim now see rule-pass labels. Labels never widen access, so this can only make a memory harder to read.

## Migration path
None for data: no event, ledger or schema change. Homes with `review.auto_accept: true` get triage instead of accept-all on their next remember; homes without the policy move from "always proposed" to triage, which only applies to agents holding a write grant the owner issued.
