// The main window. Each screen asks the app for a view model and draws it with text nodes.
"use strict";

const $ = (id) => document.getElementById(id);
const tz = () => -new Date().getTimezoneOffset();
let section = "record";
let state = {};
let contextLabel = null;

// ---- unlock ----

async function doUnlock(passphrase) {
  $("unlock-error").textContent = "";
  try {
    await invoke("unlock", { passphrase });
    $("passphrase").value = "";
    if (section === "unlock") section = "record";
    await refreshState();
  } catch (e) {
    $("unlock-error").textContent = String(e);
  }
}

$("unlock-form").addEventListener("submit", (e) => {
  e.preventDefault();
  doUnlock($("passphrase").value || null);
});
$("keychain").addEventListener("click", () => doUnlock(null));
$("lock-now").addEventListener("click", async () => {
  await invoke("lock");
  await refreshState();
});

// ---- first run (SPEC-09 §8, §8b) ----

let fr = { active: false, step: "welcome" };

function frNext(step, extra) {
  Object.assign(fr, { step }, extra || {});
  refreshState();
}

// One client: connect (with the save question), then "check Tabelion first", then the
// optional "turn off its own memory".
function connectSteps(c, done) {
  const box = h("div", {});
  const stepSave = () => clear(box,
    h("p", {}, `Let ${c.name} save what it learns about you. Saved facts stay locked until you allow reading.`),
    h("div", { class: "row" },
      h("button", { onclick: () => install(false) }, "Don't allow"),
      h("button", { class: "primary", onclick: () => install(true) }, "Allow")));
  const install = async (save) => {
    try {
      await invoke("install", { agent: c.client, client: c.client, new: true, save });
      stepFirst();
    } catch (e) { toast(String(e)); }
  };
  const stepFirst = () => clear(box,
    h("h2", {}, `Make ${c.name} check Tabelion first`),
    h("p", { class: "selectable small" }, SETUP_TEXT),
    c.paste_into
      ? h("div", { class: "row" },
          h("button", { class: "primary", onclick: async () => toast(await copyText(SETUP_TEXT) ? "Copied." : "Select the text and copy it.") }, "Copy"),
          h("span", { class: "muted small" }, `Paste it into ${c.paste_into}.`))
      : h("div", { class: "row" },
          h("button", { class: "primary", onclick: async () => {
            try { await invoke("write_rule", { client: c.client }); toast("Added to ~/.claude/CLAUDE.md."); } catch (e) { toast(String(e)); }
          } }, "Add it to ~/.claude/CLAUDE.md"),
          h("span", { class: "muted small" }, "Between Tabelion's markers; uninstalling removes it.")),
    h("p", { class: "muted small" }, "Measured: with this, 3 of 3 questions went to Tabelion first; without it, 0 of 3."),
    h("div", { class: "row" }, h("button", { onclick: stepMemory }, "Next")));
  const stepMemory = () => clear(box,
    h("h2", {}, `Recommended: turn off ${c.name}'s built-in memory`),
    h("p", { class: "small" }, MEMORY_WHY),
    h("p", { class: "small muted" }, c.memory_off),
    h("div", { class: "row" }, h("button", { class: "primary", onclick: done }, "Done")));
  stepSave();
  return box;
}

const MEMORY_WHY = "Then facts about you come from Tabelion, where you decide which app reads what and every read is recorded, not from a second copy that no one scopes.";

async function firstRun() {
  const card = (title, ...kids) => [h("img", { src: "icon.png", alt: "" }), h("h1", {}, title), ...kids];
  if (fr.step === "welcome") {
    const p1 = h("input", { type: "password", placeholder: "Passphrase (8 or more characters)", autocomplete: "new-password" });
    const p2 = h("input", { type: "password", placeholder: "Type it again", autocomplete: "new-password" });
    const err = h("div", { class: "error small" });
    const create = async (pass) => {
      err.textContent = "";
      if (pass !== null && pass !== p2.value) { err.textContent = "The two passphrases differ."; return; }
      try {
        const r = await invoke("setup_home", { passphrase: pass });
        const words = r.recovery_code.split(" ");
        const a = Math.floor(Math.random() * 6), b = 6 + Math.floor(Math.random() * 6);
        frNext("recovery", { words, ask: [a, b] });
      } catch (e) { err.textContent = String(e); }
    };
    return card("Set up Tabelion",
      h("p", { class: "muted" }, "The door between your AI apps and what they may know about you. It stays on this Mac."),
      p1, p2, err,
      h("div", { class: "row", style: "justify-content:center" },
        h("button", { class: "primary", onclick: () => create(p1.value) }, "Use this passphrase")),
      state.keychain_available === false ? null : h("p", { class: "small" },
        h("button", { class: "link", onclick: () => create(null) }, "Or use the Mac's Keychain only (no passphrase)")));
  }
  if (fr.step === "recovery") {
    const shown = h("div", { class: "selectable mono", style: "margin:10px 0; line-height:1.8" },
      fr.words.map((w, i) => h("span", { style: "display:inline-block; width:33%" }, `${i + 1}. ${w}`)));
    const i1 = h("input", { type: "text", placeholder: `Word ${fr.ask[0] + 1}`, autocomplete: "off", spellcheck: "false" });
    const i2 = h("input", { type: "text", placeholder: `Word ${fr.ask[1] + 1}`, autocomplete: "off", spellcheck: "false" });
    const err = h("div", { class: "error small" });
    let hidden = false;
    const check = h("button", { class: "primary", onclick: () => {
      if (!hidden) { hidden = true; shown.classList.add("hidden"); check.textContent = "Check"; i1.classList.remove("hidden"); i2.classList.remove("hidden"); i1.focus(); return; }
      const ok = i1.value.trim().toLowerCase() === fr.words[fr.ask[0]] && i2.value.trim().toLowerCase() === fr.words[fr.ask[1]];
      if (ok) { fr.words = null; frNext("name"); } else { err.textContent = "Those words don't match. Look at your paper again."; }
    } }, "I wrote them down");
    i1.classList.add("hidden"); i2.classList.add("hidden");
    return card("Your recovery code",
      h("p", { class: "muted small" }, "Write these 12 words on paper and keep them offline. They reset a forgotten passphrase. They are shown only now; no app or AI ever needs them."),
      shown, i1, i2, err, h("div", { class: "row", style: "justify-content:center" }, check));
  }
  if (fr.step === "name") {
    const n = h("input", { type: "text", placeholder: "e.g. Iker, Iker Pascual", spellcheck: "false" });
    const save = async () => {
      const names = n.value.split(",").map((x) => x.trim()).filter(Boolean);
      try { if (names.length) await invoke("set_owner_names", { names }); frNext("connect"); }
      catch (e) { toast(String(e)); }
    };
    return card("What should agents call you?",
      h("p", { class: "muted small" }, "So a fact an agent saves about you (\"Iker lives in Getxo\") is known to be yours. Separate several names with commas."),
      n, h("div", { class: "row", style: "justify-content:center" },
        h("button", { onclick: () => frNext("connect") }, "Skip"),
        h("button", { class: "primary", onclick: save }, "Continue")));
  }
  if (fr.step === "connect") {
    const list = await invoke("clients");
    const area = h("div", {});
    const rows = list.map((c) => h("div", { class: "item spread" },
      h("div", {}, h("b", {}, c.name), h("div", { class: "muted small" }, c.connected ? "Connected" : c.detected ? "Found on this Mac" : "Not found")),
      c.connected || !c.detected ? null : h("button", { class: "primary", onclick: () => clear(area, connectSteps(c, () => frNext("connect"))) }, "Connect")));
    return card("Connect your AI apps",
      h("p", { class: "muted small" }, "Each gets its own key and reads nothing until you allow it."),
      h("div", { class: "card list", style: "text-align:left" }, rows),
      h("div", { style: "text-align:left" }, area),
      h("div", { class: "row", style: "justify-content:center; margin-top:10px" },
        h("button", { class: "primary", onclick: () => frNext("done") }, "Continue")));
  }
  return card("Ready",
    h("p", { class: "muted" }, "Bring in what other assistants learned about you, or start empty. Quit and reopen each connected app to use Tabelion."),
    h("div", { class: "row", style: "justify-content:center" },
      h("button", { onclick: () => { fr.active = false; section = "record"; refreshState(); } }, "Later"),
      h("button", { class: "primary", onclick: () => { fr.active = false; wiz = { step: "drop" }; section = "import"; refreshState(); } }, "Import…")));
}

