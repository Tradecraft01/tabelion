# Prior art and comparison

Last full sweep: 2026-11-04. Re-run monthly (queries in §Sweep). Kept honest on purpose: if another project does what Tabelion does, it belongs here.

## What Tabelion claims
Not any single primitive. The combination, each piece testable:
1. Keys never leave the owner's device (SQLCipher + libsodium; zero-knowledge sync when it ships).
2. Default-deny, per-agent, label-scoped, time-limited grants, approved by the owner from a native prompt.
3. An append-only, hash-chained, signed record of every read, write, denial and owner decision, verifiable with a separate open-source tool.
4. Works with any MCP client today (Claude Desktop, Cursor, Ollama/Open WebUI, agent frameworks); prefers none.
5. AGPL-3.0 core.
6. PII redacted unless the `pii` label is granted.
7. Imports from ChatGPT/Claude go through a human review queue.

## Closest projects (verified 2026-11-04)
Properties: **K** keys held only by user · **G** per-agent scoped grants w/ owner approval · **L** append-only signed ledger · **M** cross-vendor MCP · **O** open source. ✅ ◐ ✗

| Project | K | G | L | M | O | Notes |
|---|---|---|---|---|---|---|
| **Hyperconsciousness (hc)** — louis030195, MIT, Sept 2026 | ◐ | ◐ | ◐ | ✅ | ✅ | Closest analogue. Rust store, scoped expiring grants, `request_access`; approval UI is a private companion app; chain/verifier undocumented; no redaction, no import review. Author of screenpipe |
| **Decoy** — decoys.me, Oct 2026 | ✅ | ✅ | ✗ | ✅ | ◐ | iOS identity vault pivoted to agents; owner approves/narrows in app; log unsigned; app and backend closed; US |
| **Egoist AI Passport** — YC S26, GA 7 Oct 2026 | ✗ | ✅ | ✗ | ◐ | ✗ | Cloud "passport"; app-by-app, topic-by-topic sharing; review Inbox; 800 connectors; $3M seed |
| **Compartment** — MIT | ✅ | ✗ | ✅ | ✅ | ✅ | Encrypted, hash-chained audit, macOS panel of connected agents; no per-agent grants |
| **Mem0 / OpenMemory MCP** | ◐ | ◐ | ◐ | ✅ | ✅ | Incumbent developer memory; per-app pause/revoke; unsigned access log; CVE-2026-59705/59706 (CVSS 9.3, unauthenticated memory read/write/delete) |
| alethech, mnemo, Mnemosyne, MemTether, SuperLocalMemory, Auxly | mixed | ✗ | ✅/◐ | ✅ | ✅ | Hash-chained logs are now common; none scope per agent with owner approval |
| mcp-audit-gateway, AgentsID, InALign, agent-audit-logger-mcp | ✗ | ◐ | ✅ | ✅ | ✅ | Prove the ledger alone is a commodity; store no context |
| Supermemory, MemoryPlugin, Plurality, MemoryBox, Basic Memory, Zep, Letta, Cognee, Pieces | mixed | ✗ | ✗ | ✅ | mixed | Portable memory; no grants, no verifiable ledger |
| 1Password for Agents, Agent Vault, Wundervault, svault, DCP | ✅ | ◐ | ◐ | ◐ | mixed | Same UX pattern for **secrets/wallets**, not context |
| MCP gateways (Metorial, ContextForge, Obot, Archestra, agentgateway, Docker, Bifrost, Kuadrant, Microsoft, Lunar/Boomi, MCPJungle) | ✗ | ◐ | ◐ | ✅ | mostly | Govern tool calls; hold no context. Integrate, don't compete |
| Local single-user audit proxies (mcp-gatekeeper, mcp-glp-audit-proxy, auditmcp, P4ST4S/mcp-audit, mcp-audit-gateway, firatmio/mcp-audit, scoped-mcp, Signet) — seen 2026-11-11 | ✗ | ◐ | ✅ | ✅ | ✅ | Wrap a local MCP server: hash-chained or signed log of every tool call, several with allow/deny policy and CLI approval. Plain tool-call logging with approval is free and common; none link actions to what the agent read, none hold context |
| **Claude's built-in memory** — Anthropic, as documented on 2026-11-13 ([support article](https://support.claude.com/en/articles/11817273-use-claude-s-chat-search-and-memory-to-build-on-previous-context)) | ✗ | ✗ | ✗ | ✗ | ✗ | The owner can view, edit and delete memories, export them (in the data export), import them (labelled experimental), opt in to saving sensitive topics, and turn memory off for one chat. Nothing about per-app permission, consent at the time of use, or a log of what was read. On logging: "Individual member memory edits aren't logged." |
| Consumer agents and the services they call (Meta Muse approval agent, Perplexity session audit, OpenAI auto-review; Descope Envoy / Personal Agent Protocol) — seen 2026-11-11 | ✗ | ◐ | ◐ | ✗ | ✗ | Approval and audit built in by the agent vendor or the merchant; each log stays with them. No neutral record held by the person |

## Vendors
- No lab exposes its memory to third-party agents over MCP, scopes it per external app, or shows an audit log of what agents read (checked Nov 2026).
- Anthropic: memory import + Markdown ZIP export. OpenAI: no memory export; absorbing more context (computer history, "dots"). Google: memory import **not available in the EEA, Switzerland, UK**. Proton Lumo: memory inside Proton only.

## Standards we implement rather than reinvent
- IETF **AUDIT** BoF (approved 8 Oct 2026, IETF 127): interoperable audit of user→agent→tool chains. Anchor drafts: `draft-kuehlewind-audit-architecture`, `draft-birkholz-verifiable-agent-conversations`.
- `draft-izmaylov-agent-permission-receipts` (owner-signed permissions + chained receipts); SCITT agent drafts; `draft-sahu-agent-action-receipts`, `draft-sharif-agent-audit-trail`, `draft-farley-acta-signed-receipts`.
- Tabelion's receipt export follows these (ADR-0015) and publishes a profile for owner-held context: label scopes, denial receipts, owner decisions, redaction markers, crypto-shred receipts, spaces/delegation (`docs/standards/`).

## Sweep (repeat monthly; last: 2026-11-04)
GitHub search + trending: "memory MCP server permissions", "agent memory scopes", "per-agent grants MCP", "AI memory audit log", "agent action ledger", "signed audit log AI agents", "encrypted personal memory MCP", "user-owned AI context", "MCP approval prompt desktop". Directories: mcpservers.org/category/memory, glama.ai, Smithery, PulseMCP, official MCP registry (by recency). Product Hunt + HN Algolia ("Show HN memory", "Show HN MCP permissions"). Lab release notes (Anthropic, OpenAI, Google, Apple, Microsoft, Proton). IETF datatracker ("agent" + "receipt"/"audit"), audit@ietf.org archive. NLnet news/funded projects. Competitor repos: hyperconsciousness, decoy-mcp-server, Compartment, OpenMemory; ego.ist.
