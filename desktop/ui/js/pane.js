// The pane on the right: the plan, the scripts and the log of the open bot.
import { h, iconButton, button, busyButton, inShort, when } from "./dom.js";
import { call } from "./api.js";
import { app, bot, go, refresh, toast } from "./main.js";
import { runAction } from "./chat.js";
import { scheduleEditor, sites, stepRow } from "./cards.js";

const root = document.getElementById("pane");
const TABS = { plan: "Plan", scripts: "Scripts", log: "Log" };
let tab = null;
let filter = {};
let shown = "";
let marks = [];

export function toggles() {
  marks = Object.entries({ plan: "plan", scripts: "code", log: "log" }).map(([k, i]) => iconButton(i, TABS[k], () => (tab === k ? close() : show(k)), { "data-tab": k }));
  press();
  return h("span", { style: "display:flex;gap:2px" }, marks);
}
const press = () => marks.forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.tab === tab)));

export function show(which, only = {}) {
  tab = which;
  filter = only;
  shown = "";
  draw();
}
const hide = (on) => { root.hidden = on; document.body.classList.toggle("paned", !on); };
export function close() { tab = null; hide(true); press(); }
/** Another page was opened. */
export function follow() { filter = {}; shown = ""; if (app.page !== "bot") { hide(true); } else if (tab) draw(); }
export function update() { if (tab && app.page === "bot" && !root.contains(document.activeElement)) draw(); }

async function draw() {
  const b = bot();
  if (!b) return;
  press();
  hide(false);
  const id = b.id;
  const body = { plan: () => [b.plan, b.status, b.next_runs, b.busy], scripts: () => call("scripts", { id }), log: () => call("logs", { id, limit: 300, ...filter }) }[tab];
  const data = await body();
  const now = JSON.stringify([id, tab, filter, data]);
  if (now === shown || id !== app.id) return;
  shown = now;
  const scroll = root.querySelector(".inside")?.scrollTop ?? 0;
  const inside = h("div", { class: "inside" }, { plan: () => plan(b), scripts: () => scripts(data), log: () => log(data) }[tab]());
  root.replaceChildren(h("div", { class: "bar" }, h("div", { class: "tabs", role: "tablist" }, Object.entries(TABS).map(([k, t]) => h("button", { type: "button", role: "tab", "aria-selected": String(k === tab), onclick: () => show(k) }, t))), h("span", { class: "space" }), iconButton("cross", "Close", close)), inside);
  inside.scrollTop = scroll;
}

function webSwitch(b) {
  const flip = h("input", { type: "checkbox", class: "switch", checked: !b.no_web, "aria-label": "It may look things up on the web", onchange: async () => { try { await call("bot_web", { id: b.id, on: flip.checked }); shown = ""; refresh(); } catch (e) { flip.checked = !flip.checked; toast(e.message); } } });
  return flip;
}

function plan(b) {
  const p = b.plan;
  if (!p) return h("p", { class: "note" }, "There is no plan yet.");
  const ready = b.status === "ready";
  const times = scheduleEditor(p, p.schedules);
  const said = h("span", { class: "said" });
  const secrets = p.needs.filter((n) => n.kind === "secret");
  const rest = p.needs.filter((n) => n.kind !== "secret");
  const next = b.next_runs.map((t, i) => (t ? `${inShort(p.actions.find((a) => a.name === p.schedules[i].action)?.description ?? "")}: ${new Date(t).toLocaleString(undefined, { weekday: "short", hour: "2-digit", minute: "2-digit" })}` : null)).filter(Boolean);
  const report = b.router?.report ?? {};
  return [h("p", {}, p.summary),
    h("h3", {}, "What it can do"), p.actions.map((a) => {
      const run = ready ? iconButton("play", "Run now", () => runAction(run, a)) : null;
      return h("details", { class: "src" }, h("summary", { class: "job", style: "list-style:none" }, h("div", {}, inShort(a.description)), run && h("span", { onclick: (e) => e.preventDefault() }, run)), h("div", { class: "does" }, h("ol", { style: "font:13px system-ui" }, a.steps.map(stepRow))));
    }),
    h("h3", {}, "When it runs by itself"),
    ready ? [times.element, h("div", { class: "acts", style: "margin-top:8px" }, busyButton("Save times", async () => { try { await call("schedules", { id: b.id, schedules: times.value() }); said.className = "said good"; said.textContent = "Saved."; shown = ""; refresh(); } catch (e) { said.className = "said bad"; said.textContent = e.message; } }, { class: "btn" }), said), next.length ? h("p", { class: "note" }, "Next: ", next.join("; ")) : null]
      : p.schedules.length ? p.schedules.map((s) => h("div", {}, `${inShort(p.actions.find((a) => a.name === s.action)?.description ?? s.action)}: ${s.enabled ? when(s) : "off"}`)) : h("p", { class: "note" }, "Only when you ask."),
    rest.length ? [h("h3", {}, "Settings"), rest.map((n) => h("div", { class: "job" }, h("div", {}, n.label), h("span", { class: "note", style: "overflow-wrap:anywhere;max-width:60%" }, n.value == null || n.value === "" ? "not set" : String(n.value)))), h("p", { class: "note" }, "To change one, tell the bot in the chat.")] : null,
    secrets.length || p.hosts.length ? [h("h3", {}, "Access"), secrets.map((n) => h("div", { class: "job" }, h("div", {}, n.label), button("Connections", () => go("connections", null, "keys"), { class: "btn quiet" }))), sites(p.hosts)] : null,
    ready ? [h("h3", {}, "Looking things up"), h("label", { class: "job" }, h("div", {}, "It may search the web and read pages to answer you", h("div", { class: "note" }, "Reading only. Your search words go to a search service, see Connections, Web.")), webSwitch(b))] : null,
    report.examples ? h("p", { class: "note", style: "margin-top:20px" }, `Learned from ${report.examples} example messages.`) : null];
}

