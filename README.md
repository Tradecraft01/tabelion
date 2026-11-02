# Tabelion

**The door your AIs go through, and the record of what they did.**

Tabelion is a user-owned context layer for AI. Everything your assistants and agents know about you (or your company) lives in one encrypted store under your keys; any model connects through a permissioned door (MCP) and gets only the scope you grant; every read, write and action is written to a signed, append-only ledger.

Works with every model. Owned by none of them.

## Status

Pre-alpha. v0.1 target: January 2027. See [docs/ROADMAP.md](docs/ROADMAP.md).

## Principles

1. **Local-first.** Your data lives on your device. Sync is optional, zero-knowledge, EU-hosted.
2. **Your keys.** Nobody — not us, not a vendor — can read a vault without the holder's key.
3. **Default deny.** No agent reads anything it was not explicitly granted.
4. **Everything is recorded.** The ledger is append-only, hash-chained and signed. Not even the owner can rewrite history.
5. **Model-agnostic.** Open, paid, local or cloud — the door speaks MCP to all of them and prefers none.
6. **Open core.** AGPL-3.0 core; you can always read, verify and export.

## Layout

```
crates/tabelion-core     vault: event log, encrypted store, keys, spaces
crates/tabelion-door     MCP server, grants, scopes, limits, policy engine
crates/tabelion-ledger   hash-chained signed ledger + verifier
crates/tabelion-cli      `tabelion` CLI
apps/desktop             Tauri menu-bar app (macOS first)
docs/                    architecture, specs, ADRs
```

## Documents to read first

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- [docs/NEVER-BREAK.md](docs/NEVER-BREAK.md) — the load-bearing walls
- [docs/SECURITY.md](docs/SECURITY.md) — threat model
- [docs/specs/](docs/specs/) — build specs, in order

## License

AGPL-3.0 for the core. Commercial licenses available for hosted and enterprise use.
