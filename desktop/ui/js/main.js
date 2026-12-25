// The frame: side bar, which page is open, and the clockwork that keeps both up to date.
import { h, icon, iconButton, button, ago, popover, closePopover, onLink } from "./dom.js";
import { call, mac } from "./api.js";
import * as chat from "./chat.js";
import * as start from "./start.js";
import * as connections from "./connections.js";
import * as pane from "./pane.js";

export const app = { bots: [], status: null, page: "start", id: null, actions: {} };
const side = document.getElementById("side");
const main = document.getElementById("main");
document.body.classList.toggle("mac", mac && Boolean(window.__TAURI__));

onLink((url) => call("open", { url }).catch((e) => toast(e.message)));

/** A line at the bottom of the prompt box, or of the window when there is none. */
export function toast(text) {
  const hint = main.querySelector(".hint");
  if (hint) { hint.textContent = text; hint.classList.add("bad"); setTimeout(() => { hint.textContent = ""; hint.classList.remove("bad"); }, 7000); } else {
    const box = h("div", { class: "pop", role: "status", style: "left:50%;bottom:24px;transform:translateX(-50%);padding:9px 14px" }, text);
    document.body.append(box);
    setTimeout(() => box.remove(), 6000);
  }
}

export const bot = (id = app.id) => app.bots.find((b) => b.id === id);
export const modelMissing = () => !app.status?.model || !app.status.model.key;

/** What the ready actions of the connectors do, in words. */
export function learnActions(list) {
  app.actions = Object.fromEntries(list.connectors.flatMap((c) => c.actions.map((a) => [`${c.id}.${a.name}`, `${c.name}: ${a.about}`])));
}

const seen = JSON.parse(localStorage.getItem("seen") ?? "{}");
export function markSeen(id, seq) {
  if (seen[id] === seq) return;
  seen[id] = seq;
  localStorage.setItem("seen", JSON.stringify(seen));
}

// ---------- pages ----------
const pages = { start, connections, bot: chat };
export function go(page, id = null, extra = null) {
  closePopover();
  pages[app.page]?.leave?.();
  Object.assign(app, { page, id });
  localStorage.setItem("page", JSON.stringify([page, id]));
  if (innerWidth < 720) document.body.classList.add("narrow");
  main.replaceChildren();
  pane.follow();
  pages[page].open(main, extra);
  drawSide();
}

/** The left part of every page's top bar. */
export const sideToggle = () => (document.body.classList.contains("narrow") ? iconButton("side", "Show the side bar", toggleSide) : null);
function toggleSide() {
  document.body.classList.toggle("narrow");
  localStorage.setItem("narrow", document.body.classList.contains("narrow") ? "1" : "");
  document.querySelector(".bar .opener")?.replaceChildren(...[sideToggle()].filter(Boolean));
}

function dotOf(b) {
  if (b.busy) return "works";
  if (b.status === "failed") return "failed";
  if (["awaiting_confirm", "awaiting_access"].includes(b.status)) return "asks";
  return b.id !== app.id && b.seq > (seen[b.id] ?? 0) ? "new" : "";
}
let drawn = "";
export function drawSide() {
  const rows = [...app.bots].sort((a, b) => (b.last_at || b.created_at).localeCompare(a.last_at || a.created_at));
  const now = JSON.stringify([app.page, app.id, rows.map((b) => [b.id, b.name, dotOf(b), ago(b.last_at || b.created_at)])]);
  if (now === drawn) return;
  drawn = now;
  const focus = document.activeElement?.closest?.("#side [data-key]")?.dataset.key;
  const scroll = side.querySelector(".bots")?.scrollTop ?? 0;
  const nav = (key, on, onclick, ...inside) => h("button", { type: "button", class: `nav${on ? " on" : ""}`, "data-key": key, "aria-current": on ? "page" : null, onclick }, inside);
  const key = mac ? "⌘" : "Ctrl ";
  side.replaceChildren(
    h("div", { class: "strip", "data-tauri-drag-region": true }, iconButton("side", "Hide the side bar", toggleSide)),
    nav("new", app.page === "start", () => go("start"), icon("plus"), h("span", {}, "New bot"), h("kbd", {}, `${key}N`)),
    nav("connections", app.page === "connections", () => go("connections"), icon("plug"), h("span", {}, "Connections"), h("kbd", {}, `${key},`)),
    h("div", { class: "bots" }, rows.length ? h("h2", {}, "Bots") : null, rows.map((b) => {
      const d = dotOf(b);
      const row = nav(b.id, app.id === b.id, () => go("bot", b.id), h("span", { class: `dot ${d}`, style: "flex:none" }), h("span", {}, b.name), h("time", {}, ago(b.last_at || b.created_at)));
      row.classList.toggle("unread", d === "new" || d === "asks");
      row.title = `${b.name}: ${b.status_words}`;
      return row;
    })),
  );
  side.querySelector(".bots").scrollTop = scroll;
  if (focus) side.querySelector(`[data-key="${focus}"]`)?.focus();
}

// ---------- keeping up to date ----------
export async function refresh() {
  try {
    [app.bots, app.status] = await Promise.all([call("bots"), call("status")]);
    if (app.page === "bot" && !bot()) go("start");
    drawSide();
    pages[app.page].update?.();
    pane.update();
  } catch (e) { console.warn(e.message); }
}
let timer;
async function tick() {
  clearTimeout(timer);
  await refresh();
  const busy = bot()?.busy || app.bots.some((b) => b.busy);
  timer = setTimeout(tick, document.hidden ? 20000 : busy ? 1500 : 4000);
}
document.addEventListener("visibilitychange", () => { if (!document.hidden) tick(); });

addEventListener("keydown", (e) => {
  const main = mac ? e.metaKey : e.ctrlKey;
  if (main && e.key === "n") { e.preventDefault(); go("start"); }
  if (main && e.key === ",") { e.preventDefault(); go("connections"); }
  if (main && e.key === "b") { e.preventDefault(); toggleSide(); }
  if (e.key === "Escape" && !closePopover()) pane.close();
});

/** A question next to the button that was pressed, instead of a window in the way. */
export function ask(anchor, text, label, work) {
  const said = h("p", { class: "said bad", hidden: true });
  const yes = button(label, async () => {
    yes.disabled = true;
    try { await work(); closePopover(); } catch (e) { said.hidden = false; said.textContent = e.message; yes.disabled = false; }
  }, { class: "btn danger" });
  popover(anchor, h("div", { style: "padding:7px 9px;max-width:300px" }, h("div", { style: "margin-bottom:10px" }, text), said, h("div", { class: "acts" }, yes, button("Keep it", closePopover, { class: "btn quiet", autofocus: true }))), { align: "end" });
}

(async () => {
  if (localStorage.getItem("narrow") || innerWidth < 720) document.body.classList.add("narrow");
  try {
    const [bots, status, list] = await Promise.all([call("bots"), call("status"), call("connections")]);
    Object.assign(app, { bots, status });
    learnActions(list);
  } catch (e) {
    main.replaceChildren(h("div", { class: "start" }, h("h1", {}, "The app could not start"), h("p", {}, e.message)));
    return;
  }
  const [page, id] = JSON.parse(localStorage.getItem("page") ?? "[]");
  if (!app.status.welcomed || !pages[page] || (page === "bot" && !bot(id))) go("start"); else go(page, id);
  timer = setTimeout(tick, 1500);
})();