// ---- shell ----

async function refreshState() {
  state = await invoke("app_state");
  // First run (SPEC-09 §8): no home yet, or the steps after it are not finished.
  if (!state.setup || fr.active) {
    $("app").classList.add("hidden");
    $("lock-screen").classList.add("hidden");
    $("first-run").classList.remove("hidden");
    fr.active = true;
    clear(document.querySelector("#first-run .card"), await firstRun());
    return;
  }
  $("first-run").classList.add("hidden");
  const locked = !state.setup || !state.unlocked;
  $("lock-screen").classList.toggle("hidden", !locked);
  $("app").classList.toggle("hidden", locked);
  if (!state.setup) {
    $("lock-title").textContent = "Tabelion isn't set up yet";
    $("lock-text").textContent = state.setup_error || "Run `tabelion init` in a terminal, then reopen this app.";
    $("unlock-form").classList.add("hidden");
    return;
  }
  $("keychain").classList.toggle("hidden", state.via === "passphrase");
  $("passphrase").classList.toggle("hidden", !state.has_passphrase);
  if (locked) {
    $("lock-title").textContent = "Tabelion is locked";
    $("lock-text").textContent = state.locked
      ? "Agents are refused until you unlock. Each refusal is recorded."
      : "Unlock to see your record and context. Agents are served within their grants.";
    setTimeout(() => $("passphrase").focus(), 50);
    return;
  }
  $("nav-count").textContent = state.pending;
  $("nav-count").classList.toggle("hidden", !state.pending);
  $("status").textContent = !state.daemon_up ? "Starting…" : state.locked ? "Locked" : "Serving agents";
  for (const b of document.querySelectorAll("nav button[data-s]")) {
    b.classList.toggle("active", b.dataset.s === section);
  }
  await draw();
}

for (const b of document.querySelectorAll("nav button[data-s]")) {
  b.addEventListener("click", () => { section = b.dataset.s; refreshState(); });
}

async function draw() {
  const main = $("main");
  try {
    const screen = { requests, record, context, agents, settings, import: importWizard }[section] || record;
    clear(main, await screen());
  } catch (e) {
    clear(main, h("section", {}, h("p", { class: "error" }, String(e))));
  }
}

// ---- Requests ----

async function requests() {
  const [pending, decided] = await Promise.all([invoke("pending"), invoke("decided")]);
  return h("section", {},
    h("h1", {}, "Requests"),
    h("p", { class: "muted" }, "Agents ask here for what they may read or do. Nothing is allowed until you answer."),
    h("h2", {}, pending.length ? `Waiting (${pending.length})` : "Waiting"),
    pending.length
      ? h("div", { class: "card list" }, pending.map((r) =>
          h("div", { class: "item spread" },
            h("div", {},
              h("div", {}, h("b", {}, r.agent), ` · ${opsText(r.ops)} · asked for ${span(r.ttl_secs)}`),
              h("div", {}, chips(r.labels)),
              r.reason ? h("div", { class: "muted small" }, `“${r.reason}”`) : null),
            h("div", { class: "row" },
              twoTap(h("button", {}), "Deny", "Deny now", async () => {
                try { await invoke("decide", { requestId: r.request_id, decision: "deny" }); toast("Denied."); await draw(); }
                catch (e) { toast(String(e)); }
              }),
              twoTap(h("button", { class: "primary" }), `Allow ${shortSpan(Math.min(600, r.ttl_secs))}`, "Allow now", async () => {
                try { await invoke("decide", { requestId: r.request_id, decision: { allow: { ttl_secs: Math.min(600, r.ttl_secs) } } }); toast("Allowed."); await draw(); }
                catch (e) { toast(String(e)); }
              }),
              h("button", { onclick: () => invoke("show_requests") }, "Open prompt…")))))
      : h("p", { class: "muted" }, "Nothing is waiting."),
    h("h2", {}, "Recent decisions"),
    decided.length
      ? h("div", { class: "card" }, h("table", {},
          h("tr", {}, h("th", {}, "When"), h("th", {}, "Agent"), h("th", {}, "Labels"), h("th", {}, "Decision"), h("th", {}, "By")),
          decided.map((d) => h("tr", {},
            h("td", {}, when(d.decided_at)),
            h("td", {}, d.agent || "—"),
            h("td", {}, chips(d.approved ? d.granted_labels : d.labels)),
            h("td", { class: d.approved ? "ok" : "muted" }, decisionText(d)),
            h("td", { class: "muted", title: byTitle(d.by) }, byText(d.by))))))
      : h("p", { class: "muted" }, "No decisions yet."));
}

function decisionText(d) {
  if (d.kind === "session_ended") return "“Allow once” ended (client disconnected or hour up)";
  if (d.kind === "auto_lock") return "Locked automatically";
  if (d.kind === "lock") return "Locked";
  if (d.kind === "unlock") return "Unlocked";
  if (d.kind === "revoke") return "Grant revoked";
  if (!d.approved) return "Denied";
  if (d.resolved) return "Nothing left to approve (not sensitive)";
  if (d.always) return "Always for this app";
  return d.once ? "Allowed once" : `Allowed for ${shortSpan(d.granted_ttl_secs || d.ttl_secs)}`;
}

// Where a decision was made: this app, the terminal (tabelion approve/deny), or Tabelion itself.
function byText(by) {
  return { app: "App", cli: "CLI", system: "Tabelion" }[by] || "—";
}

