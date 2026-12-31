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
  group("phone", "Phone", "write to your bots from Telegram");
  group("health", "Health check", "tests everything above, file permissions and every bot");
  health([]);
  await reload();
  const before = app.status.decisions.trouble;
  call("decisions_check").then(async (d) => { if (d.trouble !== before) { await refresh(); if (page) drawDecisions(); } }).catch(() => {});
  if (section) document.getElementById(`at-${section}`)?.scrollIntoView({ block: "start" });
}
export function leave() { page = null; clearTimeout(waiting); clearTimeout(looking); pairing = null; }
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
  drawPhone(await call("phone"));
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
  const shown = data.keys.filter((k) => k.kind !== "phone" && (k.kind !== "mcp" && k.kind !== "engine" || k.set));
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
    h("div", { class: "note" }, "Websites: ", c.hosts.includes("*") ? "any public website, reading only. Never this computer or your home network." : h("code", {}, c.hosts.join(", "))),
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
/** Free ones that need no sign-in. All were asked on 31 December 2026. */
const FREE = [
  ["DeepWiki", "https://mcp.deepwiki.com/mcp", "Explains any public GitHub project and answers questions about its code."],
  ["Context7", "https://mcp.context7.com/mcp", "Current documentation of programming libraries."],
  ["Hugging Face", "https://huggingface.co/mcp", "Searches models, datasets and papers."],
  ["Microsoft Learn", "https://learn.microsoft.com/api/mcp", "The documentation of Microsoft and Azure."],
  ["Kiwi.com", "https://mcp.kiwi.com", "Searches flights and their prices."],
];
let waiting;
function drawServers() {
  const url = h("input", { class: "field", placeholder: "https://mcp.example.com/mcp", "aria-label": "Address of an MCP server", spellcheck: false });
  const said = h("div", { class: "said bad", role: "status" });
  const add = busyButton("Add", async () => { if (!url.value.trim()) return; try { const a = await call("mcp_add", { url: url.value }); openRows.add(`mcp-${a.id}`); await reload(); } catch (e) { said.textContent = e.message; } }, { class: "btn" });
  url.addEventListener("keydown", (e) => { if (e.key === "Enter") add.click(); });
  page.groups.mcp.replaceChildren(...data.mcp.map((s) => row(`mcp-${s.id}`, { name: s.name, about: s.url, state: s.status, word: s.status === "works" ? `${s.tools.filter((t) => t.allowed).length} of ${s.tools.length} tools ticked` : STATE[s.status], more: () => serverDetails(s) })), h("div", { class: "need", style: "padding-top:12px" }, h("div", { class: "secret" }, url, add), said), suggestions(said));
  clearTimeout(waiting);
  if (data.mcp.some((s) => s.status === "signing_in")) waiting = setTimeout(() => page && reload(), 1500);
}
function suggestions(said) {
  const left = FREE.filter(([, url]) => !data.mcp.some((s) => s.url === url));
  return left.length ? h("details", { class: "steps" }, h("summary", {}, icon("chevron", 13), "Free ones that need no sign-in"), left.map(([name, url, about]) => h("div", { class: "job" }, h("div", {}, name, h("div", { class: "note" }, `${about} Questions go to ${new URL(url).host}.`)),
    busyButton("Add", async () => { try { const a = await call("mcp_add", { url, name, tick: true }); openRows.add(`mcp-${a.id}`); await reload(); } catch (e) { said.textContent = e.message; } }, { class: "btn" })))) : "";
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

// ---------- the phone ----------
let phone = null;
let pairing = null; // the open link, until a phone has used it
let looking;
function drawPhone(state) {
  if (!page) return;
  phone = state;
  if (phone.owner || !phone.on) pairing = null;
  if (phone.askers.length) openRows.add("phone");
  const flip = h("input", { type: "checkbox", class: "switch", checked: phone.on, "aria-label": "Turn on Telegram", onchange: () => {
    // Chats leave this computer from then on, so the warning comes first.
    if (flip.checked) { flip.checked = false; openRows.add("phone"); drawPhone(phone); } else phoneCall("phone_on", { on: false });
  } });
  const [state_, word] = !phone.on ? ["", "off"] : !phone.key.set ? ["untested", "needs a token"] : phone.trouble ? ["fails", "does not work"] : phone.owner ? ["works", "connected"] : ["untested", phone.askers.length ? "is this your phone?" : "phone not connected yet"];
  page.groups.phone.replaceChildren(row("phone", { name: "Telegram", about: phone.on && phone.owner ? `Connected to ${phone.owner}${phone.bot ? ` through @${phone.bot}` : ""}` : phone.on ? "Goes through Telegram's servers." : "Off. Once it is on, chats on the phone go through Telegram's servers.", lead: flip, state: state_, word, more: phoneDetails }));
  clearTimeout(looking);
  if (phone.on && phone.key.set) looking = setTimeout(lookAgain, phone.owner ? 5000 : 1500);
}
async function phoneCall(command, input = {}) {
  try { drawPhone(await call(command, input)); } catch (e) { toast(e.message); }
}
/** Draws again only when something changed, so nothing that is being typed is lost. */
async function lookAgain() {
  const now = await call("phone").catch(() => null);
  if (!page) return;
  if (pairing && Date.now() > pairing.until) { pairing = null; drawPhone(now ?? phone); return; }
  if (now && changed(now) !== changed(phone)) drawPhone(now);
  else looking = setTimeout(lookAgain, phone.owner ? 5000 : 1500);
}
const changed = (p) => JSON.stringify([p.on, p.owner, p.trouble, p.askers.map((a) => a.id)]);
function phoneDetails() {
  if (!phone.on) {
    return h("div", { class: "need warn" }, h("b", {}, "This goes through Telegram"),
      h("ul", {}, h("li", {}, "What you write to your bots on the phone, their answers and the results of scheduled runs pass through Telegram's servers and stay in your Telegram chat."),
        h("li", {}, "Chats with Telegram bots are not end-to-end encrypted, so Telegram could read them."),
        h("li", {}, "Whoever can open your Telegram account can use your bots."),
        h("li", {}, "What you write in this app stays out of Telegram, and so do your keys. Never type a key or password into Telegram.")),
      h("div", { class: "acts" }, busyButton("I understand, turn it on", () => phoneCall("phone_on", { on: true }), { class: "btn go" }), button("Keep it off", () => { openRows.delete("phone"); drawPhone(phone); }, { class: "btn quiet" })));
  }
  const said = h("div", { class: `said ${phone.trouble ? "bad" : ""}`, role: "status" }, phone.trouble);
  const connect = async () => { try { const a = await call("phone_link"); pairing = { ...a, until: Date.now() + a.minutes * 60000 }; drawPhone(phone); } catch (e) { said.className = "said bad"; said.textContent = e.message; } };
  const token = [aboutKey(phone.key), secretField(phone.key, async () => { await reload(); })];
  if (!phone.key.set) return [h("div", {}, h("b", {}, "1. Make a Telegram bot. "), "It is the contact that you write to. Make a new one that only this app uses."), token];
  const forget = button("Disconnect this phone", () => ask(forget, `${phone.owner} can no longer write to your bots after this. Disconnect?`, "Disconnect", async () => { drawPhone(await call("phone_forget")); }), { class: "btn quiet danger" });
  const remove = button("Remove the token", () => ask(remove, "Remove the Telegram token from this computer? The phone is disconnected too.", "Remove", async () => { await call("key_remove", { name: phone.key.name }); await reload(); }), { class: "btn quiet danger" });
  const other = h("details", {}, h("summary", {}, "Use another token"), h("div", { class: "need", style: "margin-top:8px" }, token, h("div", {}, remove)));
  if (phone.owner) {
    return [h("div", {}, "Open the chat with the bot in Telegram and write. Each of your bots has a topic of its own there: what you write in it goes to that bot, and its scheduled results arrive in it. /new makes a bot, /stop ends what one is doing. Without topics, /bots picks who gets your messages."),
      h("div", { class: "note" }, "Everything in that chat goes through Telegram's servers and is not end-to-end encrypted. This computer has to be awake with the app open; Telegram keeps what you write for up to 24 hours."), said, h("div", { class: "acts" }, forget), other];
  }
  const answer = (a, yes) => async () => phoneCall("phone_accept", { id: a.id, yes });
  if (phone.askers.length) {
    return [phone.askers.map((a) => h("div", { class: "need warn" }, h("div", {}, h("b", {}, a.name || "Somebody"), ` wrote to @${phone.bot || "your Telegram bot"} ${ago(a.at) === "now" ? "just now" : `${ago(a.at)} ago`}. Is this your phone? Whoever you connect can use all your bots.`),
      h("div", { class: "acts" }, busyButton("Yes, connect it", answer(a, true), { class: "btn go" }), busyButton("No", answer(a, false), { class: "btn quiet" })))), said, other];
  }
  return [h("div", {}, h("b", {}, "2. Connect your phone. "), "The bots do not answer before that. Write anything to ", phone.bot ? h("code", {}, `@${phone.bot}`) : "your new bot", " in Telegram, and confirm here that it was you. Or scan a code."),
    pairing ? h("div", { class: "pair" }, qr(pairing.qr), h("div", { class: "need" }, h("div", {}, "Scan this with the camera of your phone, then press ", h("b", {}, "Start"), " in Telegram."),
      h("div", { class: "note" }, "Or write this to ", h("code", {}, `@${pairing.bot}`), " in Telegram: ", h("code", {}, `/start ${pairing.code}`)), h("div", { class: "note" }, `It works once, for ${pairing.minutes} minutes. Do not show it to anyone.`)))
      : h("div", {}, busyButton("Show the code to scan", connect, { class: "btn" })), said, other];
}
/** Dark on white in both themes, with the white border that cameras need. */
function qr(rows) {
  const n = rows.length + 8;
  const make = (tag, props) => { const e = document.createElementNS("http://www.w3.org/2000/svg", tag); for (const [k, v] of Object.entries(props)) e.setAttribute(k, v); return e; };
  const s = make("svg", { viewBox: `0 0 ${n} ${n}`, width: 176, height: 176, role: "img", "aria-label": "Code to scan with your phone", "shape-rendering": "crispEdges" });
  s.append(make("rect", { width: n, height: n, fill: "#fff" }), make("path", { fill: "#000", d: rows.flatMap((r, y) => [...r].map((c, x) => (c === "1" ? `M${x + 4} ${y + 4}h1v1h-1z` : ""))).join("") }));
  return s;
}

// ---------- health ----------
const PAGES = { model: "model", decisions: "decisions", keys: "keys", connectors: "connectors", mcp: "mcp", phone: "phone" };
function health(found) {
  const run = busyButton(found.length ? "Check again" : "Check everything", async () => { try { health(await call("doctor")); } catch (e) { toast(e.message); } }, { class: "btn" });
  page?.groups.health.replaceChildren(h("div", { style: "padding:12px 0" }, run), ...found.map((f) => h("div", { class: `find ${f.state}` }, icon({ ok: "check", note: "pulse", bad: "cross" }[f.state]), h("div", {}, h("span", { class: "name" }, f.what), h("p", {}, f.said), f.fix ? h("p", {}, f.fix, " ", PAGES[f.page] ? h("a", { onclick: () => document.getElementById(`at-${f.page}`)?.scrollIntoView({ behavior: "smooth" }) }, "Show") : f.page?.startsWith("bot") ? h("a", { onclick: () => go("bot", f.page) }, "Open the bot") : "") : null))));
}
