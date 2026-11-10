# Tabelion

*The `.md` files here are plain text: open them in any text editor, or read them on GitHub.*

**The door your AIs go through, and the record of what they did.**

Every assistant and agent you use (or your company uses) reaches what it may know about you through one permissioned door (MCP): it sees only the scope you grant, nothing by default. Every read, write and action through that door is written to a signed, append-only record. What sits behind the door stays on your device, encrypted under your keys.

Works with every model. Owned by none of them.

## Status

Pre-alpha. v0.1 target: January 2027. See [docs/ROADMAP.md](docs/ROADMAP.md).

## Connect a client (v0.1, local)

```sh
cargo install --path crates/tabelion-cli                    # installs `tabelion`
tabelion init                                               # asks a passphrase; key goes to the macOS Keychain; recovery code shown once
tabelion remember "Prefers green tea" --labels food
tabelion agent add claude-desktop --install claude-desktop  # writes the MCP entry into Claude Desktop's config (backup kept)
tabelion grant claude-desktop --labels food --read --ttl 86400
tabelion doctor                                             # checks PATH, Keychain, ledger and client configs
```

Cursor works the same way (`--install cursor`); `--print` shows the entry instead of writing it. The door unlocks with the key from the macOS Keychain; your passphrase never goes in a client config. The agent key in the entry only identifies that client: its reach is whatever you grant, and `tabelion agent rekey` replaces it. Without a valid key a client can only call `request_grant`; `tabelion requests` / `approve` / `deny` decide those. See and manage everything with `tabelion list`, `show`, `forget`, `agents`, `grants`, `revoke`. Bring in a ChatGPT or Claude export with `tabelion import PATH` (a ChatGPT `.zip`, or Claude's export folder; by default only what the assistant saved about you, conversations with `--conversations`), then go through the proposals with `tabelion review`. Every call is in the signed ledger: `tabelion ledger tail`, `ledger export --out FILE`, `ledger verify FILE`. The menu-bar app (`apps/desktop`, macOS first) opens the approval prompt when an agent asks, and shows the record, your context with its review queue, agents and settings; `tabelion lock` / the app's *Lock* make the door refuse everything until unlocked. Linux/CI: set `TABELION_PASSPHRASE` in the door's environment instead (documented fallback; it prints a warning). Step by step: [docs/QUICKSTART.md](docs/QUICKSTART.md).

## Principles

1. **Local-first.** Your data lives on your device. Sync is optional, zero-knowledge, EU-hosted.
2. **Your keys.** Nobody — not us, not a vendor — can read what is behind your door without your key.
3. **Default deny.** No agent reads anything it was not explicitly granted.
4. **Everything is recorded.** The ledger is append-only, hash-chained and signed. Not even the owner can rewrite history.
5. **Model-agnostic.** Open, paid, local or cloud — the door speaks MCP to all of them and prefers none.
6. **Open core.** AGPL-3.0 core; you can always read, verify and export.

## Layout

```
crates/tabelion-core     event log, encrypted store (storage layer), keys, spaces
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
