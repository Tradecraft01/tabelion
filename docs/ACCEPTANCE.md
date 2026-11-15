# SPEC-09 acceptance: one sitting

Run A → B → C → E before the merge, D after it. Each step: what to do, what you should see, a box. A failed box: note what you saw and go on; the fixes come as one batch.

Sections A and B never touch your real data (`~/.tabelion`, its Keychain item, your apps' settings): `scripts/acceptance-fresh-home.sh` checks that at the end and says so.

---

## A. The wizard on a fresh home (about 15 minutes)

**A1. Start.** In Terminal, from the repository folder:
```sh
scripts/acceptance-fresh-home.sh
```
- See: it builds (a few minutes the first time), prints `Throwaway home: /tmp/tabelion-acceptance.XXXXXX/home`, the two test files and the helper command (write the `/tmp/tabelion-acceptance.XXXXXX` folder down: B needs it). The Tabelion window opens **already unlocked** on Record: "This week: 0 agents, 0 reads, 0 actions."
- [ ] Pass

**A2. Your old export.** Context → **Import…** → drop your ChatGPT or Claude export (or "Choose a file…"). Start a stopwatch when you drop it.
- See: "Reading…", then the summary: "Found N facts. X locked as sensitive (…). Y ready to use. Z need you." If a source may be about someone else, "Is this about you?" comes first (B5 covers it).
- Open **Ready to use**: nothing sensitive (health, mental state, money, legal, family, children, identifiers, credentials) is in it.
- Answer the questions (Sensitive / Fine / Delete; Replace / Keep both / Keep the old one for an update). Stop the stopwatch at **Done**.
- Record: minutes ____ (target < 5) · questions ____ (target ≤ 5) · sensitive facts in Ready ____ (target 0)
- [ ] Pass

**A3. Same file again.** Context → Import… → the same file.
- See: 0 questions; the summary says what was skipped as duplicates.
- [ ] Pass

**A4. Claude's Markdown memory export.** Context → Import… → your new Claude memory export (.zip of Markdown files). If you have none, use the test file `…/fixtures/markdown-memory-export.zip`.
- See: each bullet of the export is one fact, word for word; no file summary appears as a fact; people's facts carry `family` or `contact`, money topics `finance`.
- Record: minutes ____ · questions ____ · sensitive facts in Ready ____
- [ ] Pass

## B. The rest of the app, same fresh home (about 15 minutes)

**B1. Connect an app.** Agents → "Connect an app": Claude Desktop, Cursor and Claude Code show "found on this Mac" (empty test folders in the throwaway home). Click **Connect** on Claude Desktop.
- See, in order: "Let Claude Desktop save what it learns about you…" (Allow / Don't allow) → "Make Claude Desktop check Tabelion first" with the instruction and **Copy** → "Recommended: turn off Claude Desktop's built-in memory" with where it is.
- [ ] Pass

**B2. The Copy button.** Click **Copy**, then paste into TextEdit.
- See: "For any question about me, my family, my work, my contacts or my plans, call Tabelion's search_context first …" in full.
- [ ] Pass

**B3. Claude Code's rule.** Connect **Claude Code** → "Add it to ~/.claude/CLAUDE.md".
- See: "Added to ~/.claude/CLAUDE.md." (inside the throwaway home, not yours).
- [ ] Pass

**B4. The agent helper.** In a **second** Terminal window:
```sh
scripts/acceptance-agent.sh /tmp/tabelion-acceptance.XXXXXX
```
It acts as an agent, one step per Return; each step says what to look at:
1. two saves → Record shows **"1 sensitive fact saved today, locked"**; it opens the list (the psychologist fact, "saved by acceptance-bot"). No prompt, no notification.
2. a password → refused; nothing saved.
3. "where do I work?" → it gets your job although the fact never says "work".
4. a prompt opens → click **Deny**.
5. another prompt → **don't answer**; click the **menu-bar icon → Requests**: the main window opens on Requests with it waiting, even though the prompt is open.
6. an action it may not log.
- [ ] Pass (all six)

**B5. Whose is this?** Context → Import… → `…/fixtures/export-with-someone-else.zip`.
- See: "Is this about you?" with the fact about Mikel, and "This is me / Someone else / Role-play / not real". Pick **Someone else**: the summary follows; no step sends you to the terminal.
- [ ] Pass

**B6. Record wording.** Record.
- See: under the headline, "1 denied by you · N refused automatically (no permission yet) · 1 unanswered". In the table, your row's "Done" column says what you did ("… accepted · … settings"), not a number under "Other". Open acceptance-bot's row and yours: entries read like "Allowed claude-desktop to read contact for 10 minutes", "Refused automatically: no permission yet", "Asked you; no answer yet", with ids in a narrow column on the right.
- [ ] Pass

**B7. Finish.** Quit Tabelion (menu-bar icon → Quit). In the first Terminal:
- See: "Placed by Tabelion: … locked, … ready", the Ready list, and **"Real data check: ~/.tabelion files and the Keychain items are unchanged."**
- [ ] Pass

## C. First run and uninstall on a clean macOS user account (about 20 minutes)

Use a new macOS user (System Settings → Users & Groups → Add User), log in as it, and use **only QUICKSTART's first section** and the .dmg. No Terminal.

**C1. Install.** Open the .dmg (path given with this checklist) → drag Tabelion onto the **Applications** shortcut beside it → open Tabelion from Applications.
- See: no "unidentified developer" warning (signed and notarised); the window "Set up Tabelion".
- [ ] Pass

**C2. Set up.** Choose a passphrase (twice) → **Use this passphrase**. (Or try "Mac's Keychain only".)
- See: "Your recovery code", 12 words. Click "I wrote them down": the words hide; type the two it asks for; a wrong word says "Those words don't match".
- [ ] Pass

**C3. Name.** "What should agents call you?" → your name → Continue.
- [ ] Pass

**C4. Connect.** Install Claude Desktop on that account first if it isn't there (and open it once). "Connect your AI apps" → **Connect** on Claude Desktop → Allow saving → Copy the instruction → paste it into Claude Desktop → Settings → Profile → "What personal preferences…" → Next → (optional) turn off its memory as shown → Done → **Continue** → **Import…** → drop an export.
- See: each step in this order; the import is the wizard from A.
- [ ] Pass

**C5. First question.** Quit and reopen Claude Desktop. Ask it "where do I work?".
- See: a Tabelion prompt (if it has no grant yet) → **Allow** → Claude answers from Tabelion.
- [ ] Pass

**C6. Uninstall, keeping data.** Tabelion → Settings → Uninstall → "Keep my data" → **Uninstall**.
- See: lines saying the login item, Claude Desktop's entry and the CLI link were removed, "Kept your data in …", "Now quit Tabelion and move it to the Trash". Claude Desktop → Settings → Developer: no `tabelion` server any more.
- [ ] Pass

**C7. Uninstall, erasing data.** Reinstall from the .dmg (it opens unlocked or asks the passphrase), then Settings → Uninstall → "Erase my data…": first **without** typing → it refuses ("Type destroy …"); then type `destroy` → Uninstall.
- See: "Erased … and its Keychain unlock key." Opening Tabelion again shows "Set up Tabelion".
- [ ] Pass

## D. On your real data, after the merge (over a few days)

**D1. "Always for this app".** When Claude asks for a general label (work, projects, preferences, food, travel, contact): the prompt shows **Always for this app**; click it.
- See: Agents lists a grant for that label ending in ~10 years; the next question doesn't prompt. A prompt for a protected label never shows "Always".
- [ ] Pass

**D2. "Not sensitive", agent already allowed.** When a prompt lists "Locked facts it matched" and the app already reads the fact's everyday label: **Not sensitive** on the fact.
- See: the prompt closes by itself ("Done: it may already read that"); Claude gets its answer; Requests says "Nothing left to approve (not sensitive)". You never press Deny.
- [ ] Pass

**D3. "Not sensitive", agent not allowed yet.** Same, for an app that doesn't read the new label.
- See: the prompt now asks only for the everyday label (with "Always for this app"); allowing it gives Claude its answer.
- [ ] Pass

**D4. A 90-day permission.** Agents → an agent → "Always allow a protected label" → pick one → confirm (it names the agent and the label).
- See: a grant on that label ending in 90 days. (The "Keep it?" question appears a week before the end.)
- [ ] Pass

**D5. Silent saving.** In real Claude Desktop chats, state ten durable facts about yourself (where you live, work, family, health, preferences). Then Context.
- See: at least 8 of the 10 are there, sensitive ones locked, others ready; zero prompts while saving. Record: "N sensitive facts saved today, locked".
- Record: ____ of 10 · prompts while saving ____
- [ ] Pass

**D6. Search recall.** Ask Claude "where do I work?" (and "¿Dónde trabajo?").
- See: your job, from Tabelion, although the fact doesn't contain "work".
- [ ] Pass

## E. One app, one login item, one door path (on your Mac, with this PR's .dmg installed; about 15 minutes)

Install the .dmg built from this branch over `/Applications/Tabelion.app` first. In Terminal:

**E1. Reboot, count.** Restart the Mac and log in. Wait a minute.
```sh
pgrep -lf 'Tabelion.app/Contents/MacOS/tabelion-desktop'   # app processes
pgrep -lf 'tabelion serve'                                  # daemons
```
- See: **one** Tabelion icon in the menu bar; one line from each command.
- [ ] Pass

**E2. A second launch.** With Tabelion running, close its window, then:
```sh
/Applications/Tabelion.app/Contents/MacOS/tabelion-desktop; echo "exit $?"
```
- See (more than two minutes after login): `already running for …/.tabelion; brought it forward`, `exit 0`; Tabelion's window comes forward; still **one** icon and one line from each `pgrep` of E1. Within the first two minutes after login a second launch is taken as part of the login and exits silently.
- [ ] Pass

**E3. One start-at-login mechanism.** Nothing in these steps (or in Tabelion) asks for an admin password; if anything does, that is a failure (NEVER-BREAK §13).
```sh
ls ~/Library/LaunchAgents | grep -i tabelion
osascript -e 'tell application "System Events" to get the name of every login item'
```
- See: `org.tabelion.desktop.plist` (with Settings → "Open Tabelion at login" on), and **no** `Tabelion` in the login items. Turn the switch off: the plist is gone; on: it is back.
- The old double state: System Settings → General → Login Items & Extensions → "+" under Open at Login → add Tabelion. Restart. See: **one** icon, and **no** Tabelion window opening by itself; Tabelion asks nothing.
- Settings now shows, under the login switch, "Tabelion is also in macOS Login Items" and **Open Login Items**; the button opens System Settings at Login Items. `tabelion doctor` shows the same line as a warning. Remove Tabelion there (select it, −). Restart: one icon; after two minutes the line is gone from Settings (reopen Settings) and from `doctor`.
- After C6 (uninstall): neither the plist nor a login item is left. If macOS asks whether Tabelion may control System Events (not a password) and you say no, uninstall says where to remove it by hand.
- **Known gap:** turning Tabelion off under Login Items → "Allow in the Background" is not shown in Tabelion's switch (it stays on). The one source known to report it (`sfltool`) needs an admin password, which NEVER-BREAK §13 forbids. `launchctl print` was not confirmed to report it.
- [ ] Pass

**E4. The door path in client configs.**
```sh
python3 -c 'import json,os;print(json.load(open(os.path.expanduser("~/Library/Application Support/Claude/claude_desktop_config.json")))["mcpServers"]["tabelion"]["command"])'
pgrep -lf 'tabelion door'
```
- See: `/Applications/Tabelion.app/Contents/MacOS/tabelion` in the config and in every door process (Claude Desktop restarted after Tabelion's first start), never `~/.cargo/bin`.
- Repair: change that `command` to `~/.cargo/bin/tabelion` (full path) in the file, quit Tabelion and open it again: the command is the app's again, args and key unchanged; `tabelion doctor` shows no "launches … not the app's" warning.
- [ ] Pass

**E5. Two doors at once.** With Claude Desktop open, `pgrep -lf 'tabelion door'` may show two doors for `claude-desktop` (Claude Desktop starts its servers twice). Ask Claude two questions it has permission for, then `tabelion ledger verify`.
- See: both answered; `OK: …` (one chain). A question it lacks permission for: **one** prompt, and after Allow, Claude's answer; `tabelion ledger tail` shows one `grant_requested` for it.
- [ ] Pass
