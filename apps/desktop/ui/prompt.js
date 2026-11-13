// The approval prompt: one request at a time, three explicit choices, nothing pre-selected.
// Narrowing labels is a tap on a chip; the decision is a second tap. Never auto-approves.
"use strict";

const $ = (id) => document.getElementById(id);
let current = null;      // the request shown
let kept = new Set();    // labels the owner keeps (narrowing)
let ttl = null;          // seconds "Allow for" grants: one of ttlChoices(current)
let state = {};
// Clicks are ignored for a moment after a request appears, so a click meant for another
// window can't land on Allow when the prompt pops up under the pointer.
const SETTLE_MS = 700;
let settledAt = 0;
let shownId = null;
let facts = [];          // locked facts behind the prompt (owner only), as memory views
let relabelled = new Set(); // labels the facts the owner called "not sensitive" now carry
// Everyday labels: the only ones "Always for this app" is offered for (SPEC-09 §5).
const GENERAL = ["work", "projects", "preferences", "food", "travel", "contact"];
const isGeneral = (l) => GENERAL.includes(l);

// TTL chips: 10 min, 1 h and the agent's ask, never longer than the ask (a TTL can only
// shorten). The shortest is suggested (selected), so a one-off question gets a short grant.
function ttlChoices(req) {
  return [...new Set([600, 3600, req.ttl_secs])].filter((t) => t <= req.ttl_secs).sort((a, b) => a - b);
}

function renderTtl() {
  const ask = current.ttl_secs;
  clear($("ttl-chips"), ttlChoices(current).map((t) => {
    const b = h("button", {
      class: t === ttl ? "chip ttl sel" : "chip ttl",
      title: t === ask ? "What the agent asked for" : "A shorter grant than the agent asked for",
    }, t === ask ? `${shortSpan(t)} (asked)` : shortSpan(t));
    b.addEventListener("click", () => { ttl = t; renderTtl(); renderButtons(); });
    return b;
  }));
}

function narrowed() {
  return current && kept.size < current.labels.length;
}

function settle() {
  settledAt = Date.now() + SETTLE_MS;
  for (const b of document.querySelectorAll(".actions button")) b.disabled = true;
  setTimeout(renderButtons, SETTLE_MS + 10);
}

function renderButtons() {
  if (!current) return;
  if (Date.now() < settledAt) return;
  $("deny").disabled = false;
  const locked = !state.unlocked;
  $("allow").textContent = `Allow for ${shortSpan(ttl)}`;
  $("allow").disabled = locked || kept.size === 0;
  $("once").disabled = locked || kept.size === 0;
  // "Always" only when every label kept is an everyday one; never for protected labels.
  const always = kept.size > 0 && [...kept].every(isGeneral);
  $("always").classList.toggle("hidden", !always);
  $("always").disabled = locked;
  if (locked) {
    clear($("hint"), "Unlock Tabelion to allow. ", h("button", { class: "link", onclick: () => invoke("show_main", { section: "unlock" }) }, "Unlock…"));
  } else if (kept.size === 0) {
    $("hint").textContent = "Keep at least one label, or deny.";
  } else if (narrowed()) {
    $("hint").textContent = `Only ${[...kept].join(", ")}.`;
  } else {
    $("hint").textContent = "";
  }
}

function render(list) {
  current = list[0] || null;
  if (!current) {
    invoke("hide_prompt");
    return;
  }
  if (current.request_id !== shownId) {
    shownId = current.request_id;
    kept = new Set(current.labels);
    ttl = ttlChoices(current)[0];
    facts = [];
    relabelled = new Set();
    settle();
    loadFacts(current);
  }
  $("agent").textContent = current.agent || "An agent";
  const more = list.length > 1 ? ` · 1 of ${list.length} waiting` : "";
  $("sub").textContent = `asks for access · ${when(current.at)}${more}`;
  $("reason-wrap").classList.toggle("hidden", !current.reason);
  $("reason").textContent = current.reason || "";
  clear($("ops"), opsSentence(current.ops).map((s) => h("div", {}, s)));
  $("labels-title").textContent = current.labels.length > 1 ? "Memories labelled (tap to leave one out)" : "Memories labelled";
  clear($("labels"), current.labels.map((l) => {
    const b = h("button", { class: kept.has(l) ? "chip" : "chip off", title: "Tap to leave this label out" }, l);
    b.addEventListener("click", () => {
      if (kept.has(l)) kept.delete(l); else kept.add(l);
      b.classList.toggle("off", !kept.has(l));
      renderButtons();
    });
    return b;
  }));
  renderTtl();
  const lim = limitsText(current.limits);
  $("ttl").textContent = lim || "";
  $("hidden-note").classList.toggle("hidden", !current.contacts_hidden);
  renderButtons();
}