function byTitle(by) {
  return {
    app: "Decided in this app",
    cli: "Decided in a terminal (tabelion approve / deny)",
    system: "Done by Tabelion itself, not by a person",
  }[by] || "Decided before Tabelion recorded where";
}

// ---- Record (hero) ----

function n(x, one, many) { return `${x} ${x === 1 ? one : many}`; }

// "Shared for the first time" (SPEC-09 §4): one tap marks a fact sensitive.
function firstShared(list) {
  if (!list.length) return null;
  return [
    h("h2", {}, `Shared for the first time (${list.length})`),
    h("p", { class: "muted small" }, "Facts an agent read for the first time this week. What was already sent can't be recalled; marking one sensitive locks it from the next read and teaches the labeller."),
    h("div", { class: "card list" }, list.map((f) => {
      const area = h("span", {});
      return h("div", { class: "item spread" },
        h("div", {},
          h("div", { class: "content-text" }, f.memory.content.length > 160 ? `${f.memory.content.slice(0, 160)}…` : f.memory.content),
          h("div", { class: "row small muted" }, chips(f.memory.labels), `read by ${f.agent} · ${when(f.at)}`)),
        h("div", { class: "row" }, area, h("button", { onclick: (ev) => {
          const sel = labelSelect(PROTECTED, "pii");
          ev.target.classList.add("hidden");
          clear(area, sel, h("button", { class: "primary", onclick: async () => {
            try { await invoke("relabel", { id: f.memory.id, labels: [...new Set([...f.memory.labels, sel.value])] }); toast("Locked. The next read needs your approval."); await draw(); }
            catch (e) { toast(String(e)); }
          } }, "Lock it"));
        } }, "This is sensitive")));
    })),
  ];
}

// One quiet line, no prompt: what agents saved today that Tabelion locked as sensitive.
function savedLocked(list) {
  if (!list.length) return null;
  return h("details", { class: "small", style: "margin:4px 0 10px" },
    h("summary", { class: "muted" }, `${list.length} sensitive ${list.length === 1 ? "fact" : "facts"} saved today, locked`),
    h("div", { class: "card list" }, list.map((m) => {
      const it = h("div", { class: "item click" },
        h("div", {}, m.content.length > 140 ? `${m.content.slice(0, 140)}…` : m.content),
        h("div", { class: "row small muted" }, chips(m.labels), m.saved_by ? `saved by ${m.saved_by}` : ""));
      it.addEventListener("click", () => openMemory(m.id));
      return it;
    })));
}

async function record() {
  const renew = await renewals(await invoke("agents").catch(() => []));
  const shared = await invoke("first_shared").catch(() => []);
  const lockedToday = await invoke("saved_locked_today", { offsetMin: tz() }).catch(() => []);
  const r = await invoke("record", { offsetMin: tz() });
  const w = r.week;
  const detail = h("div", {});
  const verify = h("span", { class: "small" });
  const hero = h("div", { class: "hero" }, "This week: ",
    h("b", {}, n(r.agents, "agent", "agents")), ", ",
    h("b", {}, n(w.reads, "read", "reads")), ", ",
    h("b", {}, n(w.actions, "action", "actions")), ".");
  const refusals = h("p", { class: "muted" },
    `${w.denied_by_you} denied by you · ${w.refused} refused automatically (no permission yet) · ${w.unanswered} unanswered`);
  const rows = r.rows.map((row) => {
    const tr = h("tr", { class: "click", title: "Show entries" },
      h("td", {}, row.day), h("td", {}, row.actor),
      h("td", { class: "n" }, row.counts.reads), h("td", { class: "n" }, row.counts.writes),
      h("td", { class: "n" }, row.counts.actions), h("td", { class: "n" }, row.counts.requests),
      h("td", { class: "n" }, row.counts.denied_by_you), h("td", { class: "n" }, row.counts.refused),
      h("td", { class: "n" }, row.counts.unanswered),
      h("td", {}, doneText(row.counts)));
    tr.addEventListener("click", async () => {
      const es = await invoke("record_entries", { actorKey: row.actor_key, day: row.day, offsetMin: tz() });
      clear(detail, h("h2", {}, `${row.actor} · ${row.day}`),
        h("div", { class: "card" }, h("table", {},
          h("tr", {}, h("th", {}, "Time"), h("th", {}, "What happened"), h("th", { class: "muted" }, "Ids"), h("th", { class: "muted" }, "#")),
          es.map((e) => h("tr", {},
            h("td", {}, new Date(e.ts).toLocaleTimeString(), e.clock_adjusted ? h("span", { class: "muted", title: "Clock adjusted: the writer raised the time to keep the record in order" }, " ⟳") : null),
            h("td", { title: e.op }, e.text),
            h("td", { class: "small" }, e.objects.length ? e.objects.map((id) =>
              h("button", { class: "link mono", title: "Open if it is a memory", onclick: () => openMemory(id) }, id.slice(0, 8))) : h("span", { class: "muted" }, "—")),
            h("td", { class: "mono muted small" }, e.seq))))),
        h("p", { class: "muted small" }, "The record holds ids, operations and times. Memory text is never in it; open a memory to read it."));
      detail.scrollIntoView({ behavior: "smooth", block: "start" });
    });
    return tr;
  });
  return h("section", {},
    h("div", { class: "spread" }, h("h1", {}, "Record"),
      h("div", { class: "row" },
        verify,
        h("button", { onclick: async () => {
          verify.className = "small muted"; verify.textContent = "Verifying…";
          const v = await invoke("ledger_verify");
          verify.className = v.ok ? "small ok" : "small error";
          verify.textContent = v.ok ? `Verified: ${v.entries} entries, signed and unbroken.` : `Broken at entry ${v.first_bad_seq}: ${v.reason}`;
        } }, "Verify"),
        h("button", { onclick: async () => {
          const p = await invoke("ledger_export");
          if (p) toast(`Exported to ${p} (with its public key beside it)`);
        } }, "Export…"))),
    hero,
    renew,
    refusals,
    savedLocked(lockedToday),
    h("p", { class: "muted" }, `Every call through the door, signed and chained. ${r.total_entries} entries in all.`),
    firstShared(shared),
    r.rows.length
      ? h("div", { class: "card" }, h("table", {},
          h("tr", {}, h("th", {}, "Day"), h("th", {}, "Who"), h("th", { class: "n" }, "Reads"), h("th", { class: "n" }, "Writes"),
            h("th", { class: "n" }, "Actions"), h("th", { class: "n" }, "Requests"),
            h("th", { class: "n", title: "You said no" }, "Denied by you"),
            h("th", { class: "n", title: "No permission yet, locked, or over a limit" }, "Refused"),
            h("th", { class: "n", title: "You were asked and haven't answered" }, "Unanswered"),
            h("th", {}, "Done")),
          rows))
      : h("p", { class: "muted" }, "Nothing recorded this week."),
    detail);
}

