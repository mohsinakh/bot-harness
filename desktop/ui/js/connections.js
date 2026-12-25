// Everything the app and its bots may use, on one page.
import { h, icon, button, busyButton, iconButton, link, ago, size } from "./dom.js";
import { call, desktop, pickFolder } from "./api.js";
import { app, ask, go, learnActions, refresh, sideToggle, toast } from "./main.js";
import { secretField, aboutKey } from "./secret.js";
import { modelButton } from "./models.js";

const STATE = { works: "works", fails: "does not work", untested: "not tested", not_set: "not set", sign_in: "wants you to sign in", signing_in: "waiting for the browser", "": "not tried" };
const LAYA_PAGE = "https://huggingface.co/mohsinakh/laya-multilingual-routing";
const WINDOWS = /Win/.test(navigator.platform);
// Every file that the app reads, and the readme with the licence. curl is part of all three systems.
const LAYA_COMMAND = `${WINDOWS ? "curl.exe" : "curl"} -fL --create-dirs -o "laya-multilingual-routing/#1" "${LAYA_PAGE}/resolve/main/{README.md,decide.json,encoder/config.json,tokenizer/tokenizer.json,model.safetensors}"`;
let page = null;
let data = null;
const openRows = new Set();

export async function open(main, section) {
  const body = h("div", { class: "page" });
  const scroll = h("div", { class: "scroll" }, body);
  main.append(h("div", { class: "bar", "data-tauri-drag-region": true }, h("span", { class: "opener" }, sideToggle())), scroll);
  page = { body, groups: {} };
  body.append(h("h1", {}, "Connections"), h("p", {}, "Everything the app and your bots may use. Keys and sign-ins stay on this computer, in the app's private folder."));
  const group = (id, title, note, ...acts) => {
    const inside = h("div");
    page.groups[id] = inside;
    body.append(h("section", { class: "group", id: `at-${id}` }, h("header", {}, h("h2", {}, title), h("span", { class: "note" }, note), acts), inside));
  };
  group("model", "Model", "plans, writes scripts and writes answers");
  group("decisions", "Who decides", "what a message needs");
  group("keys", "Keys", "");
  const add = button("Add from a folder", () => addConnector(add), { class: "btn quiet" });
  group("connectors", "Connectors", "ready actions, so the LLM writes no script for them", add);
  group("mcp", "MCP servers", "tools of other services");
  group("health", "Health check", "tests everything above, file permissions and every bot");
  health([]);
  await reload();
  const before = app.status.decisions.trouble;
  call("decisions_check").then(async (d) => { if (d.trouble !== before) { await refresh(); if (page) drawDecisions(); } }).catch(() => {});
  if (section) document.getElementById(`at-${section}`)?.scrollIntoView({ block: "start" });
}
export function leave() { page = null; clearTimeout(waiting); }
let modelShown = "";
export function update() {
  const now = JSON.stringify(app.status.model);
  if (page && now !== modelShown) { modelShown = now; drawModel(); }
}

async function reload(fresh = null) {
  data = fresh ?? await call("connections");
  learnActions(data);
  if (!page) return;
  drawModel();
  drawDecisions();
  drawKeys();
  drawConnectors();
  drawServers();
}

/** A row that opens. What is open stays open when the page is drawn again. */
function row(id, { name, state = "", word = "", lead = null, about = "", more, acts = null }) {
  const inside = h("div", { class: "more" });
  const flip = iconButton("chevron", "Details", () => { if (openRows.has(id)) openRows.delete(id); else openRows.add(id); show(); });
  const show = () => {
    const on = openRows.has(id);
    inside.hidden = !on;
    flip.setAttribute("aria-expanded", String(on));
    flip.style.transform = on ? "rotate(90deg)" : "";
    if (on && !inside.childNodes.length) inside.append(...[more()].flat(9).filter(Boolean));
  };
  show();
  return h("div", { class: "con" }, h("div", { class: "headline" }, lead, h("div", {}, h("span", { class: "name" }, name), about ? h("div", { class: "note" }, about) : null), acts, h("span", { class: `state ${state}` }, word), flip), inside);
}

