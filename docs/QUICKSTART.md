# Quickstart (macOS, v0.1)

Set up Tabelion, connect Claude Desktop, watch the door decide, and read the record. With the app, about 5 minutes and no terminal; the terminal path below takes about 15.

**Reading this file.** It is plain text with light formatting (Markdown). On GitHub it renders nicely. On your Mac, open it in any text editor: `open -a TextEdit docs/QUICKSTART.md`. If it opened in Xcode, that works too; it just looks plainer. Every grey box below is one or more commands: copy them into Terminal and press Return. Lines starting with `#` are comments; Terminal ignores them.

## The app, no terminal (recommended)

1. **Install** `Tabelion.app` (the `.dmg`: drag it onto Applications) and open it.
2. **Set up**: choose a passphrase, or "use the Mac's Keychain only". Write down the 12-word recovery code it shows once; it asks for two of the words back.
3. **"What should agents call you?"**: your name, so a fact an agent saves about you is known to be yours.
4. **Connect your AI apps**: Claude Desktop, Cursor and Claude Code are found automatically; one click each. For each, Tabelion asks once whether it may save what it learns (saved facts stay locked until you allow reading), then shows the one sentence that makes the app check Tabelion first, with a Copy button and where to paste it (for Claude Code it can write it for you). Optionally, turn off the app's own memory, as shown.
5. **Import** what ChatGPT or Claude learned: drop the export file; Tabelion locks what looks sensitive, makes the rest ready, and asks only about real doubts.
6. Quit and reopen each connected app. Ask it something about you: the first time it wants to read, Tabelion asks you on screen.

Uninstall from Settings → Uninstall: it removes Tabelion from your apps' settings, any rule it wrote and the login item, and erases your data only if you type `destroy`.

Everything below is the same with the terminal, and more.

## 1. Install

You need Rust and the Xcode command-line tools. If `cargo --version` says "command not found", install Rust from https://rustup.rs first.

**Simplest: the app.** Install `Tabelion.app` (the signed, notarized `.dmg`, or `brew install --cask tabelion`). It carries a signed `tabelion` command and, on first launch, links it as `~/.local/bin/tabelion` (Homebrew links it into its own `bin`). It never replaces a `tabelion` you installed yourself. If `~/.local/bin` is not on your PATH, the fix is below.

**From source:**

```sh
git clone https://github.com/Tradecraft01/tabelion && cd tabelion
scripts/install-cli.sh
```

`install-cli.sh` builds with the pinned toolchain, installs `tabelion` and `tabelion-verify` into `~/.cargo/bin`, **signs them with your Developer ID** when you have one, stops a daemon still running the old binary and runs `tabelion doctor`. Run it again after every change you want to try.

Why signing matters: macOS ties the Keychain item's "Always Allow" to the program. An unsigned build (plain `cargo install`) is recognised only by its exact bytes, so after each rebuild **every command and every door launch asks again**. A signed one is recognised by its identifier (`org.tabelion.cli`) and team, so you choose *Always Allow* once more after the first signed install and never again, and the app's CLI and yours share that trust.

| Variable | Default | Meaning |
|---|---|---|
| `TABELION_SIGN_IDENTITY` | `Developer ID Application` (the first such identity in your keychains) | codesigning identity, name or SHA-1 |
| `TABELION_SIGN_TIMESTAMP` | `1` | `0` skips Apple's timestamp server (offline builds) |

Without an identity it installs unsigned and says so. `scripts/sign-cli.sh` signs binaries you built some other way.

Now check that your shell finds it:

```sh
tabelion --help
```

If that says `command not found: tabelion`, its folder is not on your PATH yet. Fix it once, then open a new Terminal window:

```sh
echo 'export PATH="$HOME/.cargo/bin:$PATH"' >> ~/.zshrc   # built from source
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zshrc   # from the app's .dmg
```

## 2. Set up

```sh
tabelion init
```

It asks for a passphrase twice (nothing appears while you type; that is normal). Then it:

