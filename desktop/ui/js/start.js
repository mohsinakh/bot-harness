// The first page: say what a new bot should do. Before that, once, what the app needs to work.
import { h, icon, button } from "./dom.js";
import { call } from "./api.js";
import { app, go, refresh, sideToggle, modelMissing } from "./main.js";
import { composer } from "./compose.js";
import { modelPicker } from "./models.js";
import { deciderChooser } from "./connections.js";

const IDEAS = [
  "Every morning at 8, show me the top Hacker News stories about AI, with one line on why each matters",
  "Tell me the weather in Pune when I ask, and warn me at 7 if it will rain",
  "Look through a folder of invoices and list what is due this week",
  "Watch the issues of a GitHub repository and tell me which ones look urgent",
];

let box;
let draft = "";
let compose;

export function open(main) {
  box = h("div", { class: "start" });
  main.append(h("div", { class: "bar", "data-tauri-drag-region": true }, h("span", { class: "opener" }, sideToggle())), box);
  if (app.status.welcomed && !modelMissing()) prompt(); else setup();
}
export function leave() { draft = compose?.value() ?? ""; compose = null; }
export function update() { compose?.update(); }

function prompt() {
  compose = composer({
    placeholder: "Describe a job. The bot asks at most one question, shows you its plan, and builds itself.",
    value: draft,
    rows: 3,
    send: async (text) => { const made = await call("create", { purpose: text }); draft = ""; compose = null; await refresh(); go("bot", made.id); },
  });
  box.replaceChildren(h("h1", {}, "What should the new bot do?"), compose.element,
    h("div", { class: "ideas" }, IDEAS.map((t) => button(t, () => { compose.set(t); compose.focus(); }))));
  compose.focus();
}

function setup() {
  const model = h("div", { class: "step" });
  const decide = h("div", { class: "step" });
  const done = button("Start", async () => { await call("welcomed"); await refresh(); prompt(); }, { class: "btn go" });
  const later = h("span", { class: "note" });
  let open = modelMissing();
  const drawModel = () => {
    const m = app.status.model;
    const ready = m && m.key;
    model.replaceChildren(h("h2", {}, ready ? icon("check") : "", "A language model"),
      h("p", {}, "It plans the bot, writes its scripts and writes its answers. Any provider works, and so does a model on this computer. The size of its context window is picked up by itself."),
      ready && !open ? h("div", { class: "acts" }, h("span", {}, `${m.name}, from ${m.provider_name}`), button("Change", () => { open = true; drawModel(); }, { class: "btn quiet" }))
        : h("div", { class: "pick-here", style: "border:1px solid var(--line-2);border-radius:10px;padding:5px;background:var(--raised)" }, wide(modelPicker(() => { if (!modelMissing()) { open = false; drawModel(); } }))));
    done.disabled = !ready;
    later.textContent = ready ? "" : "Choose a model first.";
  };
  const wide = (e) => { e.style.width = "100%"; return e; };
  const drawDecide = () => decide.replaceChildren(h("h2", {}, app.status.decisions.using.id === "llm" ? "" : icon("check"), "Who decides what a message needs"),
    h("p", {}, "A small decision model does this in milliseconds and for almost nothing. Connect Jev with a key, or Laya if it runs on your computer. With neither, clear messages are decided by a built-in classifier and the LLM takes the rest."),
    deciderChooser(drawDecide));
  box.replaceChildren(h("div", { class: "setup" }, h("h1", {}, "Two things before the first bot"), model, decide, h("div", { class: "step acts" }, done, later)));
  drawModel();
  drawDecide();
}
