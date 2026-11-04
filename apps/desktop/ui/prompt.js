// The approval prompt: one request at a time, three explicit choices, nothing pre-selected.
// Narrowing labels is a tap on a chip; the decision is a second tap. Never auto-approves.
"use strict";

const $ = (id) => document.getElementById(id);
let current = null;      // the request shown
let kept = new Set();    // labels the owner keeps (narrowing)
let state = {};
// Clicks are ignored for a moment after a request appears, so a click meant for another
// window can't land on Allow when the prompt pops up under the pointer.
const SETTLE_MS = 700;
let settledAt = 0;
let shownId = null;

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
  $("allow").textContent = `Allow for ${shortSpan(current.ttl_secs)}`;
  $("allow").disabled = locked || kept.size === 0;
  // "Allow once" grants the labels as asked (ADR-0012); with labels left out, allow for a time.
  $("once").disabled = locked || narrowed();
  if (locked) {
    clear($("hint"), "Unlock Tabelion to allow. ", h("button", { class: "link", onclick: () => invoke("show_main", { section: "unlock" }) }, "Unlock…"));
  } else if (kept.size === 0) {
    $("hint").textContent = "Keep at least one label, or deny.";
  } else if (narrowed()) {
    $("hint").textContent = `Only ${[...kept].join(", ")}. Allow once uses the labels as asked.`;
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
    settle();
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
  const lim = limitsText(current.limits);
  $("ttl").textContent = span(current.ttl_secs) + (lim ? ` · ${lim}` : "");
  renderButtons();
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
$("once").addEventListener("click", () => answer({ allow_once: {} }));
$("allow").addEventListener("click", () => {
  const labels = narrowed() ? [...kept] : null;
  answer({ allow: { ttl_secs: current.ttl_secs, labels } });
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