function scripts(files) {
  if (!files.length) return h("p", { class: "note" }, "This bot has no scripts of its own. It uses ready connector actions, or it is not built yet.");
  return h("div", { class: "src" }, files.map((f, i) => h("details", { open: i === 0 }, h("summary", {}, f.name), h("pre", {}, h("code", {}, f.source)))));
}

const tokens = (n) => (n == null ? "?" : n.toLocaleString());
const LINES = {
  "llm.call": (d) => `LLM: ${d.purpose}, ${tokens(d.tokens_in)} tokens in, ${tokens(d.tokens_out)} out${d.error ? `. ${d.error}` : ""}`,
  "script.run": (d) => `Script ${d.file}${d.ok ? "" : ` failed: ${d.error}`}`, "connector.run": (d) => `Connector ${d.action}${d.ok ? "" : ` failed: ${d.error}`}`,
  "run.start": (d) => `Started ${d.action}`, "run.end": (d) => `Finished ${d.action}, ${d.items ?? 0} items${d.error ? `. ${d.error}` : ""}`, "run.step": (d) => `Step ${d.file ?? "LLM"}: ${d.items_in ?? 0} items in, ${d.items_out ?? 0} out`,
  "route.decide": (d) => `First look: ${d.decision?.label ?? "?"}${d.decision?.confidence == null ? "" : `, ${Math.round(d.decision.confidence * 100)}% sure`}`, "route.final": (d) => `Chosen: ${d.label ?? "?"}, by ${d.by ?? "?"}`,
  "decide.call": (d) => `Asked ${d.engine === "jev" ? "Jev" : "Laya"}, ${d.states ?? 1} ${d.states > 1 ? "messages" : "message"}, ${Math.round(d.ms ?? 0)} ms`,
  "web.search": (d) => `Searched for “${d.query}” with ${d.by}: ${d.ok ? `${d.found} found` : d.error}`, "web.read": (d) => `Read ${d.url}${d.ok ? "" : `: ${d.error}`}`, "web.elsewhere": (d) => `${d.by} opened ${d.url}${d.ok ? "" : `: ${d.error}`}`,
  "look.round": (d) => (d.next?.length ? `Round ${d.round}, wants ${d.next.join("; ")}` : `Round ${d.round}, has the answer`), "look.end": (d) => `Looking up ended after ${d.calls} requests and ${d.sources} sources${d.error ? `. ${d.error}` : ""}`,
  "setup.phase": (d) => `Set-up: ${d.phase}`, error: (d) => `Error: ${d.error ?? ""}`,
};
const WORDS = { "setup.plan_check": "Plan checked", "setup.script_check": "Script checked for safety", "setup.examples": "Example messages written", "setup.verified": "Test run looked at", "setup.ready": "Ready", "setup.confirm": "Plan confirmed", "route.train": "Learned which message needs which action" };
function log(events) {
  const only = filter.run_id ? h("div", { class: "acts", style: "margin-bottom:8px" }, h("span", { class: "note" }, "Only the steps of one answer"), button("Show all", () => show("log"), { class: "btn quiet" })) : null;
  if (!events.length) return [only, h("p", { class: "note" }, "Nothing here yet.")];
  return [only, events.map((e) => {
    const { ts, kind } = e;
    const data = e.data ?? {};
    const bad = data.ok === false || kind === "error" || Boolean(data.error);
    return h("details", { class: `logrow${bad ? " bad" : ""}`, ontoggle: (x) => { if (x.target.open && !x.target.children[1]) x.target.append(h("pre", {}, JSON.stringify(data, null, 2))); } }, h("summary", {}, h("time", {}, new Date(ts).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit", second: "2-digit" })), h("span", {}, (LINES[kind] ?? (() => WORDS[kind] ?? kind))(data))));
  })];
}
