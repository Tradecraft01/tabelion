# Roadmap

## v0.1 — open-source core (target: mid-January 2027)
- Rust core: event log, SQLCipher store, keys, spaces (personal)
- Door: local stdio MCP, grants, labels, limits, default deny
- Ledger: hash chain, Ed25519, verifier CLI
- Import: ChatGPT, Claude
- CLI; minimal Tauri menu-bar app (macOS); Linux CLI
- Works in Claude Desktop, Cursor, Ollama/Open WebUI
- Published: threat model, conformance tests, docs site
- Filed: NGI Zero application; SL incorporated

## v0.2 — sync & Personal tier (spring 2027)
- Zero-knowledge EU sync, multi-device
- Imports: Gemini, Copilot; connectors (mail, drive) read-only
- Personal €6/mo, Family €12/mo (shared spaces, roles)
- Non-owner material from shared-account imports goes to a separate space (Family). v0.1 drops it before proposal; the import summary reports how many facts and whose (SPEC-05b review)
- External cryptography review
- Key epochs: object keys wrapped under per-epoch keys that are destroyed when the epoch ends, so `forget` also holds against disk remnants and old backups (see SECURITY.md, known limitations)
- Owner channel authentication: peer-credential check on the daemon socket (`getpeereid`/`SO_PEERCRED`) and a per-app token issued by the tray app, so an arbitrary process running as the user can no longer act as the owner (SECURITY.md, known limitations)
- First-run onboarding in the desktop app (setup without the terminal; v0.1 keeps `tabelion init`)
- Edit a memory's text (SPEC-07 review): edit = a new memory with `provenance.supersedes` = the old one, which is forgotten. Needs a `ForgetReason` beyond `relabel` (event schema bump, ADR). v0.1 edits labels only
- `share_history`: optionally give a new space member the retired key generations so they can read history. Default: new members see no history

## v0.3 — Teams (when individual traction is proven)
- Team spaces, admin console, SSO/SCIM, policies, company-wide ledger export
- Self-hosted and hosted-EU deployments
- Integrations with MCP gateways

## Later (vision, not scope)
- Organizational knowledge map; agent limits & budgets at scale; compliance exports (AI Act / NIS2)
- Knowledge packages: scoped, signed, licensed export of a space ("brains" marketplace)
