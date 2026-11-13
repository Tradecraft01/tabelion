// Shared by both windows. Every string from the daemon (agent names, labels, an agent's
// reason, memory text) is untrusted: it only ever becomes a text node, never markup.
"use strict";

const T = window.__TAURI__;
const invoke = (cmd, args) => T.core.invoke(cmd, args);
const listen = (name, fn) => T.event.listen(name, fn);

/** h("div", {class: "x", onclick: f}, "text", child, ...) — strings become text nodes. */
function h(tag, attrs, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === null || v === undefined || v === false) continue;
    if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else if (k === "class") e.className = v;
    else e.setAttribute(k, v === true ? "" : String(v));
  }
  for (const k of kids.flat(Infinity)) {
    if (k === null || k === undefined || k === false) continue;
    e.append(k instanceof Node ? k : document.createTextNode(String(k)));
  }
  return e;
}

function clear(e, ...kids) {
  e.replaceChildren(...kids.flat().filter(Boolean));
  return e;
}

function span(secs) {
  secs = Math.max(0, Math.round(secs));
  if (secs < 90) return `${secs} seconds`;
  const m = Math.round(secs / 60);
  if (m < 90) return m === 1 ? "1 minute" : `${m} minutes`;
  const hrs = Math.round(m / 60);
  if (hrs < 36) return hrs === 1 ? "1 hour" : `${hrs} hours`;
  const d = Math.round(hrs / 24);
  return d === 1 ? "1 day" : `${d} days`;
}

function shortSpan(secs) {
  const s = span(secs);
  return s.replace(" minutes", " min").replace(" minute", " min").replace(" seconds", " s");
}

function when(ms) {
  const d = new Date(ms);
  const today = new Date();
  const time = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  if (d.toDateString() === today.toDateString()) return time;
  return `${d.toLocaleDateString([], { month: "short", day: "numeric" })}, ${time}`;
}

function opsText(ops) {
  const out = [];
  if (ops.read) out.push("read");
  if (ops.write) out.push("propose memories");
  if (ops.act) out.push("log actions");
  return out.length ? out.join(", ") : "nothing";
}

function opsSentence(ops) {
  const out = [];
  if (ops.read) out.push("Read memories");
  if (ops.write) out.push("Propose new memories");
  if (ops.act) out.push("Log actions it takes");
  return out;
}

function limitsText(l) {
  const out = [];
  if (l && l.rate_per_min) out.push(`${l.rate_per_min} calls a minute`);
  if (l && l.count) out.push(`${l.count} calls in all`);
  return out.join(" · ");
}

function chips(labels) {
  return (labels || []).map((l) => h("span", { class: "chip" }, l));
}

function toast(text) {
  let t = document.querySelector(".toast");
  if (!t) document.body.append((t = h("div", { class: "toast" })));
  t.textContent = text;
  t.classList.add("show");
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => t.classList.remove("show"), 2600);
}

/** Two taps for anything irreversible: the first arms the button, the second acts. */
function twoTap(btn, label, armed, act) {
  btn.textContent = label;
  btn.addEventListener("click", async () => {
    if (btn.dataset.armed) {
      btn.disabled = true;
      try { await act(); } finally { btn.disabled = false; }
      return;
    }
    btn.dataset.armed = "1";
    btn.textContent = armed;
    setTimeout(() => { delete btn.dataset.armed; btn.textContent = label; }, 3500);
  });
  return btn;
}
