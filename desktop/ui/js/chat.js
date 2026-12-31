// One bot: its messages, the cards that wait for the user, and the prompt box.
import { h, icon, iconButton, button, busyButton, link, markdown, popover, closePopover, seconds, inShort } from "./dom.js";
import { call } from "./api.js";
import { app, ask, bot, go, markSeen, refresh, sideToggle, toast } from "./main.js";
import { composer } from "./compose.js";
import { planCard, accessCard } from "./cards.js";
import { openModels } from "./models.js";
import * as pane from "./pane.js";

let view = null;
const drafts = {};

export function open(main) {
  const id = app.id;
  const talk = h("div", { class: "talk", role: "log", "aria-live": "polite" });
  const scroll = h("div", { class: "scroll", tabindex: "-1" }, talk);
  const title = h("button", { type: "button", class: "title", title: "Rename", onclick: () => rename(title) });
  const says = h("span", { class: "says" });
  const more = iconButton("more", "More", () => moreMenu(more));
  const compose = composer({
    placeholder: "Message this bot",
    value: drafts[id] ?? "",
    plus: plusMenu,
    send: async (text) => { const { message } = await call("send", { id, text }); if (view?.id === id) { add([message]); toEnd(); poll(true); } },
    stop: async () => { await call("stop", { id }).catch((e) => toast(e.message)); },
  });
  main.append(h("div", { class: "bar", "data-tauri-drag-region": true }, h("span", { class: "opener" }, sideToggle()), title, says, h("span", { class: "space", "data-tauri-drag-region": true }), pane.toggles(), more), scroll, h("div", { class: "dock" }, compose.element));
  view = { id, talk, scroll, title, says, compose, rows: [], after: 0, state: {}, live: null, group: null, now: null };
  head();
  poll(true, true);
  compose.focus();
}

export function leave() {
  if (!view) return;
  drafts[view.id] = view.compose.value();
  clearTimeout(view.timer);
  view = null;
}
export function update() { head(); view?.compose.update(); }

function head() {
  const b = bot();
  if (!view || !b) return;
  if (view.title.textContent !== b.name) view.title.textContent = b.name;
  view.says.textContent = b.status === "ready" ? "" : b.status_words;
}

// ---------- messages ----------
const atEnd = () => view.scroll.scrollHeight - view.scroll.scrollTop - view.scroll.clientHeight < 80;
const toEnd = () => { view.scroll.scrollTop = view.scroll.scrollHeight; };

async function poll(soon = false, first = false) {
  const v = view;
  if (!v) return;
  clearTimeout(v.timer);
  if (v.asking) { v.again = true; return; }
  v.asking = true;
  try {
    const answer = await call("messages", { id: v.id, after: v.after });
    if (view !== v) return;
    const stay = first || atEnd();
    const changed = v.state.busy !== answer.busy || v.state.status !== answer.status;
    v.state = answer;
    add(answer.messages);
    now();
    if (changed || answer.messages.length) { cards(); refresh(); }
    v.compose.update({ busy: answer.busy });
    const card = view.rows.findLast((r) => r.live && r.m.kind === "plan" && r.m.seq === answer.messages.at(-1)?.seq);
    if (card) v.scroll.scrollTop = card.element.offsetTop - v.talk.offsetTop - 12; // a long card is read from its top
    else if (stay && (answer.messages.length || answer.busy)) toEnd();
    markSeen(v.id, v.after);
  } catch (e) { if (view === v) console.warn(e.message); } finally {
    v.asking = false;
    if (view === v) v.timer = setTimeout(poll, v.again ? 0 : v.state.busy ? 600 : document.hidden ? 15000 : 2500);
    v.again = false;
  }
}

function add(messages) {
  for (const m of messages) {
    if (m.seq <= view.after) continue;
    view.after = m.seq;
    if (m.kind === "progress") { step(m); continue; }
    fold();
    const row = { m, element: null, live: null };
    view.rows.push(row);
    row.element = draw(m);
    view.talk.insertBefore(row.element, view.now);
  }
}

/** Progress lines in a row become one folded list. */
function step(m) {
  if (!view.group) {
    const list = h("ol");
    const line = h("summary", {}, icon("chevron", 13), h("span"));
    view.group = { list, line, element: h("details", { class: "steps", open: true }, line, list), n: 0 };
    view.talk.insertBefore(view.group.element, view.now);
  }
  const g = view.group;
  g.n += 1;
  g.list.append(h("li", { class: m.data.ok === false ? "bad" : "" }, m.text));
  g.line.lastChild.textContent = g.n === 1 ? m.text : `${g.n} steps`;
  g.element.classList.toggle("one", g.n === 1);
}
function fold() {
  if (view.group) view.group.element.open = false;
  view.group = null;
}

function draw(m) {
  if (m.role === "user") return h("div", { class: "mine" }, m.text, m.data.from === "phone" ? h("small", {}, "from Telegram") : null);
  if (m.kind === "error") return trouble(m);
  return h("div", { class: "its" }, markdown(m.text), how(m));
}