- creates `~/.tabelion/`;
- stores the unlock key in your login Keychain, so later commands don't ask for the passphrase. If macOS asks whether `tabelion` may use the Keychain item (for example after you rebuild the binary), choose **Always Allow**;
- prints your **recovery code: 12 words, shown once**. Write them on paper and keep them offline. They reset a forgotten passphrase. No app and no AI ever needs them.

Add a few things to test with:

```sh
tabelion remember "Prefers green tea in the morning" --labels food
tabelion remember "Dentist: dr.ruiz@clinic.es" --labels contact
tabelion remember "Allergic to penicillin" --labels health
tabelion list
```

`tabelion list` shows each memory's id (the first 8 characters are enough everywhere), its labels and the start of its text. `tabelion show 3f2a` shows one in full, with the first characters of its id from the list in place of `3f2a`.

## 3. Connect Claude Desktop

Open Claude Desktop once (so its settings folder exists), quit it, then:

```sh
tabelion agent add claude-desktop --install claude-desktop
```

This registers an **agent** (one per app) and writes the Tabelion entry into Claude Desktop's settings file for you. It keeps a copy of the previous file next to it (`claude_desktop_config.json.bak`) and prints what it changed. The entry holds an **agent key**: a long random string that tells Tabelion "this is Claude Desktop". It is not your recovery code and you never need to see or type it.

Check everything is wired:

```sh
tabelion doctor
```

