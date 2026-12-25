// The prompt box, the same on the first page and in a chat.
import { h, icon, iconButton } from "./dom.js";
import { app, go, toast } from "./main.js";
import { modelButton } from "./models.js";

export function composer({ placeholder, value = "", rows = 1, send, stop = null, plus = null }) {
  const area = h("textarea", { rows, placeholder, "aria-label": placeholder, value });
  const act = h("button", { type: "button", class: "send" });
  const model = h("span");
  const decides = h("button", { type: "button", class: "pick", onclick: () => go("connections", null, "decisions") });
  const hint = h("div", { class: "hint", role: "status" });
  let busy = false;
  let sending = false;

  const fit = () => { area.style.height = "auto"; area.style.height = `${Math.min(area.scrollHeight + 2, innerHeight * 0.38)}px`; };
  const draw = () => {
    const stops = busy && !area.value.trim() && stop;
    act.replaceChildren(icon(stops ? "stop" : "up"));
    act.title = stops ? "Stop" : "Send";
    act.setAttribute("aria-label", act.title);
    act.disabled = !stops && (!area.value.trim() || sending);
  };
  async function go_() {
    if (busy && !area.value.trim() && stop) return stop();
    const text = area.value.trim();
    if (!text || sending) return;
    sending = true;
    draw();
    try { await send(text); area.value = ""; fit(); } catch (e) { toast(e.message); } finally { sending = false; draw(); }
  }
  act.addEventListener("click", go_);
  area.addEventListener("input", () => { fit(); draw(); });
  area.addEventListener("keydown", (e) => { if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); go_(); } });

  let shown = "";
  function update(state = {}) {
    if ("busy" in state) busy = state.busy;
    draw();
    const s = app.status;
    const now = JSON.stringify([s?.model, s?.decisions.using, s?.decisions.trouble]);
    if (now === shown) return;
    shown = now;
    model.replaceChildren(modelButton());
    const u = s?.decisions.using;
    decides.replaceChildren(icon("spark", 13), h("span", {}, u?.id === "llm" ? "LLM decides" : s.decisions.trouble ? `${u?.name} is off, LLM decides` : `${u?.name} decides`));
    decides.title = s?.decisions.trouble || (u?.about ?? "");
  }
  update();
  requestAnimationFrame(fit);
  const add = plus ? iconButton("plus", "Add", () => plus(add)) : null;
  const element = h("div", {}, h("div", { class: "compose" }, area, h("div", { class: "under" }, add, decides, h("span", { class: "space" }), model, act)), hint);
  return { element, update, focus: () => area.focus(), value: () => area.value, set: (t) => { area.value = t; fit(); draw(); } };
}