// The locked facts that raised this prompt: read by the app itself, shown only here.
async function loadFacts(req) {
  facts = [];
  renderFacts();
  if (!req.matching || !req.matching.length) return;
  try {
    const got = await invoke("memories", { ids: req.matching });
    if (current && current.request_id === req.request_id) {
      facts = got;
      renderFacts();
    }
  } catch (_) { /* locked: the facts stay hidden */ }
}

function renderFacts() {
  $("facts-wrap").classList.toggle("hidden", !facts.length);
  clear($("facts"), facts.map((m) => {
    const general = m.labels.filter(isGeneral);
    const pick = h("select", { title: "The everyday label it gets instead" },
      GENERAL.map((l) => h("option", { value: l, selected: l === (general[0] || "preferences") }, l)));
    return h("div", { class: "fact" },
      h("div", {}, h("div", { class: "text selectable" }, m.content), h("div", {}, chips(m.labels))),
      h("div", { class: "row", style: "flex-wrap:nowrap" }, general.length ? null : pick,
        twoTap(h("button", { title: "Relabel this fact only; the label itself stays locked" }), "Not sensitive", "Relabel it", () => notSensitive(m, general.length ? general : [pick.value]))));
  }));
}

// "This isn't sensitive" (SPEC-09 §5): relabel that one fact to everyday labels, then drop
// from the request any protected label no listed fact still carries.
async function notSensitive(m, labels) {
  try {
    await invoke("relabel", { id: m.id, labels });
  } catch (e) {
    $("hint").textContent = String(e);
    return;
  }
  facts = facts.filter((f) => f.id !== m.id);
  labels.forEach((l) => relabelled.add(l));
  for (const l of [...kept]) {
    if (!isGeneral(l) && !facts.some((f) => f.labels.includes(l))) kept.delete(l);
  }
  // Nothing protected left behind this request: never ask for Deny (SPEC-09 §8b.5). The
  // call completes if the agent may already read the new labels; otherwise the request is
  // replaced by one for them.
  if (!facts.length && ![...kept].some((l) => !isGeneral(l))) {
    try {
      const r = await invoke("rerequest", { requestId: current.request_id, labels: [...relabelled] });
      $("hint").textContent = r.completed
        ? "Done: it may already read that, so it gets its answer."
        : "Now it only asks for everyday labels.";
    } catch (e) {
      $("hint").textContent = String(e);
    }
  }
  render(await invoke("pending"));
  renderFacts();
}

async function refresh() {
  try {
    state = await invoke("app_state");
    render(await invoke("pending"));
  } catch (e) {
    $("hint").textContent = String(e);
  }
}

async function answer(decision) {
  if (!current || Date.now() < settledAt) return;
  for (const b of document.querySelectorAll(".actions button")) b.disabled = true;
  try {
    await invoke("decide", { requestId: current.request_id, decision });
  } catch (e) {
    $("hint").textContent = String(e);
  }
  await refresh();
}

$("deny").addEventListener("click", () => answer("deny"));
$("once").addEventListener("click", () => answer({ allow_once: narrowed() ? { labels: [...kept] } : {} }));
$("always").addEventListener("click", () => {
  if (![...kept].every(isGeneral)) return;
  answer({ always: narrowed() ? { labels: [...kept] } : {} });
});
$("allow").addEventListener("click", () => {
  const labels = narrowed() ? [...kept] : null;
  answer({ allow: { ttl_secs: ttl, labels } });
});
// Esc closes the prompt and leaves the request waiting; Enter does nothing on purpose.
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape") invoke("hide_prompt");
  if (e.key === "Enter") e.preventDefault();
});
// Shown again (from the menu, or a new request): settle again.
window.addEventListener("focus", () => { if (current) settle(); });
listen("requests", refresh);
listen("state", refresh);
refresh();
