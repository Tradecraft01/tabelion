#!/usr/bin/env bash
# SPEC-09 acceptance (the owner's stopwatch run): build the app and CLI from this worktree,
# create a throwaway Tabelion home under /tmp with its own passphrase, launch the app against
# it, and after you quit the app print what to record.
#
# It cannot touch your real data:
#   - TABELION_HOME and HOME point into the throwaway folder, so ~/.tabelion and your clients'
#     configs (Claude Desktop, Cursor, Claude Code) are never opened; "Add and install" in the
#     app writes into the throwaway HOME.
#   - TABELION_NO_KEYCHAIN=1: the app, the CLI and the daemon never read or write the Keychain
#     (no item is created). The home unlocks from TABELION_PASSPHRASE, a random one made here.
#   - TABELION_BIN pins the CLI built here, so an older installed `tabelion` is never used.
#   - Before and after, it fingerprints ~/.tabelion (key file, configs) and the attributes of
#     every Keychain item with service "tabelion" (never their secrets) and stops with an
#     error if either changed.
#
# Usage: scripts/acceptance-fresh-home.sh [--no-build]
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
REAL_HOME=$HOME
REAL="$REAL_HOME/.tabelion"

fingerprint() {
  {
    echo "== ~/.tabelion files"
    if [[ -d "$REAL" ]]; then
      for f in keyfile.json door.json app.json; do
        if [[ -f "$REAL/$f" ]]; then shasum -a 256 "$REAL/$f"; fi
      done
    else
      echo "(none)"
    fi
    echo "== Keychain items with service \"tabelion\" (attributes only)"
    # dump-keychain without -d prints attributes, never secrets.
    # With the real HOME: `security` finds the login keychain through it.
    HOME="$REAL_HOME" security dump-keychain 2>/dev/null |
      awk '/^keychain:/{k=$0} /"svce"<blob>="tabelion"/{print k; n++} END{print n+0, "item(s)"}' || echo "(no keychain)"
  }
}

if [[ "${1:-}" != "--no-build" ]]; then
  echo "Building the CLI and the app from $ROOT (release)…"
  cargo build --release -q -p tabelion-cli -p tabelion-desktop
fi
BIN="$ROOT/target/release/tabelion"
APP="${TABELION_ACCEPTANCE_APP:-$ROOT/target/release/tabelion-desktop}"  # override: tests only
[[ -x "$BIN" && -x "$APP" ]] || { echo "missing $BIN or $APP; run without --no-build" >&2; exit 1; }

BEFORE=$(fingerprint)
REAL_DB_BEFORE=$( [[ -f "$REAL/vault.db" ]] && stat -f %m "$REAL/vault.db" || echo none )

T=$(mktemp -d /tmp/tabelion-acceptance.XXXXXX)
mkdir -p "$T/user"
export HOME="$T/user"
export TABELION_HOME="$T/home"
export TABELION_NO_KEYCHAIN=1
export TABELION_PASSPHRASE="acceptance-$(openssl rand -hex 12)"
export TABELION_BIN="$BIN"
export NO_COLOR=1
export TABELION_APPROVAL_WAIT=30   # "unanswered" after 30 s instead of a minute (step B)
unset TABELION_AGENT_KEY
# Empty client folders inside the throwaway HOME, so the app's connect steps find Claude
# Desktop, Cursor and Claude Code; whatever they write stays under /tmp.
mkdir -p "$HOME/Library/Application Support/Claude" "$HOME/.cursor" "$HOME/.claude"
# Fixtures for step A/B: an export with a source about someone else, and a Markdown export.
mkdir -p "$T/fixtures"
python3 -I - "$ROOT/crates/tabelion-core/tests/fixtures/import" "$T/fixtures" <<'PY'
import os, sys, zipfile
src, out = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(os.path.join(out, "export-with-someone-else.zip"), "w") as z:
    z.write(os.path.join(src, "memories_shape_v2.json"), "memories/shape.json")
md = os.path.join(src, "markdown_export")
with zipfile.ZipFile(os.path.join(out, "markdown-memory-export.zip"), "w") as z:
    for d, _, files in os.walk(md):
        for f in files:
            p = os.path.join(d, f)
            z.write(p, os.path.join("memory-export", os.path.relpath(p, md)))