/** Only the newest card of its kind can still be answered. */
function cards() {
  const status = view.state.status;
  const last = (kind) => view.rows.findLast((r) => r.m.kind === kind);
  for (const row of view.rows) {
    const { m } = row;
    if (m.kind !== "plan" && m.kind !== "access") {
      if (m.kind === "error" && m.data.phase !== undefined) {
        const live = status === "failed" && row === last("error") && !view.state.busy;
        if (row.live !== live) { row.live = live; row.element.querySelector(".acts").hidden = !live; }
      }
      continue;
    }
    const live = !view.state.busy && row === last(m.kind) && status === (m.kind === "plan" ? "awaiting_confirm" : "awaiting_access");
    if (row.live === live) continue;
    row.live = live;
    const card = m.kind === "plan" ? planCard(m, live, view.id, () => poll(true)) : accessCard(m, live, view.id, () => poll(true));
    const next = h("div", { class: "its" }, m.kind === "plan" && !live ? null : h("div", { style: "margin-bottom:12px" }, markdown(m.kind === "plan" ? m.text.split("\n\n").at(-1) : m.text)), card);
    row.element.replaceWith(next);
    row.element = next;
  }
}

function now() {
  const { state } = view;
  const old = view.now;
  if (!state.busy) { old?.remove(); view.now = null; return; }
  if (!old) {
    view.now = h("div", { class: "now" }, h("span", { class: "dot works" }), h("span"), h("small"));
    view.now.since = Date.now();
    view.talk.append(view.now);
  }
  view.now.children[1].textContent = state.status_detail || "Working";
  const s = Math.floor((Date.now() - view.now.since) / 1000);
  view.now.children[2].textContent = s > 3 ? `${s} s` : "";
}

function trouble(m) {
  const id = view.id;
  const acts = h("div", { class: "acts", hidden: true });
  if (m.data.phase !== undefined) {
    acts.append(busyButton("Retry", async () => { try { await call("retry", { id }); poll(true); } catch (e) { toast(e.message); } }, { class: "btn" }));
    if (m.data.connect) { const b = button("Choose another model", () => openModels(b), { class: "btn" }); acts.append(b); }
  }
  return h("div", { class: "trouble" }, markdown(m.text), m.data.detail ? h("details", { class: "steps" }, h("summary", {}, icon("chevron", 13), "What exactly went wrong"), h("pre", {}, m.data.detail)) : null, acts, m.data.run_id ? how(m) : null);
}

// ---------- how a message was handled ----------
/** One search, page or tool of an answer that was looked up. */
const looked = (x) => h("li", { class: x.ok ? "" : "bad" }, x.what === "search" ? `Searched “${x.text}”${x.ok ? `, ${x.found} found by ${x.by}` : ""}` : x.what === "read" && x.url ? link(x.text || x.url, x.url) : x.text, x.by && x.what === "read" ? h("span", { class: "note" }, ` through ${x.by}`) : null, x.ok ? null : `: ${x.why ?? "failed"}`);
const WHO = { jev: "Jev", laya: "Laya", letters: "the built-in classifier", llm: "the LLM" };
function how(m) {
  const d = m.data;
  if (!d.run_id) return null;
  const what = d.final === "look_up" ? "Looked it up on the web" : d.final && d.final !== "llm_answer" ? d.final : d.action;
  const by = d.decided_by;
  const sure = d.route && by === d.route.source ? `, ${Math.round(d.route.confidence * 100)}% sure` : "";
  const line = d.trigger === "schedule" ? `${what}, by its schedule`
    : d.trigger === "button" ? `${what}, started by you`
      : WHO[by] ? (what ? `${what}, chosen by ${WHO[by]}${sure}` : `Answered by the LLM${by === "llm" ? "" : `, as ${WHO[by]} decided${sure}`}`)
        : by === "question" ? `${what ?? "Answer"}, after your reply` : what ?? "Answered by the LLM";
  const row = (k, v) => (v ? [h("dt", {}, k), h("dd", {}, v)] : []);
  let list = null;
  const toggle = h("button", { type: "button", "aria-expanded": "false", onclick: () => {
    toggle.classList.toggle("open");
    toggle.setAttribute("aria-expanded", String(toggle.classList.contains("open")));
    if (list) { list.remove(); list = null; return; }
    const r = d.route;
    const top = r ? Object.entries(r.probabilities ?? {}).sort((a, b) => b[1] - a[1]).slice(0, 3).map(([k, p]) => `${k} ${Math.round(p * 100)}%`).join(", ") : "";
    const usd = d.llm?.cost_usd;
    list = h("dl", {}, row("First look", r && r.source !== "none" ? `${WHO[r.source] ?? r.source} in ${seconds(r.ms)}: ${top || r.label}` : ""),
      row("Then", r && !r.sure ? "not sure enough, so the LLM picked" : d.checked ? "the action changes something, so the LLM had to agree" : d.corrected ? "the LLM noticed that an action was needed after all" : ""),
      row("Ran", d.scripts?.map((s) => `${s.file}${s.ok ? "" : " (failed)"}, ${seconds(s.ms)}`).join("; ")),
      row("Looked at", d.looked?.length ? h("ul", { class: "looked" }, d.looked.map(looked)) : ""),
      row("LLM", d.llm?.calls ? `${d.llm.calls} ${d.llm.calls === 1 ? "call" : "calls"}, ${Math.round(d.llm.prompt_tokens ?? 0).toLocaleString()} tokens in, ${Math.round(d.llm.completion_tokens ?? 0).toLocaleString()} out, ${seconds(d.llm.ms ?? 0)}${usd ? `, $${usd < 0.01 ? usd.toFixed(5) : usd.toFixed(3)}` : ""}` : "not used"),
      row("Log", h("a", { href: "#", onclick: (e) => { e.preventDefault(); pane.show("log", { run_id: d.run_id }); } }, "every step of this answer")));
    toggle.after(list);
  } }, icon("chevron", 13), `${line} · ${seconds(d.ms ?? 0)}`);
  return h("div", { class: "how" }, toggle);
}

