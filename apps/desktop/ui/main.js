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

// ---- shell ----

async function refreshState() {
  state = await invoke("app_state");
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
    const screen = { requests, record, context, agents, settings }[section] || record;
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

async function record() {
  const r = await invoke("record", { offsetMin: tz() });
  const w = r.week;
  const detail = h("div", {});
  const verify = h("span", { class: "small" });
  const hero = h("div", { class: "hero" }, "This week: ",
    h("b", {}, n(r.agents, "agent", "agents")), ", ",
    h("b", {}, n(w.reads, "read", "reads")), ", ",
    h("b", {}, n(w.actions, "action", "actions")), ", ",
    h("b", {}, `${w.denied} denied`), ".");
  const rows = r.rows.map((row) => {
    const tr = h("tr", { class: "click", title: "Show entries" },
      h("td", {}, row.day), h("td", {}, row.actor),
      h("td", { class: "n" }, row.counts.reads), h("td", { class: "n" }, row.counts.writes),
      h("td", { class: "n" }, row.counts.actions), h("td", { class: "n" }, row.counts.requests),
      h("td", { class: "n" }, row.counts.denied),
      h("td", { class: "n" }, row.counts.owner + row.counts.system));
    tr.addEventListener("click", async () => {
      const es = await invoke("record_entries", { actorKey: row.actor_key, day: row.day, offsetMin: tz() });
      clear(detail, h("h2", {}, `${row.actor} · ${row.day}`),
        h("div", { class: "card" }, h("table", {},
          h("tr", {}, h("th", {}, "#"), h("th", {}, "Time"), h("th", {}, "What"), h("th", {}, "Objects")),
          es.map((e) => h("tr", {},
            h("td", { class: "mono" }, e.seq),
            h("td", {}, new Date(e.ts).toLocaleTimeString(), e.clock_adjusted ? h("span", { class: "muted", title: "Clock adjusted: the writer raised the time to keep the record in order" }, " ⟳") : null),
            h("td", {}, e.what || e.op.replaceAll("_", " ")),
            h("td", {}, e.objects.length ? e.objects.map((id) =>
              h("button", { class: "link mono", title: "Open if it is a memory", onclick: () => openMemory(id) }, id.slice(0, 8))) : h("span", { class: "muted" }, "—")))))),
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
    h("p", { class: "muted" }, `Every call through the door, signed and chained. ${r.total_entries} entries in all.`),
    r.rows.length
      ? h("div", { class: "card" }, h("table", {},
          h("tr", {}, h("th", {}, "Day"), h("th", {}, "Who"), h("th", { class: "n" }, "Reads"), h("th", { class: "n" }, "Writes"),
            h("th", { class: "n" }, "Actions"), h("th", { class: "n" }, "Requests"), h("th", { class: "n" }, "Denied"), h("th", { class: "n" }, "Other")),
          rows))
      : h("p", { class: "muted" }, "Nothing recorded this week."),
    detail);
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
      h("div", {}, "From"), h("div", {}, `${m.actor} · ${m.source}${m.origin_ref ? ` · ${m.origin_ref}` : ""}`),
      h("div", {}, "Derived"), h("div", {}, `${m.derivation} · confidence ${Math.round(m.confidence * 100)}%`),
      h("div", {}, "Added"), h("div", {}, when(m.accepted_at || m.ts)),
      m.supersedes ? [h("div", {}, "Replaces"), h("div", { class: "mono" }, m.supersedes.slice(0, 8))] : null,
      m.forget_requested_by ? [h("div", {}, "Forget"), h("div", {}, `${m.forget_requested_by} asked to forget this`)] : null),
    h("div", { class: "row", style: "margin-top:12px" }, forget)));
}

function reviewItem(m) {
  const input = labelsInput(m.labels);
  return h("div", { class: "item" },
    h("div", { class: "content-text" }, m.content),
    h("div", { class: "row small muted" },
      `${m.actor} · ${m.source} · ${Math.round(m.confidence * 100)}%`,
      m.possible_duplicate ? h("span", { class: "chip", title: "Close to something you already accepted" }, "possible duplicate") : null),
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
    h("button", { class: contextLabel === "__review" ? "active" : "", onclick: () => pick("__review"), style: "margin-top:10px" }, "To review", h("span", { class: "muted" }, c.review.length)));
  const body = contextLabel === "__review"
    ? h("div", {},
        h("p", { class: "muted" }, "Proposed by agents or imported. Nothing here is searchable or served until you accept it."),
        c.review.length ? h("div", { class: "card list" }, c.review.map(reviewItem)) : h("p", { class: "muted" }, "Nothing to review."))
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
      h("button", { onclick: async () => {
        try {
          const out = await invoke("import");
          if (out) { toast("Imported. Review the proposals."); contextLabel = "__review"; await draw(); }
        } catch (e) { toast(String(e)); }
      } }, "Import…")),
    h("p", { class: "muted" }, "What agents may be shown, by label. An agent sees a memory only if it was granted all of its labels."),
    h("div", { class: "split" }, side, body));
}

// ---- Agents ----

async function agents() {
  const list = await invoke("agents");
  const now = Date.now();
  const install = (name, client, isNew) => async () => {
    try {
      await invoke("install", { agent: name, client, new: isNew });
      toast(`Installed. Restart ${client === "cursor" ? "Cursor" : "Claude Desktop"} to use it.`);
      await draw();
    } catch (e) { toast(String(e)); }
  };
  const name = h("input", { type: "text", placeholder: "name, e.g. claude-desktop", spellcheck: "false" });
  const client = h("select", {}, h("option", { value: "claude-desktop" }, "Claude Desktop"), h("option", { value: "cursor" }, "Cursor"));
  return h("section", {},
    h("h1", {}, "Agents"),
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
    h("h2", {}, "Connect a client"),
    h("div", { class: "card row" }, name, client,
      h("button", { class: "primary", onclick: () => name.value.trim() && install(name.value.trim(), client.value, true)() }, "Add and install")));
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
    h("div", { class: "card" }, check("launch_at_login", "Open Tabelion at login")),
    h("h2", {}, "Redaction"),
    h("div", { class: "card" },
      s.shown_in ? [
        h("p", { class: "muted small" }, "Show emails and phone numbers to agents in memories labelled:"),
        h("div", { class: "row wrap" }, s.shown_in.choices.map((l) => h("label", { class: "row" },
          shownBox(l, s.shown_in.shown.includes(l)), l))),
        h("p", { class: "muted small", style: "margin:6px 0 10px" }, "Protected labels (health, mental, legal, finance, family, minor, pii, credentials) always hide them unless a grant includes pii. IBANs are always hidden."),
      ] : null,
      h("p", { class: "muted small" }, "These strings are replaced in everything served to agents, as IBANs are, unless a grant includes the pii label."),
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
    h("p", { class: "muted small", style: "margin-top:24px" }, `Home: ${s.home}`));
}

listen("state", refreshState);
listen("navigate", (e) => {
  if (e.payload && e.payload !== "unlock") section = e.payload;
  refreshState();
});
refreshState();