// What the owner (or Tabelion) did that day, in words, instead of an "Other" count.
function doneText(c) {
  const parts = [
    c.added && `${c.added} added`, c.accepted && `${c.accepted} accepted`, c.rejected && `${c.rejected} rejected`,
    c.forgot && `${c.forgot} forgot`, c.settings && `${c.settings} settings`, c.system && `${c.system} by Tabelion`,
  ].filter(Boolean);
  return parts.length ? parts.join(" · ") : "";
}

async function openMemory(id) {
  const m = await invoke("memory", { id });
  if (!m) { toast("Not a memory, or no longer readable."); return; }
  section = "context";
  await refreshState();
  showMemory(m);
}

// ---- Context ----

let detailEl = null;

function labelsInput(labels) {
  return h("input", { type: "text", value: labels.join(", "), size: 28, spellcheck: "false" });
}

function parseLabels(s) {
  return s.split(/[,\s]+/).map((x) => x.trim().toLowerCase()).filter(Boolean);
}

function showMemory(m) {
  if (!detailEl) return;
  const input = labelsInput(m.labels);
  const forget = twoTap(h("button", { class: "danger" }), "Forget", "Forget — can't be undone", async () => {
    try { await invoke("forget", { id: m.id }); toast("Forgotten. Its key is destroyed."); await draw(); }
    catch (e) { toast(String(e)); }
  });
  clear(detailEl, h("div", { class: "card memory" },
    h("div", { class: "content-text" }, m.content),
    h("div", { class: "kv" },
      h("div", {}, "Labels"), h("div", { class: "row" }, input,
        h("button", { onclick: async () => {
          try { await invoke("relabel", { id: m.id, labels: parseLabels(input.value) }); toast("Labels saved."); await draw(); }
          catch (e) { toast(String(e)); }
        } }, "Save labels")),
      h("div", {}, "Readable by"), h("div", {}, m.readable_by.length ? m.readable_by.join(", ") : "No agent"),
      h("div", {}, "From"), h("div", {}, fromText(m)),
      h("div", {}, "Derived"), h("div", {}, `${m.derivation} · confidence ${Math.round(m.confidence * 100)}%`),
      h("div", {}, "Added"), h("div", {}, m.accepted_at || m.ts ? when(m.accepted_at || m.ts) : "—"),
      m.supersedes ? [h("div", {}, "Replaces"), h("div", { class: "mono" }, m.supersedes.slice(0, 8))] : null,
      m.forget_requested_by ? [h("div", {}, "Forget"), h("div", {}, `${m.forget_requested_by} asked to forget this`)] : null),
    h("div", { class: "row", style: "margin-top:12px" }, forget)));
}

// Where a memory came from: "saved by <agent>" for what an agent saved (SPEC-09 §7).
function fromText(m) {
  if (m.saved_by) return `saved by ${m.saved_by}`;
  return `${m.actor} · ${m.source}${m.origin_ref ? ` · ${m.origin_ref}` : ""}`;
}

const OTHER_TEXT = { update: "adds to what you saved before", duplicate: "possible duplicate", conflict: "differs from what you saved before" };

// Keep old / replace / keep both, for a proposal close to an accepted memory (SPEC-09 §7b.1).
// The default is first and primary: replace for an update, keep the old one otherwise.
function choices(m, after) {
  const replace = h("button", { onclick: async () => {
    try { await invoke("replace", { id: m.id, oldId: m.other.id, labels: null }); toast("Replaced."); await after(); }
    catch (e) { toast(String(e)); }
  } }, "Replace it");
  const both = h("button", { onclick: async () => {
    try { await invoke("accept", { id: m.id, labels: null }); toast("Kept both."); await after(); }
    catch (e) { toast(String(e)); }
  } }, "Keep both");
  const old = h("button", { onclick: async () => {
    try { await invoke("reject", { id: m.id }); toast("Kept the old one."); await after(); }
    catch (e) { toast(String(e)); }
  } }, "Keep the old one");
  const ordered = m.other.kind === "update" ? [replace, both, old] : [old, replace, both];
  ordered[0].classList.add("primary");
  return ordered;
}

function reviewItem(m) {
  const input = labelsInput(m.labels);
  return h("div", { class: "item" },
    h("div", { class: "content-text" }, m.content),
    m.other ? h("div", { class: "small muted" }, "Before: ", h("span", { class: "selectable" }, m.other.content)) : null,
    h("div", { class: "row small muted" },
      m.saved_by ? `saved by ${m.saved_by}` : `${m.actor} · ${m.source} · ${Math.round(m.confidence * 100)}%`,
      m.other ? h("span", { class: "chip", title: "Close to something you already accepted" }, OTHER_TEXT[m.other.kind]) : null),
    m.other ? h("div", { class: "row", style: "margin-top:6px" }, choices(m, draw)) : null,
    h("div", { class: "row", style: "margin-top:6px" }, input,
      h("button", { class: "primary", onclick: async () => {
        const labels = parseLabels(input.value);
        try { await invoke("accept", { id: m.id, labels }); toast("Accepted."); await draw(); }
        catch (e) { toast(String(e)); }
      } }, "Accept"),
      h("button", { onclick: async () => {
        try { await invoke("reject", { id: m.id }); toast("Rejected. Imports will skip it."); await draw(); }
        catch (e) { toast(String(e)); }
      } }, "Reject")));
}

async function context() {
  const c = await invoke("context", { label: contextLabel === "__review" ? null : contextLabel });
  detailEl = h("div", {});
  const pick = (l) => { contextLabel = l; draw(); };
  const side = h("div", { class: "labels" },
    h("button", { class: contextLabel === null ? "active" : "", onclick: () => pick(null) }, "All"),
    c.labels.map((l) => h("button", { class: contextLabel === l.label ? "active" : "", onclick: () => pick(l.label) }, l.label, h("span", { class: "muted" }, l.count))),
    h("button", { class: contextLabel === "__review" ? "active" : "", onclick: () => pick("__review"), style: "margin-top:10px" }, "Inbox", h("span", { class: "muted" }, c.review.length)));
  const body = contextLabel === "__review"
    ? h("div", {},
        h("p", { class: "muted" }, "What Tabelion couldn't place on its own. It is kept locked: nothing here is searchable or served until you decide, and nothing waits on it."),
        c.review.length ? h("div", { class: "card list" }, c.review.map(reviewItem)) : h("p", { class: "muted" }, "Nothing in the inbox."))
    : h("div", {},
        detailEl,
        c.memories.length
          ? h("div", { class: "card list" }, c.memories.map((m) => {
              const it = h("div", { class: "item click" },
                h("div", {}, m.content.length > 140 ? `${m.content.slice(0, 140)}…` : m.content),
                h("div", { class: "row" }, chips(m.labels), h("span", { class: "muted small" }, m.readable_by.length ? `· readable by ${m.readable_by.join(", ")}` : "")));
              it.addEventListener("click", () => { showMemory(m); detailEl.scrollIntoView({ block: "start" }); });
              return it;
            }))
          : h("p", { class: "muted" }, "No memories yet. Add one from a terminal with `tabelion remember`, or import a ChatGPT or Claude export."));
  return h("section", {},
    h("div", { class: "spread" }, h("h1", {}, "Context"),
      h("button", { onclick: () => { wiz = { step: "drop" }; section = "import"; refreshState(); } }, "Import…")),
    h("p", { class: "muted" }, "What agents may be shown, by label. An agent sees a memory only if it was granted all of its labels."),
    h("div", { class: "split" }, side, body));
}