// ---------- the model ----------
function drawModel() {
  const m = app.status.model;
  page.groups.model.replaceChildren(h("div", { class: "con" }, h("div", { class: "headline" }, h("div", {}, m ? [h("span", { class: "name" }, m.provider_name), h("div", { class: "note" }, `Window of ${m.window.context.toLocaleString()} tokens (${m.window.source}). One request uses up to ${m.sizes.request.toLocaleString()}, and the chat keeps the last ${size(m.sizes.history)} word for word${m.window.per_minute ? `. The account allows ${m.window.per_minute.toLocaleString()} tokens a minute` : ""}.`)]
    : h("span", {}, "No model yet. Without one, bots can still run what is already built.")), modelButton())));
}

// ---------- who decides ----------
function drawDecisions() { page.groups.decisions.replaceChildren(h("div", { style: "padding-top:12px" }, deciderChooser(() => reload()))); }

/** Jev by key, Laya by folder or address, or the LLM. Also on the first page. */
export function deciderChooser(changed) {
  const d = app.status.decisions;
  const box = h("div", { class: "need" });
  const said = h("div", { class: "said", role: "status" });
  const fresh = async () => { await refresh(); changed(); };
  let tab = d.using.id;
  const tell = (text, good) => { said.className = `said ${good ? "good" : "bad"}`; said.textContent = text; };
  const parts = {
    jev: () => [h("div", {}, "Jev is a hosted decision model by Typesafe AI. It gets the message, the names of the bot's actions and nothing else."), secretField(d.jev_key, async (a) => { if (a.works || d.kind === "laya" || d.kind === "llm") await call("decisions_set", { kind: "auto" }).catch(() => {}); await fresh(); }), aboutKey(d.jev_key),
      d.jev_key.set ? h("div", { class: "acts" }, h("span", { class: `state ${d.jev_key.status}` }, d.jev_key.said || STATE[d.jev_key.status])) : null],
    laya: () => {
      const use = (input, what) => busyButton("Use", async () => { try { await call("decisions_set", { [what]: input.value, kind: d.jev_key.set ? "laya" : "auto" }); await fresh(); } catch (e) { tell(e.message); } }, { class: "btn" });
      const folder = h("input", { class: "field", value: d.laya_folder, placeholder: "The folder laya-multilingual-routing", "aria-label": "Folder with Laya", spellcheck: false });
      const command = h("pre", { class: "code" }, h("code", {}, LAYA_COMMAND));
      const url = h("input", { class: "field", value: d.laya_url || d.usual_laya_url, "aria-label": "Address of a Laya server", spellcheck: false });
      return [h("div", {}, "Laya is the open model. It runs inside this app, and nothing leaves this computer. The version that was fine-tuned for this app gets more messages right than the original. Download its folder (about 680 MB), then choose it here."),
        h("details", {}, h("summary", {}, "How to download it"),
          h("div", {}, `Run this in ${WINDOWS ? "PowerShell" : "a terminal"}. It makes the folder laya-multilingual-routing in the place where you run it.`),
          command,
          h("div", { class: "acts" }, button("Copy", async () => {
            try { await navigator.clipboard.writeText(LAYA_COMMAND); tell("Copied.", true); } catch { getSelection().selectAllChildren(command); tell("It is marked now. Copy it with the keyboard.", true); }
          }, { class: "btn" }), link("The model on Hugging Face", LAYA_PAGE))),
        h("div", { class: "secret" }, folder, desktop ? button("Choose…", async () => { const p = await pickFolder(); if (p) folder.value = p; }, { class: "btn" }) : null, use(folder, "laya_folder")),
        d.laya_folder ? h("div", { class: "acts" }, h("span", { class: "note" }, d.using.tuned ? "This is the fine-tuned Laya." : "tuned" in d.using ? "This Laya is not fine-tuned for the app." : ""), busyButton("Stop using it", async () => { await call("decisions_set", { laya_folder: "" }); await fresh(); }, { class: "btn quiet" })) : null,
        h("details", { open: !d.laya_folder && !!d.laya_url }, h("summary", {}, "Or use a Laya server"), h("div", {}, "It gives the app less to go by than Laya inside the app, so more messages go to the LLM."), h("div", { class: "secret" }, url, use(url, "laya_url")))];
    },
    llm: () => [h("div", {}, "Clear messages are decided by a small classifier inside the app, everything else by the LLM. It works without anything else, but it is slower and uses the LLM more often."),
      d.kind !== "llm" && d.using.id !== "llm" ? h("div", {}, busyButton("Use the LLM only", async () => { await call("decisions_set", { kind: "llm" }); await fresh(); }, { class: "btn" })) : null],
  };
  const draw = () => box.replaceChildren(h("div", { class: "opts" }, [["jev", "Jev"], ["laya", "Laya"], ["llm", "LLM"]].map(([k, t]) => h("button", { type: "button", "aria-pressed": String(k === tab), onclick: () => { tab = k; said.textContent = ""; draw(); if (k === "laya" && !d.laya_url && !d.laya_folder) look(); } }, t, d.using.id === k ? h("span", { class: "note" }, d.trouble ? " off" : " in use") : ""))), ...[parts[tab]()].flat().filter(Boolean), said);
  async function look() {
    tell("Looking for Laya on this computer…", true);
    try { const a = await call("laya_find"); tell(a.said, true); await fresh(); } catch { tell("", true); } // the text above says to choose the folder
  }
  draw();
  if (d.trouble && tab === d.using.id) tell(`${d.trouble}. Until then the LLM decides.`.replace("..", "."));
  return box;
}