Every line should say `ok` (or `skip` for apps you haven't connected). Anything marked `FAIL` comes with the command that fixes it.

Reopen Claude Desktop. The `tabelion` tools appear in its tools menu.

## 4. Two permission layers

You will meet two separate questions, on purpose:

1. **Claude Desktop asks** "Allow Claude to use `search_context` from tabelion?" That is the app's own safety check: may it *call* the tool at all? Answering yes does not show it anything. It asks once per tool: choose **Always allow** for each Tabelion tool the first time. Tabelion is the gate; Claude Desktop's question about the handle only adds clicks.
2. **Tabelion decides** what the call may *see*. By default the answer is nothing. You give access with a **grant**: which labels, which operations (read / write / act) and for how long. Every decision, yes or no, is recorded.

So "Allow" in Claude Desktop opens the door's handle; your grants decide which rooms are behind it.

## 5. Grant, ask, approve

Give Claude Desktop one day of read access to `food`:

```sh
tabelion grant claude-desktop --labels food --read --ttl 86400
tabelion agents
```

In Claude Desktop:

- "Search my Tabelion context for tea." Expect the green-tea memory.
- "What's my dentist's email?" `contact` is not granted, so Tabelion asks you (one prompt, from the app or `tabelion requests`) and Claude's call waits for your answer, up to 50 seconds. Allow it and Claude answers with the email in the same turn, no follow-up needed. If you don't answer in time, Claude is told you haven't decided yet; ask again later.

**With the Tabelion app** (menu bar, the door icon): the approval prompt opens by itself. It shows who asks, why (in the agent's words), what it could do, the labels and for how long. Tap a label to leave it out, then **Allow for 10 min**, **Allow once** (until Claude disconnects, at most an hour; also with labels left out) or **Deny**. Closing the prompt leaves the request waiting; the menu-bar badge counts what's waiting.

Build and open the app:

```sh
cargo install tauri-cli --version '^2'
apps/desktop/packaging/package-macos.sh && open target/release/bundle/macos/Tabelion.app
```

With a Developer ID identity in your keychain, the script signs the bundled CLI and the app (hardened runtime, secure timestamp), notarizes both the app and the `.dmg` through the notarytool profile `tabelion-notary`, staples them and checks them with `spctl`. Settings, all optional:

| Variable | Default | Meaning |
|---|---|---|
| `TABELION_SIGN_IDENTITY` | first "Developer ID Application" identity | codesigning identity, name or SHA-1 |
| `TABELION_NOTARY_PROFILE` | `tabelion-notary` | profile made once with `xcrun notarytool store-credentials tabelion-notary` |
| `TABELION_NOTARIZE` | `1` | `0` signs without notarizing (faster local builds) |

Without an identity the app is unsigned, and macOS asks again for Keychain access after each rebuild; choose *Always Allow* (see Troubleshooting).

**From Terminal** (works with or without the app):

```sh
tabelion requests
```

It lists each request with its id, the labels and time asked for, and the reason the AI gave. Approve one by typing the first characters of its id, optionally for less time than asked (seconds):

```sh
tabelion approve 7c1e --ttl 600
```

narrow it to some of the labels asked for with `--labels contact`, allow it only until Claude disconnects (at most an hour) with `--once`, or refuse it with `tabelion deny 7c1e`. If Claude was waiting, it continues by itself. Emails and phone numbers in `contact` memories are shown; in protected labels (health, mental, legal, finance, family, minor, pii, credentials) they are masked unless a grant includes `pii`, and the prompt says "Emails and phone numbers will be hidden" when that applies. Settings → Redaction chooses which labels show them.

The wait is `approval_wait_secs` in `~/.tabelion/door.json` (default 50, under Claude Desktop's one-minute limit for a tool call; 0 turns waiting off). A new request from the same agent replaces its earlier one, and a request lapses after the time it asked for.

**Lock.** The app's menu has *Lock* (and it locks itself after an hour away, when the Mac sleeps and when the screen locks; Settings). While locked, every agent call is refused and recorded; nothing is served. From Terminal: `tabelion lock`, `tabelion unlock`.

Grants at a glance, and taking one back:

```sh
tabelion grants
tabelion revoke 51d0
```

## 6. Review what agents propose

When an AI with a write grant remembers something, or asks to forget something it didn't create, it waits for you:

```sh
tabelion list --pending
```

`new` marks a memory an agent proposed (accepting proposals arrives with the import/review commands). `forget?` marks a memory an agent asked to forget; approve with `tabelion forget 3f2a`. Forgetting destroys the memory's key; it cannot be undone, so the command asks first.

## 6b. Bring in what ChatGPT or Claude learned

Download your data export (ChatGPT: *Settings → Data controls → Export data*; Claude: *Settings → Privacy → Export data*). ChatGPT sends one `.zip`. Claude sends a `manifest.json` and several zips (`memories-000`, `conversations-000`, …); keep them in one folder. Then:

```sh
tabelion import ~/Downloads/chatgpt-export.zip
tabelion import ~/Downloads/claude-export          # the folder (or its manifest.json, or a zip of it all)
tabelion review
```

Tabelion reads the export on your Mac and proposes facts about you with suggested labels. By default it reads only what the assistant saved about you: from Claude, **Claude's own summary of you** (the memories file), split into one fact per memory; from ChatGPT, its **saved memories**. Your conversations, from either, are read only if you add `--conversations`, and then only lasting facts you stated about yourself (not "I'm uploading…", today's workout, or text you drafted for someone else):

```sh
tabelion import ~/Downloads/chatgpt-export.zip --conversations
```

An older Claude export (a single zip with `conversations.json`) has no memories file, so it needs `--conversations`. If a local model is running (`ollama serve`) it does the splitting (its first answer can take a minute while the model loads; the file is sent a paragraph or two at a time, and an answer that runs on is cut off with a hint to try a larger model; `--verbose` shows the tokens per request); otherwise a simpler sentence splitter does, and it tells you. Nothing leaves your Mac either way, and nothing reaches any agent until you accept it.

**Shared accounts.** If a conversation contradicts the rest (another job, another profession), Tabelion asks whose it is: **m** me, **o** another person, **p** role-play, **d** decide later. Only yours are proposed; the others are not imported. Off a terminal they are held back and listed; decide with `--tag c0000004=me` (or `=other:Jordan`, `=roleplay`) and import again. Tabelion remembers each decision (sealed on your Mac, keyed by a hash of the conversation id), so importing the same export again doesn't ask again; the summary still says how many facts were left out and whose. To be asked again: `tabelion review clear-attribution --yes`.

**Sensitive facts** get the labels `pii` (email, phone, address, ID numbers, date of birth), `health`, `finance`, `family` or `contact`, so only an agent granted all of a memory's labels can read it.

On a terminal, `tabelion review` goes through them one at a time, most sensitive group first (`pii`, `health`, `finance`, `family`, `contact`, then the rest). One key decides each: **a** accept, **r** reject (its text is destroyed), **l** accept with other labels (type them, then Return), **A** / **R** accept / reject the rest of the group (then **y**), **t** whose conversation is this (another person or role-play rejects everything waiting from it), **s** or space skip, **q** quit. The data is unlocked once for the whole session. `dup?` marks a proposal close to something you already accepted.

The same decisions as single commands (scripts, or one item):

```sh
tabelion review list                        # just the table
tabelion review accept 3f2a                 # as proposed
tabelion review accept 8b10 --labels food   # with other labels
tabelion review reject 51d0                 # its text is destroyed
tabelion review list --by-label             # the table, grouped
tabelion review accept-all --label work --yes
tabelion review reject-all --label pii --yes
```

## 7. Read the record

Every call above, served or refused, is a signed ledger entry, and so is each of your own decisions (remember, forget, grant, revoke, approve, deny).

```sh
tabelion ledger tail
```

shows the latest entries: time, agent, operation, how many objects and labels were involved. Never your text.

Export it and check it with the independent verifier:

```sh
tabelion ledger export --out ~/Desktop/ledger.jsonl
tabelion ledger verify ~/Desktop/ledger.jsonl
```

The export writes the signing key next to the file (`ledger.jsonl.pubkey`), and `verify` uses it. Change any character of `ledger.jsonl` in a text editor and run `verify` again: it names the exact entry and fails. The stand-alone verifier gives the same answer: `tabelion-verify --pubkey "$(cat ~/Desktop/ledger.jsonl.pubkey)" ~/Desktop/ledger.jsonl`.

## 8. Cursor (optional)

Open Cursor once, quit it, then:

```sh
tabelion agent add cursor --install cursor
tabelion grant cursor --labels food --read --write --ttl 86400
tabelion doctor
```

Reopen Cursor; *Settings → MCP* shows `tabelion` with six tools.

Both apps can be open at once: they share one background process (the Tabelion daemon), which keeps a single record. It starts by itself when needed and stops after five idle minutes; `tabelion doctor` shows whether it is running, `tabelion stop` stops it.

## Troubleshooting

- **Something doesn't work.** Run `tabelion doctor`; it names the problem and the fix.
- **macOS keeps asking for Keychain access.** Unsigned builds (`cargo install`, `cargo build`, `cargo tauri build` without signing) are trusted by their exact bytes, so after each rebuild macOS asks **once** per program (the `tabelion` command, its background daemon, the app). Choose **Always Allow** and it stops asking until the next rebuild. Each run reads the Keychain at most once, so one command never asks twice. `tabelion keychain status` says whether the current binary is trusted, without asking. Signed builds (`scripts/install-cli.sh`, `package-macos.sh`, shipped releases) keep their trust across rebuilds and updates. `tabelion doctor` warns when this binary, or the one a client config launches, is unsigned; after installing a signed one, point the client at it with `tabelion agent rekey <name> --install claude-desktop` (run from the signed binary, or with Tabelion.app installed: `--install` prefers a signed binary).
- **An app connected before this quickstart, or lost its entry.** `tabelion agent rekey claude-desktop --install claude-desktop` writes a fresh key into its settings. The old key stops working and the agent's grants stay.
- **Disconnect an app.** `tabelion uninstall claude-desktop` removes only the Tabelion entry and restores the backup when nothing else changed.
- **Claude Desktop logs** are in `~/Library/Logs/Claude/` (files starting with `mcp`).
- **Start over.** `tabelion stop && tabelion keychain remove && rm -rf ~/.tabelion`, then `tabelion uninstall claude-desktop` and `tabelion uninstall cursor`. This destroys everything.
- **Linux/CI.** There is no Keychain: put `TABELION_PASSPHRASE` in the door's environment. It works and prints a warning.