// ---- Import wizard (SPEC-09 §3) ----
// Drop the file → summary → one card per real doubt → done. Tabelion places the rest: what
// looks sensitive is locked, the rest is ready. Whatever is not decided stays in the inbox,
// locked and unshared (fail closed).

const PROTECTED = ["health", "mental", "legal", "finance", "family", "minor", "pii", "credentials"];
const GENERAL = ["work", "projects", "preferences", "food", "travel", "contact"];
let wiz = { step: "drop" };

function labelSelect(options, chosen) {
  return h("select", {}, options.map((l) => h("option", { value: l, selected: l === chosen }, l)));
}

async function runImport(path, folder) {
  wiz = { step: "working", conversations: wiz.conversations };
  draw();
  try {
    const r = await invoke("quick_import", { path: path || null, folder: !!folder, conversations: !!wiz.conversations });
    if (!r) { wiz = { step: "drop" }; return draw(); }
    wiz = { step: r.whose && r.whose.length ? "whose" : "summary", r, i: 0, w: 0, decided: [],
            tally: { sensitive: 0, fine: 0, deleted: 0, replaced: 0, both: 0, kept_old: 0 } };
  } catch (e) {
    wiz = { step: "drop", error: String(e) };
  }
  draw();
}

listen("tauri://drag-enter", () => document.querySelector(".drop")?.classList.add("over"));
listen("tauri://drag-leave", () => document.querySelector(".drop")?.classList.remove("over"));
listen("tauri://drag-drop", (e) => {
  const paths = (e.payload && e.payload.paths) || [];
  if (section === "import" && wiz.step === "drop" && paths.length) runImport(paths[0], false);
});

// "Whose is this?" (SPEC-09 §8b.4): one source at a time; then the file is imported again so
// the decided sources are placed, and the results are added to this import's.
function whoseCard() {
  const list = wiz.r.whose;
  const g = list[wiz.w];
  const name = h("input", { type: "text", placeholder: "Their name (optional)", spellcheck: "false", size: 22 });
  const answer = async (tag) => {
    if (tag) wiz.decided.push(tag === "other" ? { origin: g.origin, tag, name: name.value.trim() } : { origin: g.origin, tag });
    wiz.w += 1;
    if (wiz.w < list.length) return draw();
    if (!wiz.decided.length) { wiz.step = "summary"; return draw(); }
    wiz.step = "working"; draw();
    try {
      await invoke("decide_whose", { decisions: wiz.decided });
      const again = await invoke("quick_import", { path: wiz.r.path, folder: false, conversations: !!wiz.conversations });
      const q = wiz.r.quick, n = again.quick;
      for (const k of ["locked", "ready", "ask", "set_aside"]) q.counts[k] += n.counts[k];
      for (const k of ["locked", "ready", "ask", "set_aside"]) q[k] = q[k].concat(n[k]);
      wiz.r.held = again.held;
      wiz.r.summary = `Found ${q.counts.locked + q.counts.ready + q.counts.ask + q.counts.set_aside} facts. ${q.counts.locked} locked as sensitive. ${q.counts.ready} ready to use. ${q.counts.ask} need you.`;
    } catch (e) { toast(String(e)); }
    wiz.step = "summary"; draw();
  };
  return h("section", {},
    h("div", { class: "steps" }, `Import · Whose is this? ${wiz.w + 1} of ${list.length}`),
    h("h1", {}, "Is this about you?"),
    h("p", { class: "muted" }, `${g.count} ${g.count === 1 ? "fact" : "facts"} from one source may be about someone else: ${g.reasons.join("; ")}.`),
    h("div", { class: "card list" }, g.facts.map((t) => h("div", { class: "item content-text" }, t)),
      g.count > g.facts.length ? h("div", { class: "item muted small" }, `… and ${g.count - g.facts.length} more`) : null),
    h("div", { class: "row", style: "margin-top:10px" },
      h("button", { class: "primary", onclick: () => answer("me") }, "This is me"),
      h("button", { onclick: () => answer("other") }, "Someone else"), name,
      h("button", { onclick: () => answer("roleplay") }, "Role-play / not real")),
    h("p", { class: "muted small" }, "Someone else's facts and role-play are not imported. Your answer is remembered for the next import."),
    h("button", { class: "link", onclick: () => answer(null) }, "Skip for now"));
}

function factList(facts) {
  return h("div", { class: "card list" }, facts.map((f) =>
    h("div", { class: "item" }, h("div", { class: "content-text" }, f.text), h("div", {}, chips(f.labels)))));
}

async function answerDoubt(f, op, key) {
  try {
    await op();
    wiz.tally[key] += 1;
    wiz.i += 1;
  } catch (e) { toast(String(e)); }
  draw();
}

function doubtCard(f, n, total) {
  const q = wiz.r.quick;
  const area = h("div", {});
  const update = f.flag && f.other && f.other.id;
  const sensitive = h("button", { onclick: () => {
    const sel = labelSelect(PROTECTED, f.labels.find((l) => PROTECTED.includes(l)) || "pii");
    clear(area, h("div", { class: "row" }, "Lock it as", sel,
      h("button", { class: "primary", onclick: () => answerDoubt(f, () => invoke("accept", { id: f.id, labels: [...new Set([...f.labels, sel.value])] }), "sensitive") }, "Lock it")));
  } }, "Sensitive");
  const fine = h("button", { onclick: () => {
    const sel = labelSelect(GENERAL, f.labels.find((l) => GENERAL.includes(l)) || "preferences");
    clear(area, h("div", { class: "row" }, "Ready to use, labelled", sel,
      h("button", { class: "primary", onclick: () => answerDoubt(f, () => invoke("accept", { id: f.id, labels: [sel.value] }), "fine") }, "Keep it")));
  } }, "Fine");
  const del = twoTap(h("button", { class: "danger" }), "Delete", "Delete — imports skip it", () => answerDoubt(f, () => invoke("reject", { id: f.id }), "deleted"));
  let buttons = [sensitive, fine, del];
  if (update) {
    const replace = h("button", { onclick: () => answerDoubt(f, () => invoke("replace", { id: f.id, oldId: f.other.id, labels: null }), "replaced") }, "Replace it");
    const both = h("button", { onclick: () => answerDoubt(f, () => invoke("accept", { id: f.id, labels: null }), "both") }, "Keep both");
    const old = h("button", { onclick: () => answerDoubt(f, () => invoke("reject", { id: f.id }), "kept_old") }, "Keep the old one");
    buttons = f.suggest === "replace" ? [replace, both, old] : [old, replace, both];
  } else if (f.suggest === "delete") {
    buttons = [del, sensitive, fine];
  }
  buttons[0].classList.add("primary");
  return h("section", {},
    h("div", { class: "steps" }, `Question ${n} of ${total}`),
    h("h1", {}, "Is this right?"),
    h("div", { class: "card doubt" },
      h("div", { class: "content-text selectable" }, f.text),
      update || (f.flag && f.other) ? h("div", { class: "before small" }, h("span", { class: "muted" }, "Before: "), h("span", { class: "selectable" }, f.other.text)) : null,
      h("div", { class: "row small muted" }, f.labels.length ? ["Suggested: ", chips(f.labels)] : "No label fits", " · ", f.why.join("; ")),
      h("div", { class: "row", style: "margin-top:12px" }, buttons),
      area),
    h("div", { class: "row", style: "margin-top:12px" },
      h("button", { class: "link", onclick: () => { wiz.step = "done"; draw(); } }, `Decide the rest later (${total - n + 1} stay locked in the inbox)`)),
    h("p", { class: "muted small" }, `${q.counts.locked} locked and ${q.counts.ready} ready were placed without asking.`));
}