// ---------- menus ----------
function plusMenu(anchor) {
  const b = bot();
  const actions = b.status === "ready" ? b.plan.actions : [];
  const item = (name, text, click) => h("button", { type: "button", class: "item", onclick: click }, icon(name), h("span", {}, text));
  popover(anchor, [
    actions.length ? h("h3", {}, "Run now") : null,
    actions.map((a) => item("play", inShort(a.description), () => { closePopover(); runAction(anchor, a); })),
    actions.length ? h("hr") : null,
    item("clock", "Schedules and settings", () => { closePopover(); pane.show("plan"); }),
    item("code", "Scripts", () => { closePopover(); pane.show("scripts"); }),
    item("plug", "Connections", () => go("connections")),
  ]);
}

const TYPES = { integer: "number", number: "number", date: "date", boolean: "checkbox", string: "text" };
export function runAction(anchor, action) {
  const id = app.id;
  const run = async (args) => { await call("run", { id, action: action.name, args }); poll(true); };
  if (!action.args.length) { run({}).catch((e) => toast(e.message)); return; }
  const fields = action.args.map((a) => {
    const input = a.enum ? h("select", { class: "field" }, a.required ? null : h("option", { value: "" }, ""), a.enum.map((o) => h("option", { selected: o === a.default }, o)))
      : h("input", { class: a.type === "boolean" ? "" : "field", type: TYPES[a.type] ?? "text", step: a.type === "number" ? "any" : null, checked: a.default === true, value: a.type === "boolean" ? null : a.default ?? "" });
    return { a, input };
  });
  const said = h("div", { class: "said bad" });
  const read = ({ a, input }) => (a.type === "boolean" ? input.checked : input.value === "" ? undefined : TYPES[a.type] === "number" ? Number(input.value) : input.value);
  popover(anchor, h("form", { class: "need", style: "padding:8px 9px;width:320px", onsubmit: async (e) => {
    e.preventDefault();
    try { await run(Object.fromEntries(fields.map((f) => [f.a.name, read(f)]).filter(([, v]) => v !== undefined))); closePopover(); } catch (x) { said.textContent = x.message; }
  } }, h("b", {}, inShort(action.description)), fields.map(({ a, input }) => h("label", {}, h("div", { class: "note" }, `${a.description || a.name}${a.required ? "" : " (optional)"}`), input)), h("div", {}, h("button", { class: "btn go" }, "Run")), said));
}

function rename(anchor) {
  const b = bot();
  const input = h("input", { class: "field", value: b.name, maxLength: 60, "aria-label": "Name" });
  const said = h("div", { class: "said bad" });
  popover(anchor, h("form", { class: "need", style: "padding:5px;width:260px", onsubmit: async (e) => { e.preventDefault(); try { await call("rename", { id: b.id, name: input.value }); closePopover(); refresh(); } catch (x) { said.textContent = x.message; } } }, input, said));
  setTimeout(() => input.select());
}

function moreMenu(anchor) {
  const b = bot();
  const item = (name, text, click, cls = "") => h("button", { type: "button", class: `item ${cls}`, onclick: click }, icon(name), h("span", {}, text));
  popover(anchor, [
    item("pen", "Rename", () => { closePopover(); rename(anchor); }),
    item("log", "Log of this bot", () => { closePopover(); pane.show("log"); }),
    h("hr"),
    item("trash", "Delete this bot", () => { closePopover(); ask(anchor, `Delete “${b.name}”? It stops at once. Its files move to the app's trash folder.`, "Delete", async () => { await call("delete", { id: b.id }); await refresh(); if (app.page === "bot" && app.id === b.id) go("start"); }); }, "danger"),
  ], { align: "end" });
}