PY
# For scripts/acceptance-agent.sh, run from a second terminal.
cat >"$T/env.sh" <<ENV
export HOME="$HOME" TABELION_HOME="$TABELION_HOME" TABELION_NO_KEYCHAIN=1
export TABELION_PASSPHRASE="$TABELION_PASSPHRASE" TABELION_BIN="$BIN" NO_COLOR=1
export TABELION_APPROVAL_WAIT="$TABELION_APPROVAL_WAIT"
ENV
chmod 600 "$T/env.sh"

"$BIN" init </dev/null >"$T/init.txt" 2>&1
echo
echo "Throwaway home: $TABELION_HOME (recovery code in $T/init.txt)"
echo "Test files: $T/fixtures/export-with-someone-else.zip, $T/fixtures/markdown-memory-export.zip"
echo "Agent helper (second terminal): scripts/acceptance-agent.sh $T"
echo "Your real ~/.tabelion and Keychain are not used."
echo
cat <<'EOF'
What you should see first: the Tabelion window opens already unlocked on Record
("This week: 0 agents, 0 reads, 0 actions."; bottom left "Serving agents").
Then: Context → Import… → drop your export (or "Choose a file…"). Start the stopwatch
when you drop the file; stop it when the wizard says "Done".

Record three numbers:
  1. Minutes from dropping the file to "Done"            (target: under 5)
  2. Questions the wizard asked ("Question 1 of N": N)  (target: at most 5)
  3. Sensitive facts in "Ready to use" (open that list)  (target: 0)

Quit the app (menu bar icon → Quit) when you are done; this script then prints a check.
EOF
echo
"$APP" >"$T/app.log" 2>&1 || true

echo
echo "== After the run (from the throwaway home)"
"$BIN" stop >/dev/null 2>&1 || true
"$BIN" ledger export --out "$T/record.jsonl" >/dev/null 2>&1 || true
"$BIN" list >"$T/list.txt" 2>/dev/null || true
python3 -I - "$T/record.jsonl" "$T/list.txt" <<'PY' || true
import json, sys
QCK = "746162656c696f6e3a7669612d71636b"  # tabelion:via-qck
PROTECTED = {"health","mental","legal","finance","family","minor","pii","credentials"}
try:
    entries = [json.loads(l) for l in open(sys.argv[1])]
except OSError:
    print("No record (nothing was imported)."); sys.exit()
placed = {e["object_ids"][0][:8] for e in entries
          if e["op"] == "memory_accepted" and e["object_ids"][-1:] == [QCK]}
quick = [e for e in entries if e["op"] == "quick_setup"]
owner = [e for e in entries if e["actor_kind"] == "member" and e["op"] in
         ("memory_accepted","memory_rejected","memory_forgotten")
         and e["object_ids"][-1:] != [QCK]]
rows = [l.rstrip("\n") for l in open(sys.argv[2])][1:]
ready, locked = [], 0
for r in rows:
    parts = r.split(None, 2)
    if len(parts) < 3 or parts[0] not in placed:
        continue
    labels = set(parts[1].split(","))
    if labels & PROTECTED:
        locked += 1
    else:
        ready.append(r)
print(f"Quick setup chosen: {len(quick)} time(s). Placed by Tabelion: {locked} locked, {len(ready)} ready.")
if quick and owner:
    secs = (max(e["ts"] for e in owner) - quick[0]["ts"]) / 1000
    print(f"From placing to your last answer: {secs/60:.1f} min ({len(owner)} answer entries).")
print("Ready to use (check number 3 against this list):")
for r in ready:
    print("  " + r)
PY

AFTER=$(fingerprint)
REAL_DB_AFTER=$( [[ -f "$REAL/vault.db" ]] && stat -f %m "$REAL/vault.db" || echo none )
echo
if [[ "$BEFORE" == "$AFTER" ]]; then
  echo "Real data check: ~/.tabelion files and the Keychain items are unchanged."
else
  echo "Real data check FAILED: something changed. Before/after:" >&2
  diff <(echo "$BEFORE") <(echo "$AFTER") >&2 || true
  exit 1
fi
if [[ "$REAL_DB_BEFORE" != "$REAL_DB_AFTER" ]]; then
  echo "note: ~/.tabelion/vault.db changed during the run: your own daemon served your agents meanwhile (this script never opens it)."
fi
echo "Throwaway home kept for inspection: $T (delete it with: rm -rf $T)"
