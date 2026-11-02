# Tabelion

**The door your AIs go through, and the record of what they did.**

Tabelion is a user-owned context layer for AI. Everything your assistants and agents know about you (or your company) lives in one encrypted store under your keys; any model connects through a permissioned door (MCP) and gets only the scope you grant; every read, write and action is written to a signed, append-only ledger.

Works with every model. Owned by none of them.

## Status

Pre-alpha. v0.1 target: January 2027. See [docs/ROADMAP.md](docs/ROADMAP.md).

## Connect a client (v0.1, local)

```sh
cargo install --path crates/tabelion-cli        # installs `tabelion`
tabelion init                                   # passphrase on stdin; key goes to the macOS Keychain; recovery code shown once
tabelion remember "Prefers green tea" --labels food
tabelion agent add claude-desktop               # prints a key (once) and the config below
tabelion grant claude-desktop --labels food --read --ttl 86400
```

Claude Desktop (`~/Library/Application Support/Claude/claude_desktop_config.json`) and Cursor (`~/.cursor/mcp.json`) take the same entry:

```json
{
  "mcpServers": {
    "tabelion": {
      "command": "/Users/you/.cargo/bin/tabelion",
      "args": ["door", "--agent", "claude-desktop"],
      "env": { "TABELION_AGENT_KEY": "<agent key printed by tabelion agent add>" }
    }
  }
}
```

The door unlocks with the master key from the macOS Keychain (service `tabelion`); your passphrase never goes in a client config. The agent key only identifies that client: it unlocks nothing, its reach is whatever you grant, and removing the agent revokes it. Use one agent name per client (`tabelion agent add cursor`); without a valid key a client can only call `request_grant`. Every call is in the signed ledger: `tabelion ledger export > ledger.jsonl`, then `tabelion-verify --pubkey <hex> ledger.jsonl`. Linux/CI: set `TABELION_PASSPHRASE` in the door's environment instead (documented fallback; it prints a warning). Step-by-step: [docs/QUICKSTART.md](docs/QUICKSTART.md).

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