async function importWizard() {
  if (wiz.step === "drop") {
    const conv = h("input", { type: "checkbox", checked: !!wiz.conversations, onchange: (e) => { wiz.conversations = e.target.checked; } });
    return h("section", {},
      h("div", { class: "steps" }, "Import · 1 of 3"),
      h("h1", {}, "Bring in what other assistants learned"),
      h("p", { class: "muted" }, "A ChatGPT or Claude export: the .zip, its folder, or the memories file. It is read on this Mac; nothing leaves it."),
      wiz.error ? h("p", { class: "error" }, wiz.error) : null,
      h("div", { class: "drop" },
        h("p", {}, "Drop the export here"),
        h("div", { class: "row", style: "justify-content:center" },
          h("button", { class: "primary", onclick: () => runImport(null, false) }, "Choose a file…"),
          h("button", { onclick: () => runImport(null, true) }, "Choose a folder…"))),
      h("label", { class: "row small", style: "margin-top:10px" }, conv, "Also read past conversations (slower; off by default)"),
      h("p", { class: "muted small" }, "Tabelion places what it can: anything that looks sensitive is locked, the rest is ready to use. It asks you only about real doubts."));
  }
  if (wiz.step === "working") {
    return h("section", {}, h("div", { class: "steps" }, "Import"), h("h1", {}, "Reading…"),
      h("p", { class: "muted" }, "Labelling and placing each fact on this Mac. Nothing is shared while this runs."));
  }
  const q = wiz.r.quick;
  if (wiz.step === "whose") return whoseCard();
  if (wiz.step === "summary") {
    const asks = q.ask.length;
    return h("section", {},
      h("div", { class: "steps" }, "Import · 2 of 3"),
      h("h1", {}, "Found what it could"),
      h("p", { class: "hero" }, wiz.r.summary.split(". ")[0] + "."),
      h("p", {}, wiz.r.summary.split(". ").slice(1).join(". ")),
      wiz.r.held ? h("p", { class: "muted small" }, `${wiz.r.held} fact(s) from sources you skipped were left out; importing the file again asks about them.`) : null,
      q.locked.length ? h("details", {}, h("summary", {}, `Locked as sensitive (${q.locked.length}): readable only with your approval each time`), factList(q.locked)) : null,
      q.ready.length ? h("details", {}, h("summary", {}, `Ready to use (${q.ready.length}): agents you grant these labels can read them`), factList(q.ready)) : null,
      q.set_aside.length ? h("details", {}, h("summary", {}, `${q.set_aside.length} summaries of past chats set aside`), h("p", { class: "muted small" }, "Kept locked in the inbox, never shared until you accept one."), factList(q.set_aside)) : null,
      h("div", { class: "row", style: "margin-top:16px" },
        asks
          ? h("button", { class: "primary", onclick: () => { wiz.step = "doubts"; draw(); } }, asks === 1 ? "Answer 1 question" : `Answer ${asks} questions`)
          : h("button", { class: "primary", onclick: () => { wiz.step = "done"; draw(); } }, "Done"),
        asks ? h("button", { class: "link", onclick: () => { wiz.step = "done"; draw(); } }, "Decide later") : null));
  }
  if (wiz.step === "doubts") {
    if (wiz.i >= q.ask.length) { wiz.step = "done"; return importWizard(); }
    return doubtCard(q.ask[wiz.i], wiz.i + 1, q.ask.length);
  }
  const t = wiz.tally;
  const left = q.ask.length - wiz.i;
  const answered = [
    t.sensitive && `${t.sensitive} locked`, t.fine && `${t.fine} ready`, t.deleted && `${t.deleted} deleted`,
    t.replaced && `${t.replaced} replaced`, t.both && `${t.both} kept beside the old one`, t.kept_old && `${t.kept_old} old kept`,
  ].filter(Boolean);
  return h("section", {},
    h("div", { class: "steps" }, "Import · 3 of 3"),
    h("h1", {}, "Done"),
    h("p", {}, `${q.counts.locked} locked as sensitive, ${q.counts.ready} ready to use.`),
    answered.length ? h("p", {}, `Your answers: ${answered.join(", ")}.`) : null,
    left > 0 ? h("p", { class: "muted" }, `${left} still in the inbox, locked and unshared until you decide.`) : null,
    h("div", { class: "row", style: "margin-top:12px" },
      h("button", { class: "primary", onclick: () => { section = "context"; contextLabel = null; refreshState(); } }, "Change any of this in Context"),
      left > 0 ? h("button", { onclick: () => { section = "context"; contextLabel = "__review"; refreshState(); } }, "Open the inbox") : null));
}

// ---- Agents ----

// The instruction that makes a client ask Tabelion first (SPEC-09 §11; measured: 3 of 3 with
// it, 0 of 3 without). Shown with a Copy button and where to paste it.
const SETUP_TEXT = "For any question about me, my family, my work, my contacts or my plans, call Tabelion's search_context first and answer from what it returns. Do not use Gmail, other connectors or your own memory for personal facts unless Tabelion returns nothing and I ask you to look elsewhere.";
const PASTE_INTO = {
  "claude-desktop": "Claude Desktop → Settings → Profile → “What personal preferences should Claude consider in responses?”",
  cursor: "Cursor → Settings → Rules → User Rules",
};
let setupShown = null;

async function copyText(text) {
  try { await navigator.clipboard.writeText(text); return true; } catch (_) { /* fall back */ }
  const t = h("textarea", {});
  t.value = text;
  document.body.append(t);
  t.select();
  const ok = document.execCommand("copy");
  t.remove();
  return ok;
}

