#!/usr/bin/env bash
# SPEC-09 acceptance, step B: an agent for the throwaway home made by
# scripts/acceptance-fresh-home.sh, so the app has something to show without a real client.
# It talks to the door exactly as Claude Desktop does (`tabelion door`, MCP over stdin),
# one step at a time; press Return to go on.
#
# Usage (second terminal, while the app runs): scripts/acceptance-agent.sh /tmp/tabelion-acceptance.XXXXXX
set -euo pipefail
T="${1:?usage: scripts/acceptance-agent.sh /tmp/tabelion-acceptance.XXXXXX}"
[[ -f "$T/env.sh" ]] || { echo "no $T/env.sh: run scripts/acceptance-fresh-home.sh first" >&2; exit 1; }
# shellcheck disable=SC1091
. "$T/env.sh"
[[ "$TABELION_HOME" == /tmp/* || "$TABELION_HOME" == /private/tmp/* ]] || { echo "refusing: not a /tmp home" >&2; exit 1; }

NAME=acceptance-bot
if ! "$TABELION_BIN" agents 2>/dev/null | grep -q "$NAME"; then
  OUT=$("$TABELION_BIN" agent add "$NAME" --print --save --no-rule)
  KEY=$(awk '/^Agent key for/{getline; print $1; exit}' <<<"$OUT")
  echo "$KEY" >"$T/agent.key"
  chmod 600 "$T/agent.key"
  "$TABELION_BIN" grant "$NAME" --labels work --read --ttl 3600 >/dev/null
fi
export TABELION_AGENT_KEY
TABELION_AGENT_KEY=$(cat "$T/agent.key")

python3 -I - "$TABELION_BIN" "$NAME" <<'PY'
import json, subprocess, sys
binp, name = sys.argv[1], sys.argv[2]
door = subprocess.Popen([binp, "door", "--agent", name], stdin=subprocess.PIPE,
                        stdout=subprocess.PIPE, text=True, bufsize=1)
n = 0
def send(method, params, wait=True):
    global n
    n += 1
    door.stdin.write(json.dumps({"jsonrpc": "2.0", "id": n, "method": method, "params": params}) + "\n")
    door.stdin.flush()
    while wait:
        m = json.loads(door.stdout.readline())
        if m.get("id") == n:
            return m.get("result", m)
def tool(t, args):
    r = send("tools/call", {"name": t, "arguments": args})
    return r.get("structuredContent", r)
import os
TTY = None if os.environ.get("ACCEPTANCE_NO_PAUSE") else open("/dev/tty")
def step(title, look):
    print(f"\n── {title}\n   Then look: {look}\n   [Return to run it] ", end="", flush=True)
    if TTY:
        TTY.readline()
    else:
        print()
send("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": {"name": "acceptance", "version": "1"}})
door.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")

step("1. It saves two facts you told it (no prompt)",
     'Record shows "1 sensitive fact saved today, locked"; open it: the psychologist fact, saved by acceptance-bot.')
for t in ["I have been seeing a psychologist for anxiety since 2024", "I drink oolong tea every afternoon"]:
    r = tool("remember", {"content": t, "provenance": {"derivation": "verbatim"}})
    print("  ", t, "→", r.get("status") or r)

step("2. It tries to save a password",
     'nothing new in Context; its Record row counts 1 "Refused".')
print("  ", tool("remember", {"content": "My wifi password is sunshine2024", "provenance": {"derivation": "verbatim"}}))

step('3. It asks "where do I work?" (it may read work)',
     "it gets your job from the import (it never says the word \"work\").")
r = tool("search_context", {"query": "where do I work?"})
print("   results:", [m["content"] for m in r.get("results", [])] or r)

step("4. It asks about your health: a prompt opens. Click DENY.",
     'Record: "1 denied by you"; Requests → Recent decisions shows Denied.')
print("  ", tool("search_context", {"query": "my health", "labels": ["health"]}))

step("5. It asks about money: a prompt opens. Do NOT answer it; meanwhile click the menu-bar icon → Requests",
     'the main window opens on Requests with the request waiting; after 30 s the agent gets "pending" and the Record counts 1 "unanswered".')
print("  ", tool("search_context", {"query": "my savings", "labels": ["finance"]}))

step("6. It logs an action it may not log",
     'Record: "refused automatically (no permission yet)" goes up by 1; open its row: each entry says what happened in words.')
print("  ", tool("log_action", {"description": "booked a table"}))
print("\nDone. Quit the app when you have checked the Record; the first script then runs its check.")
door.stdin.close()
door.wait(timeout=10)
PY
