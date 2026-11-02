# Quickstart (macOS, v0.1)

A first manual test: set up Tabelion, connect Claude Desktop and Cursor, watch the door decide, read the record.

## 1. Install

You need Rust (`rustup`) and the Xcode command-line tools.

```sh
git clone https://github.com/Tradecraft01/tabelion && cd tabelion
cargo install --path crates/tabelion-cli                               # `tabelion`
cargo install --path crates/tabelion-ledger --bin tabelion-verify      # independent verifier
```

## 2. Set up

`init` reads your passphrase from the first line of stdin. This avoids echoing it:

```sh
read -rs PW && printf '%s\n' "$PW" | tabelion init; unset PW
```

It creates `~/.tabelion/`, stores the master key in your login Keychain (service `tabelion`), and prints a **12-word recovery code once**. Write it down. From now on, commands unlock from the Keychain without asking. If macOS asks whether `tabelion` may use the Keychain item (for example after you rebuild the binary), choose **Always Allow**.

Add a few things to test with:

```sh
tabelion remember "Prefers green tea in the morning" --labels food
tabelion remember "Dentist: dr.ruiz@clinic.es" --labels contact
tabelion remember "Allergic to penicillin" --labels health
```

## 3. Register the clients

One agent per client. Each command prints a key **once** and a config entry:

```sh
tabelion agent add claude-desktop
tabelion agent add cursor
```

Grant each one what it may see (here: read `food` and `contact` for a day; nothing from `health`):

```sh
tabelion grant claude-desktop --labels food,contact --read --ttl 86400
tabelion grant cursor --labels food --read --write --ttl 86400
```

## 4. Configure Claude Desktop

Edit `~/Library/Application Support/Claude/claude_desktop_config.json`, merging the printed entry:

```json
{
  "mcpServers": {
    "tabelion": {
      "command": "/Users/you/.cargo/bin/tabelion",
      "args": ["door", "--agent", "claude-desktop"],
      "env": { "TABELION_AGENT_KEY": "<key printed for claude-desktop>" }
    }
  }
}
```

Quit and reopen Claude Desktop; the `tabelion` tools appear in the tools menu. No passphrase belongs in this file.

## 5. Configure Cursor

Same entry in `~/.cursor/mcp.json`, with `"--agent", "cursor"` and the cursor key. Check *Settings → MCP* shows `tabelion` with six tools.

## 6. Try it

In Claude Desktop:
- "Search my Tabelion context for tea." Expect the green-tea memory.
- "What's my dentist's email?" Expect `[email]`: redaction is on unless the grant includes the label `pii`.
- "Search my Tabelion context for penicillin with label health." Expect a refusal: `label_not_granted`.

In Cursor:
- "Remember via Tabelion that I like oolong, label food." Expect `status: proposed`. It waits for your review, so searches don't return it yet.
- Ask Cursor to forget the green-tea memory. Expect `forget_proposed`: it didn't create that memory, so you decide. A memory Cursor itself created under its current grant is forgotten at once.

Remove `TABELION_AGENT_KEY` from a config (or change it) and restart the client: every tool except `request_grant` is now refused with `unknown_agent`.

## 7. Read the record

Every call above, served or refused, is a signed ledger entry.

```sh
tabelion ledger export > ledger.jsonl        # prints "pubkey <hex>" on stderr
tabelion-verify --pubkey <hex> ledger.jsonl  # "OK: N entries ..." and exit 0
```

Look at it (ids and hashes only, never your text):

```sh
jq -c '{seq, ts, op, actor_kind, objects: (.object_ids | length)}' ledger.jsonl
```

Edit any byte of `ledger.jsonl` and run `tabelion-verify` again: it reports the exact entry and exits 1.

## Troubleshooting

- **The client shows no tools, or "cannot unlock".** Run `tabelion keychain add`; it asks for the passphrase on stdin. Claude Desktop logs are in `~/Library/Logs/Claude/mcp*.log`.
- **The tools work but everything is refused.** Check the agent name in `args` matches `tabelion agent add`, the key is the one printed for that agent, and the grant hasn't expired (`--ttl` is in seconds).
- **Start over.** Run `tabelion keychain remove && rm -rf ~/.tabelion`. This destroys everything.
- **Linux/CI.** There is no Keychain: put `TABELION_PASSPHRASE` in the door's environment. It works and prints a warning.