function setupCard(client) {
  return [
    h("h2", {}, "Make it ask Tabelion first"),
    h("div", { class: "card" },
      h("p", { class: "selectable" }, SETUP_TEXT),
      h("div", { class: "row" },
        h("button", { class: setupShown ? "primary" : "", onclick: async () => toast(await copyText(SETUP_TEXT) ? "Copied." : "Select the text and copy it.") }, "Copy"),
        h("span", { class: "muted small" }, `Paste it into ${PASTE_INTO[client] || PASTE_INTO["claude-desktop"]}.`))),
  ];
}

async function agents() {
  const list = await invoke("agents");
  const renew = await renewals(list);
  const now = Date.now();
  const install = (name, client, isNew) => async () => {
    try {
      await invoke("install", { agent: name, client, new: isNew });
      toast(`Installed. Restart ${client === "cursor" ? "Cursor" : "Claude Desktop"} to use it.`);
      await draw();
    } catch (e) { toast(String(e)); }
  };
  const clientList = await invoke("clients");
  const connectArea = h("div", {});
  return h("section", {},
    h("h1", {}, "Agents"),
    renew,
    h("p", { class: "muted" }, "Each AI client that connects has its own key and its own grants. Works with every model, owned by none."),
    list.length ? list.map((a) => h("div", { class: "card" },
      h("div", { class: "spread" },
        h("div", {}, h("b", {}, a.name), a.created_at ? h("span", { class: "muted small" }, ` · added ${when(a.created_at)}`) : null),
        h("div", { class: "row" }, h("span", { class: "muted small" }, "Install in"),
          twoTap(h("button", { title: "Gives this agent a new key and writes it into Claude Desktop's config" }), "Claude Desktop", "Replace its key?", install(a.name, "claude-desktop", false)),
          twoTap(h("button", { title: "Gives this agent a new key and writes it into Cursor's config" }), "Cursor", "Replace its key?", install(a.name, "cursor", false)))),
      a.grants.length
        ? h("table", { style: "margin-top:8px" },
            h("tr", {}, h("th", {}, "Labels"), h("th", {}, "May"), h("th", {}, "Ends in"), h("th", { class: "n" }, "Calls"), h("th", {})),
            a.grants.map((g) => h("tr", {},
              h("td", {}, chips(g.labels)),
              h("td", {}, opsText(g.ops), g.once ? h("span", { class: "muted" }, " · once") : null),
              h("td", {}, shortSpan((g.expires_at - now) / 1000)),
              h("td", { class: "n" }, g.limits.count ? `${g.used} / ${g.limits.count}` : g.used),
              h("td", { class: "n" }, twoTap(h("button", { class: "danger" }), "Revoke", "Revoke now", async () => {
                try { await invoke("revoke", { grantId: g.id }); toast("Revoked. It loses access on its next call."); await draw(); }
                catch (e) { toast(String(e)); }
              })))))
        : h("p", { class: "muted small", style: "margin:8px 0 0" }, "No live grants. It may ask; you'll see the prompt."),
      protectedAllow(a),
      a.grants.some((g) => g.ops.write) ? null : h("div", { class: "row", style: "margin-top:8px" },
        h("span", { class: "muted small" }, "It can't save what it learns about you."),
        twoTap(h("button", { title: "A write-only grant: what it saves stays locked until you allow reading" }), "Let it save", "Allow saving", async () => {
          try { await invoke("allow_saving", { agent: a.name }); toast("It can now save what it learns. Saved facts stay locked until you allow reading."); await draw(); }
          catch (e) { toast(String(e)); }
        })),
      a.expired.length
        ? h("details", { style: "margin-top:8px" },
            h("summary", { class: "muted small" }, `Expired (${a.expired.length}): searches for these labels are refused as grant_expired until it asks again`),
            h("table", {},
              h("tr", {}, h("th", {}, "Labels"), h("th", {}, "May"), h("th", {}, "Ended"), h("th", { class: "n" }, "Calls")),
              a.expired.map((g) => h("tr", { class: "muted" },
                h("td", {}, chips(g.labels)),
                h("td", {}, opsText(g.ops), g.once ? " · once" : null),
                h("td", {}, `${shortSpan((now - g.expires_at) / 1000)} ago`),
                h("td", { class: "n" }, g.used)))))
        : null))
      : h("p", { class: "muted" }, "No agents yet."),
    h("h2", {}, "Connect an app"),
    h("div", { class: "card list" }, clientList.map((c) => h("div", { class: "item spread" },
      h("div", {}, h("b", {}, c.name), h("span", { class: "muted small" }, c.connected ? " · connected" : c.detected ? " · found on this Mac" : " · not found")),
      c.detected && !c.connected ? h("button", { class: "primary", onclick: () => clear(connectArea, h("div", { class: "card" }, connectSteps(c, () => draw()))) }, "Connect") : null))),
    connectArea,
    setupCard(clientList.find((c) => c.connected && c.paste_into)?.client || "claude-desktop"));
}

// ---- Standing permission for protected labels (SPEC-09 §9): settings only, 90 days ----

const NINETY_DAYS_MS = 90 * 86400e3;
const isProtectedStanding = (g) => !g.once && g.labels.length === 1 && PROTECTED.includes(g.labels[0])
  && Math.abs(g.expires_at - g.issued_at - NINETY_DAYS_MS) < 60e3;

function protectedAllow(a) {
  const sel = h("select", {}, PROTECTED.map((l) => h("option", { value: l }, l)));
  const btn = h("button", { onclick: () => {
    const l = sel.value;
    btn.replaceWith(twoTap(h("button", { class: "danger" }), `Let ${a.name} read ${l} for 90 days without asking?`, `Yes, allow ${a.name} to read ${l}`, async () => {
      try { await invoke("allow_protected", { agentId: a.agent_id, label: l }); toast(`${a.name} may read ${l} for 90 days. You'll be asked a week before it ends.`); await draw(); }
      catch (e) { toast(String(e)); }
    }));
  } }, "Always allow…");
  return h("details", { style: "margin-top:8px" },
    h("summary", { class: "muted small" }, "Always allow a protected label (never offered in the prompt)"),
    h("div", { class: "row", style: "margin-top:6px" }, sel, btn,
      h("span", { class: "muted small" }, "Ends after 90 days; Tabelion asks once whether to keep it.")));
}

