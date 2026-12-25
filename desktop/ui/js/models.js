// Choosing the model: any provider in the catalogue, a model on this computer, or your own server.
import { h, icon, popover, size, busyButton } from "./dom.js";
import { call } from "./api.js";
import { app, refresh } from "./main.js";
import { secretField, aboutKey } from "./secret.js";

const money = (m) => (m.price_in == null ? "" : m.price_in === 0 && !m.price_out ? "free" : `$${+m.price_in.toFixed(2)} / $${+(m.price_out ?? 0).toFixed(2)}`);

export function modelButton() {
  const m = app.status?.model;
  const missing = !m || !m.key;
  const b = h("button", { type: "button", class: `pick${missing ? " asks" : ""}`, title: m ? `${m.provider_name}, ${m.window.context.toLocaleString()} tokens (${m.window.source})` : "Choose a model", onclick: () => openModels(b) },
    h("span", {}, m ? m.name : "Choose a model"), m ? h("small", {}, m.key ? size(m.window.context) : "needs a key") : null, icon("down", 12));
  return b;
}

/** The picker on its own, for the first page and for the menu. */
export function modelPicker(chosen = () => {}, place = () => {}) {
  const provider = h("select", { class: "field", "aria-label": "Provider" });
  const search = h("input", { class: "field", type: "search", placeholder: "Search models", "aria-label": "Search models", autofocus: true });
  const rows = h("div", { class: "rows" });
  const foot = h("div", { class: "foot" });
  const box = h("div", { class: "models" }, h("div", { class: "top" }, provider, search), rows, foot);
  let all = null;
  let found = null;
  let at = -1;

  const current = () => app.status?.model;
  const fresh = async () => { await refresh(); chosen(); drawFoot(); };
  async function choose(id, extra = {}) {
    try {
      app.status = await call("model_set", { provider: provider.value, model: id, ...extra });
      draw();
      await fresh();
    } catch (e) { rows.prepend(h("p", { class: "said bad" }, e.message)); }
  }

  function drawFoot() {
    const m = current();
    foot.hidden = !m;
    if (!m) return;
    const field = h("input", { class: "field", type: "number", min: 2000, step: 1000, placeholder: m.window.context, value: all?.chosen?.context ?? "", "aria-label": "Context window in tokens", title: "Leave empty to let the app find it out" });
    field.addEventListener("change", () => call("model_set", { provider: m.provider, model: m.model, context: field.value ? Number(field.value) : null }).then(async () => { all = await call("providers"); await fresh(); }).catch((e) => { foot.append(e.message); }));
    foot.replaceChildren(h("span", {}, `Context window ${m.window.source}. Prompts, replies and chat history follow it.`), field);
  }

  function draw() {
    const words = search.value.toLowerCase().split(/\s+/).filter(Boolean);
    const m = current();
    const list = (found?.models ?? []).filter((x) => words.every((w) => `${x.id} ${x.name ?? ""}`.toLowerCase().includes(w)));
    if (!words.length && found?.first) list.sort((a, b) => (b.id === found.first) - (a.id === found.first));
    at = -1;
    const p = all.providers.find((x) => x.id === provider.value);
    const top = [];
    if (p && !p.set && p.key_name) top.push(h("div", { style: "padding:4px 9px 10px" }, h("div", { style: "margin-bottom:6px" }, `${p.name} needs a key.`), secretField({ name: p.key_name, label: p.name, set: false }, async () => { all = await call("providers"); await load(); await fresh(); }),
      aboutKey({ how: "", help: p.key_page, hosts: [new URL(p.address).host] })));
    if (found?.said) top.push(h("p", { class: "said bad" }, found.said));
    if (p?.local && !found?.models.length) top.push(h("p", {}, `Nothing answers at ${p.address}. Start ${p.name} and download a model, then open this again.`));
    rows.replaceChildren(...top, ...list.slice(0, 250).map((x) => {
      const on = m && m.provider === provider.value && m.model === x.id;
      return h("button", { type: "button", class: "item", onclick: () => choose(x.id), title: x.id }, h("span", {}, x.name || x.id), h("small", {}, [x.id === found.first ? "suggested" : "", money(x), size(x.context)].filter(Boolean).join("  ·  ")), h("i", { style: "width:14px" }, on ? icon("check", 14) : ""));
    }), !list.length && words.length ? h("button", { type: "button", class: "item", onclick: () => choose(search.value.trim()) }, h("span", {}, `Use “${search.value.trim()}”`)) : "");
    place();
  }

  async function load() {
    if (provider.value === "+custom") return drawCustom();
    rows.replaceChildren(h("p", {}, "Loading…"));
    search.hidden = false;
    const wanted = provider.value;
    try { const answer = await call("models", { provider: wanted }); if (provider.value !== wanted) return; found = answer; } catch (e) { found = { models: [], said: e.message }; }
    draw();
  }

  function drawCustom() {
    search.hidden = true;
    const c = all.custom ?? {};
    const url = h("input", { class: "field", placeholder: "http://127.0.0.1:8080/v1", value: c.url ?? "", "aria-label": "Address" });
    const name = h("input", { class: "field", placeholder: "Name", value: c.name ?? "", "aria-label": "Name" });
    const style = h("select", { class: "field", "aria-label": "Protocol" }, [["open_ai", "OpenAI style"], ["anthropic", "Anthropic style"], ["ollama", "Ollama style"]].map(([v, t]) => h("option", { value: v, selected: v === c.style }, t)));
    const said = h("div", { class: "said bad" });
    rows.replaceChildren(h("div", { class: "need", style: "padding:6px 9px" }, h("div", { class: "note" }, "Any server that speaks one of these protocols: vLLM, llama.cpp, LM Studio, a company gateway."), url, name, style,
      h("div", {}, busyButton("Connect", async () => {
        try {
          found = await call("custom_set", { url: url.value, name: name.value, style: style.value });
          all = await call("providers");
          fill(found.provider);
          search.hidden = false;
          draw();
        } catch (e) { said.textContent = e.message; }
      }, { class: "btn" })), said));
    place();
  }

  function fill(pick) {
    const option = (p) => h("option", { value: p.id, selected: p.id === pick }, p.name);
    const group = (label, list) => (list.length ? h("optgroup", { label }, list.map(option)) : "");
    const ready = all.providers.filter((p) => p.set && !p.local);
    const local = all.providers.filter((p) => p.local);
    const known = all.providers.filter((p) => !p.set && !p.local && p.known);
    const rest = all.providers.filter((p) => !p.set && !p.local && !p.known).sort((a, b) => a.name.localeCompare(b.name));
    provider.replaceChildren(group("Connected", ready), group("On this computer", local), group("Needs a key", known), group("More", rest), h("option", { value: "+custom" }, "Your own server…"));
  }

  provider.addEventListener("change", load);
  search.addEventListener("input", draw);
  search.addEventListener("keydown", (e) => {
    const items = [...rows.querySelectorAll(".item")];
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      at = Math.max(0, Math.min(items.length - 1, at + (e.key === "ArrowDown" ? 1 : -1)));
      items.forEach((x, i) => x.classList.toggle("at", i === at));
      items[at]?.scrollIntoView({ block: "nearest" });
    } else if (e.key === "Enter") { e.preventDefault(); (items[Math.max(at, 0)])?.click(); }
  });
  (async () => {
    all = await call("providers");
    fill(all.chosen?.provider ?? all.providers.find((p) => p.set && !p.local)?.id ?? "anthropic");
    drawFoot();
    await load();
  })();
  return box;
}

export function openModels(anchor) {
  let box;
  box = popover(anchor, modelPicker(() => {}, () => box?.place()), { align: "end" });
}