// ---------- keys ----------
const botsOf = (r) => (r.bots.length ? `Used by ${r.bots.map((b) => b.name).join(", ")}.` : "");
function keyDetails(k) {
  const said = h("div", { class: `said ${k.status === "fails" ? "bad" : ""}` }, [k.said, k.tested_at ? `Last test: ${ago(k.tested_at) === "now" ? "just now" : `${ago(k.tested_at)} ago`}.` : ""].filter(Boolean).join(" "));
  const remove = button("Remove", () => ask(remove, k.bots.length ? `These bots stop working without it: ${k.bots.map((b) => b.name).join(", ")}. Remove the key for ${k.label}?` : `Remove the key for ${k.label} from this computer?`, "Remove", async () => { await call("key_remove", { name: k.name }); await refresh(); await reload(); }), { class: "btn quiet danger" });
  return [aboutKey(k), secretField(k, async () => { await refresh(); await reload(); }), said,
    k.set ? h("div", { class: "acts" }, busyButton("Test", async () => { try { await call("key_test", { name: k.name }); } catch (e) { toast(e.message); } await reload(); }, { class: "btn" }), remove, k.help ? h("span", { class: "note" }, "To cancel the key itself, ", link("open the page where it was made", k.help), ".") : null) : null];
}
function drawKeys() {
  const shown = data.keys.filter((k) => k.kind !== "mcp" && k.kind !== "engine" || k.set);
  page.groups.keys.replaceChildren(...shown.map((k) => row(`key-${k.name}`, { name: k.label, state: k.status, word: k.owner === "custom" && !k.set ? "none" : STATE[k.status], about: botsOf(k), more: () => keyDetails(k) })), shown.length ? "" : h("p", { class: "note" }, "None yet. A bot that needs one asks for it in its chat."));
}