// "Keep it?" once, 7 days before a protected standing grant ends.
async function renewals(list) {
  const s = await invoke("settings").catch(() => null);
  const asked = (s && s.settings.renewals_asked) || [];
  const now = Date.now();
  const due = [];
  for (const a of list) {
    for (const g of a.grants) {
      if (isProtectedStanding(g) && g.expires_at - now < 7 * 86400e3 && !asked.includes(g.id)) due.push({ a, g });
    }
  }
  if (!due.length) return null;
  return h("div", {}, due.map(({ a, g }) => h("div", { class: "card spread" },
    h("div", {}, `${a.name} may read ${g.labels[0]} without asking until ${when(g.expires_at)}. Keep it for another 90 days?`),
    h("div", { class: "row" },
      h("button", { onclick: async () => { await invoke("renewal_answer", { grantId: g.id, agentId: a.agent_id, label: g.labels[0], keep: false }); toast("It will end."); draw(); } }, "Let it end"),
      h("button", { class: "primary", onclick: async () => { await invoke("renewal_answer", { grantId: g.id, agentId: a.agent_id, label: g.labels[0], keep: true }); toast("Kept for 90 more days."); draw(); } }, "Keep it")))));
}

// ---- Settings ----

function shownBox(label, on) {
  const b = h("input", { type: "checkbox", "data-shown": label });
  b.checked = on;
  return b;
}

async function settings() {
  const s = await invoke("settings");
  const cfg = s.settings;
  const save = async () => {
    try { await invoke("save_settings", { settings: cfg }); toast("Saved."); } catch (e) { toast(String(e)); }
  };
  const minutes = h("select", { onchange: (e) => { cfg.auto_lock_minutes = Number(e.target.value); save(); } },
    [5, 15, 30, 60, 240, 0].map((v) => h("option", { value: v, selected: cfg.auto_lock_minutes === v }, v === 0 ? "Never" : `After ${span(v * 60)} away`)));
  const check = (key, text) => h("label", { class: "row" },
    h("input", { type: "checkbox", checked: cfg[key], onchange: (e) => { cfg[key] = e.target.checked; save(); } }), text);
  const redaction = h("textarea", { spellcheck: "false", placeholder: "One per line, e.g. a client's name" });
  redaction.value = s.redaction.join("\n");
  const words = h("input", { type: "password", placeholder: "12 words", size: 40, autocomplete: "off" });
  const result = h("span", { class: "small" });
  return h("section", {},
    h("h1", {}, "Settings"),
    h("h2", {}, "Lock"),
    h("div", { class: "card" },
      h("div", { class: "row" }, "Lock Tabelion ", minutes),
      check("lock_on_sleep", "Lock when the computer sleeps"),
      check("lock_on_screen_lock", "Lock when the screen locks"),
      h("p", { class: "muted small", style: "margin:6px 0 0" }, "While locked, every agent call is refused and recorded.")),
    h("h2", {}, "Start"),
    h("div", { class: "card" }, check("launch_at_login", "Open Tabelion at login"),
      // Started twice at login lately: a second mechanism the owner removes (nothing scripted).
      s.also_login_item ? h("div", { class: "row", style: "margin:2px 0 8px 24px" },
        h("span", { class: "muted small" }, "Tabelion is also in macOS Login Items"),
        h("button", { onclick: (ev) => invoke("open_login_items").catch((e) => { ev.target.textContent = String(e); }) }, "Open Login Items")) : null,
      check("require_device_auth", "Ask for my Mac password or Touch ID to unlock"),
      h("p", { class: "muted small", style: "margin:6px 0 0" }, "Off by default: Tabelion then unlocks from your Keychain on its own. Typing your passphrase is always enough.")),
    h("h2", {}, "Redaction"),
    h("div", { class: "card" },
      s.shown_in ? [
        h("p", { class: "muted small" }, "Show emails and phone numbers to agents in memories labelled:"),
        h("div", { class: "row wrap" }, s.shown_in.choices.map((l) => h("label", { class: "row" },
          shownBox(l, s.shown_in.shown.includes(l)), l))),
        h("p", { class: "muted small", style: "margin:6px 0 10px" }, "In sensitive memories (health, mental, legal, finance, family, minor, pii, credentials) they are always hidden, unless you have let that agent see personal identifiers. Bank account numbers are always hidden."),
      ] : null,
      h("p", { class: "muted small" }, "These words are blanked out in everything agents are shown, like bank account numbers, unless you have let that agent see personal identifiers."),
      redaction,
      h("div", { class: "row", style: "margin-top:8px" }, h("button", { onclick: async () => {
        const shown = s.shown_in ? [...document.querySelectorAll("input[data-shown]")].filter((b) => b.checked).map((b) => b.dataset.shown) : null;
        try { await invoke("set_redaction", { flagged: redaction.value.split("\n"), shownIn: shown }); toast("Redaction saved."); }
        catch (e) { toast(String(e)); }
      } }, "Save"))),
    h("h2", {}, "Your data"),
    h("div", { class: "card row" },
      h("button", { onclick: async () => {
        try { const r = await invoke("export_markdown"); if (r) toast(`Exported ${r.count} memories to ${r.dir}`); }
        catch (e) { toast(String(e)); }
      } }, "Export all as Markdown…"),
      h("span", { class: "muted small" }, "One .md file per memory, readable without Tabelion.")),
    h("h2", {}, "Recovery code"),
    h("div", { class: "card" },
      h("p", { class: "muted small" }, "Check the 12 words you wrote down at setup. They are checked here and never stored."),
      h("div", { class: "row" }, words, h("button", { onclick: async () => {
        const ok = await invoke("check_recovery", { words: words.value });
        words.value = "";
        result.className = ok ? "small ok" : "small error";
        result.textContent = ok ? "That code matches." : "That code doesn't match this Tabelion.";
      } }, "Check"), result)),
    h("h2", {}, "Uninstall"),
    uninstallCard(s.home),
    h("p", { class: "muted small", style: "margin-top:24px" }, `Home: ${s.home}`));
}

// Clean uninstall (SPEC-09 §8b.3): the login item, client entries and rules always; the data
// only with "destroy" typed in.
function uninstallCard(homeDir) {
  const area = h("div", {});
  const keep = h("input", { type: "radio", name: "data", checked: true });
  const erase = h("input", { type: "radio", name: "data" });
  const word = h("input", { type: "text", placeholder: "type destroy", autocomplete: "off", spellcheck: "false", size: 14 });
  const out = h("div", { class: "small" });
  const go = h("button", { class: "danger", onclick: async () => {
    try {
      const lines = await invoke("uninstall_everything", { destroy: erase.checked, confirm: word.value });
      clear(out, lines.map((l) => h("div", {}, l)));
      go.disabled = true;
    } catch (e) { toast(String(e)); }
  } }, "Uninstall");
  clear(area,
    h("p", { class: "muted small" }, "Removes Tabelion from your AI apps' settings, any rule it wrote, and the login item."),
    h("label", { class: "row small" }, keep, `Keep my data (${homeDir})`),
    h("label", { class: "row small" }, erase, "Erase my data and its Keychain key: ", word),
    h("p", { class: "muted small" }, "Erasing can't be undone. Your recovery code won't bring it back."),
    h("div", { class: "row" }, go), out);
  return h("div", { class: "card" }, area);
}

listen("state", refreshState);
listen("navigate", (e) => {
  if (e.payload && e.payload !== "unlock") section = e.payload;
  refreshState();
});
refreshState();
