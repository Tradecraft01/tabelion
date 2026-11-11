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

### v0.1 share bar (nobody else sees a build before all nine hold)
1. Fresh `.dmg` install on a clean Mac following QUICKSTART only
2. One Tabelion prompt per new label, the same call completes
3. A `contact` memory returns its email
4. Claude asks Tabelion first, unprompted, 3 times out of 3
5. Import to done in under 5 minutes with at most 5 questions, and no sensitive fact left in the ready-to-use group (SPEC-09)
6. Login item; the prompt still appears after a reboot
7. Lock, auto-lock and unlock without a Keychain storm
8. Record screen correct (rows, By column)
9. Clean uninstall

Testers (two engineers in the family) only when one of Iker's own sessions finds nothing new.

- Quick setup (SPEC-09): automatic labelling and locking, a wizard that asks only about doubts, "Always for this app" on general labels, "This isn't sensitive" on the prompt, first run without the terminal (moved up from v0.2)
- Record report export: per-agent weekly/monthly report (requests, allowed, denied, reads by label) as PDF and signed JSON; self-reported actions marked 'reported by the agent, not verified'. SPEC-10, after quick setup.

## v0.2 — sync & Personal tier (spring 2027)
- Zero-knowledge EU sync, multi-device
- Remote door for browser and phone clients (claude.ai, ChatGPT): a private address on the EU relay that tunnels, encrypted end to end, to the door on the owner's device (Streamable HTTP + OAuth 2.1, ARCHITECTURE §4). Keys and plaintext stay on the device; the relay carries ciphertext only; approval prompt on the device, `owner_away` when nobody answers. No hosted door that can read content, no browser extension. Companion phone app for approvals comes after
- Imports: Gemini, Copilot; connectors (mail, drive) read-only
- Personal €6/mo, Family €12/mo (shared spaces, roles)
- Non-owner material from shared-account imports goes to a separate space (Family). v0.1 drops it before proposal; the import summary reports how many facts and whose (SPEC-05b review)
- External cryptography review
- Key epochs: object keys wrapped under per-epoch keys that are destroyed when the epoch ends, so `forget` also holds against disk remnants and old backups (see SECURITY.md, known limitations)
- Owner channel authentication: peer-credential check on the daemon socket (`getpeereid`/`SO_PEERCRED`) and a per-app token issued by the tray app, so an arbitrary process running as the user can no longer act as the owner (SECURITY.md, known limitations)
- Edit a memory's text (SPEC-07 review): edit = a new memory with `provenance.supersedes` = the old one, which is forgotten. Needs a `ForgetReason` beyond `relabel` (event schema bump, ADR). v0.1 edits labels only
- `share_history`: optionally give a new space member the retired key generations so they can read history. Default: new members see no history
- Action receipts: accept signed receipts from agents or gateways (booking, payment, message sent) with amount and counterparty; follows the IETF receipts work (ADR-0015).
- `tabelion wrap` (experimental, behind a flag): local MCP servers routed through the door; one record joining reads and actions; data-flow check (a tool call carrying text from a protected memory the agent read asks the owner first). Tabelion never holds upstream credentials. Kill criterion and design in the gateway note of 2026-11-11. Ranked after the remote door

## v0.3 — Teams (when individual traction is proven)
- Team spaces, admin console, SSO/SCIM, policies, company-wide ledger export
- Self-hosted and hosted-EU deployments
- Integrations with MCP gateways

## Later (vision, not scope)
- Organizational knowledge map; agent limits & budgets at scale; compliance exports (AI Act / NIS2)
- Knowledge packages: scoped, signed, licensed export of a space ("brains" marketplace)