// ---------- connectors ----------
function drawConnectors() {
  page.groups.connectors.replaceChildren(...data.connectors.map((c) => {
    const flip = h("input", { type: "checkbox", class: "switch", checked: c.on, "aria-label": `Turn on ${c.name}`, onchange: async () => {
      // Someone else's connector: first show what it wants, then ask.
      if (flip.checked && (c.news.length || !c.shipped)) { flip.checked = false; openRows.add(`con-${c.id}`); reload(data); return; }
      try { await reload(await call("connector_on", { id: c.id, on: flip.checked })); } catch (e) { flip.checked = c.on; toast(e.message); }
    } });
    return row(`con-${c.id}`, { name: c.name, about: c.about, lead: flip, state: c.on && c.missing ? "untested" : "", word: c.on && c.missing ? "needs a key" : c.news.length ? "wants to be read" : "", more: () => connectorDetails(c) });
  }));
}
function connectorDetails(c) {
  const said = h("div", { class: "said" });
  const agree = c.news.length || !c.on && !c.shipped ? h("div", { class: "need" }, c.news.length ? [h("b", {}, "The new version wants more"), h("ul", { style: "margin:0;padding-left:18px" }, c.news.map((n) => h("li", {}, n)))] : h("div", {}, "This one was not made with the app. Below is all it may do, and which websites it may reach."),
    h("div", {}, busyButton(c.news.length ? "Agree" : "Turn on", async () => { try { await reload(await call("connector_on", { id: c.id, on: true })); } catch (e) { said.className = "said bad"; said.textContent = e.message; } }, { class: "btn go" }))) : null;
  const remove = c.shipped ? null : button("Remove", () => ask(remove, `Remove ${c.name}? ${botsOf(c)}`, "Remove", async () => { await reload(await call("connector_remove", { id: c.id })); }), { class: "btn quiet danger" });
  return [agree,
    h("div", {}, c.actions.map((a) => h("div", { class: "tool", style: "grid-template-columns:1fr" }, h("div", {}, a.about, a.effect === "write" ? [" ", h("span", { class: "tag" }, "changes things")] : null)))),
    h("div", { class: "note" }, "Websites: ", h("code", {}, c.hosts.join(", "))),
    c.fields.map((f) => (f.secret === false ? h("div", { class: "secret" }, (() => { const i = h("input", { class: "field", value: f.value ?? "", placeholder: f.label, "aria-label": f.label, onchange: () => call("connector_value", { id: c.id, name: f.name, value: i.value }).then(reload, (e) => toast(e.message)) }); return i; })())
      : h("div", { class: "need" }, h("b", {}, f.label, f.required ? "" : " (optional)"), aboutKey(f), secretField(f, async () => { await refresh(); await reload(); }), f.set ? h("div", { class: `state ${f.status}` }, f.said || STATE[f.status]) : null))),
    c.on ? h("div", { class: "acts" }, busyButton("Test", async () => { said.className = "said"; said.textContent = "Asking the website…"; try { said.textContent = (await call("connector_test", { id: c.id })).said; said.className = "said good"; } catch (e) { said.className = "said bad"; said.textContent = e.message; } }, { class: "btn" }), remove) : remove && h("div", { class: "acts" }, remove), said,
    c.bots.length ? h("div", { class: "note" }, botsOf(c)) : null];
}
async function addConnector(anchor) {
  const add = async (folder) => { const c = await call("connector_add", { folder }); openRows.add(`con-${c.id}`); await reload(); };
  if (desktop) { const folder = await pickFolder(); if (folder) await add(folder).catch((e) => toast(e.message)); return; }
  const { popover, closePopover } = await import("./dom.js");
  const input = h("input", { class: "field", placeholder: "/path/to/the/folder", "aria-label": "Folder" });
  popover(anchor, h("form", { class: "need", style: "padding:5px;width:340px", onsubmit: (e) => { e.preventDefault(); add(input.value).then(closePopover, (x) => toast(x.message)); } }, input), { align: "end" });
}

// ---------- MCP servers ----------
let waiting;
function drawServers() {
  const url = h("input", { class: "field", placeholder: "https://mcp.example.com/mcp", "aria-label": "Address of an MCP server", spellcheck: false });
  const said = h("div", { class: "said bad", role: "status" });
  const add = busyButton("Add", async () => { if (!url.value.trim()) return; try { const a = await call("mcp_add", { url: url.value }); openRows.add(`mcp-${a.id}`); await reload(); } catch (e) { said.textContent = e.message; } }, { class: "btn" });
  url.addEventListener("keydown", (e) => { if (e.key === "Enter") add.click(); });
  page.groups.mcp.replaceChildren(...data.mcp.map((s) => row(`mcp-${s.id}`, { name: s.name, about: s.url, state: s.status, word: s.status === "works" ? `${s.tools.filter((t) => t.allowed).length} of ${s.tools.length} tools ticked` : STATE[s.status], more: () => serverDetails(s) })), h("div", { class: "need", style: "padding-top:12px" }, h("div", { class: "secret" }, url, add), said));
  clearTimeout(waiting);
  if (data.mcp.some((s) => s.status === "signing_in")) waiting = setTimeout(() => page && reload(), 1500);
}
function serverDetails(s) {
  const said = h("div", { class: `said ${s.status === "fails" ? "bad" : ""}` }, s.said);
  const work = (command, input = {}) => async () => { try { await call(command, { id: s.id, ...input }); } catch (e) { toast(e.message); } await reload(); };
  const ticks = s.tools.map((t) => ({ t, box: h("input", { type: "checkbox", checked: t.allowed, onchange: () => call("mcp_tools", { id: s.id, names: ticks.filter((x) => x.box.checked).map((x) => x.t.name) }).then(() => { s.tools.forEach((x, i) => { x.allowed = ticks[i].box.checked; }); }, (e) => toast(e.message)) }) }));
  const remove = button("Remove", () => ask(remove, `Remove ${s.name} and its sign-in from this computer?`, "Remove", async () => { await call("mcp_remove", { id: s.id }); await reload(); }), { class: "btn quiet danger" });
  const client = h("input", { class: "field", placeholder: "Client id, only if the service asks for one", value: s.client_id, "aria-label": "Client id", onchange: () => call("mcp_change", { id: s.id, client_id: client.value }).catch((e) => toast(e.message)) });
  return [said,
    ticks.length ? h("div", {}, h("div", { class: "note" }, "Bots may use the tools you tick."), ticks.map(({ t, box }) => h("label", { class: "tool" }, box, h("div", {}, h("span", {}, t.name), t.writes ? [" ", h("span", { class: "tag" }, "may change things")] : null, h("div", { class: "note" }, t.about.length > 220 ? `${t.about.slice(0, 220)}…` : t.about))))) : null,
    h("div", { class: "acts" }, s.status === "sign_in" ? busyButton("Sign in", work("mcp_sign_in"), { class: "btn go" }) : null, busyButton("Ask again", work("mcp_refresh"), { class: "btn" }), s.signed_in ? busyButton("Sign out", work("mcp_change", { sign_out: true }), { class: "btn quiet" }) : null, remove),
    s.status === "sign_in" || s.key.set ? h("details", { class: "steps" }, h("summary", {}, icon("chevron", 13), "It uses a fixed key instead"), h("div", { class: "need", style: "margin-top:8px" }, secretField(s.key, async () => { await call("mcp_refresh", { id: s.id }).catch(() => {}); await reload(); }), client)) : null];
}

// ---------- health ----------
const PAGES = { model: "model", decisions: "decisions", keys: "keys", connectors: "connectors", mcp: "mcp" };
function health(found) {
  const run = busyButton(found.length ? "Check again" : "Check everything", async () => { try { health(await call("doctor")); } catch (e) { toast(e.message); } }, { class: "btn" });
  page?.groups.health.replaceChildren(h("div", { style: "padding:12px 0" }, run), ...found.map((f) => h("div", { class: `find ${f.state}` }, icon({ ok: "check", note: "pulse", bad: "cross" }[f.state]), h("div", {}, h("span", { class: "name" }, f.what), h("p", {}, f.said), f.fix ? h("p", {}, f.fix, " ", PAGES[f.page] ? h("a", { onclick: () => document.getElementById(`at-${f.page}`)?.scrollIntoView({ behavior: "smooth" }) }, "Show") : f.page?.startsWith("bot") ? h("a", { onclick: () => go("bot", f.page) }, "Open the bot") : "") : null))));
}
