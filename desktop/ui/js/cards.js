// The two cards in a chat that wait for the user: the plan, and a missing key.
import { h, icon, button, busyButton, iconButton, inShort, when, onDays, DAYS, plural } from "./dom.js";
import { call, pickFolder } from "./api.js";
import { secretField, aboutKey } from "./secret.js";
import { app, refresh } from "./main.js";

export const stepRow = (s) => h("li", {}, icon(s.kind === "script" ? "code" : s.kind === "use" ? "plug" : s.kind === "research" ? "search" : "spark", 14),
  h("span", {}, s.kind === "script" ? s.purpose : s.kind === "use" ? app.actions[s.action] ?? s.action : s.kind === "research" ? `Looks this up on the web and writes one answer: ${s.task}` : s.instructions, s.effect === "write" ? [" ", h("span", { class: "tag" }, "changes things")] : null));

/** Website names on a card. "*" stands for all public ones. */
export const sites = (hosts) => h("div", { class: "hosts" }, hosts.map((x) => h("span", {}, x === "*" ? "any public website, reading only" : x)));

/** Rows to edit when things run. `value()` gives them back. */
export function scheduleEditor(plan, rows) {
  const box = h("div");
  const list = rows.map((r) => ({ ...r }));
  const title = (name) => inShort(plan.actions.find((a) => a.name === name)?.description ?? name);
  const free = plan.actions.filter((a) => a.args.every((x) => !x.required));
  const draw = () => {
    box.replaceChildren(...list.map((s, i) => {
      const daily = Boolean(s.daily_at);
      const unit = !daily && s.every_minutes % 1440 === 0 ? 1440 : !daily && s.every_minutes % 60 === 0 ? 60 : 1;
      const time = h("input", { class: "field", type: "time", value: s.daily_at ?? "08:00", "aria-label": "Time", onchange: (e) => { if (e.target.value) s.daily_at = e.target.value; } });
      const count = h("input", { class: "field", type: "number", min: 1, value: daily ? 60 : s.every_minutes / unit, "aria-label": "How many" });
      const units = h("select", { class: "field", "aria-label": "Unit" }, [[1, "minutes"], [60, "hours"], [1440, "days"]].map(([v, t]) => h("option", { value: v, selected: v === unit }, t)));
      const keep = () => { s.every_minutes = Math.max(1, Math.round(Number(count.value) || 1)) * Number(units.value); };
      count.addEventListener("change", keep);
      units.addEventListener("change", keep);
      const kind = h("select", { class: "field", "aria-label": "How often", onchange: (e) => { if (e.target.value === "every") Object.assign(s, { daily_at: null, on_days: [], every_minutes: 60 }); else Object.assign(s, { daily_at: s.daily_at || "08:00", on_days: e.target.value.split(",").filter(Boolean), every_minutes: null }); draw(); } },
        [...new Set(["", "mon,tue,wed,thu,fri", ...Object.keys(DAYS), daily ? (s.on_days ?? []).join(",") : ""])].map((d) => h("option", { value: d, selected: daily && d === (s.on_days ?? []).join(",") }, `${onDays(d.split(",").filter(Boolean))} at`)),
        h("option", { value: "every", selected: !daily }, "every"));
      return h("div", { class: "row" }, h("label", {}, title(s.action)), h("div", { class: "line" }, h("input", { type: "checkbox", class: "switch", checked: s.enabled, "aria-label": `Run ${title(s.action)} by itself`, onchange: (e) => { s.enabled = e.target.checked; } }),
        kind, daily ? time : [count, units], iconButton("cross", "Remove", () => { list.splice(i, 1); draw(); })));
    }), free.length ? h("div", { class: "row" }, h("span", { class: "note" }, list.length ? "" : "Only when you ask."), h("div", {}, (() => {
      const pick = h("select", { class: "field", style: "max-width:260px", "aria-label": "Add a schedule", onchange: () => { if (pick.value) { list.push({ action: pick.value, daily_at: "08:00", every_minutes: null, args: {}, enabled: true }); draw(); } } }, h("option", { value: "" }, "Add a time…"), free.map((a) => h("option", { value: a.name }, inShort(a.description))));
      return pick;
    })())) : "");
  };
  draw();
  return { element: box, value: () => list };
}

export function planCard(m, live, id, after) {
  const { plan, keys = [], hosts = [], change = false } = m.data;
  const actions = plan.actions.map((a) => h("div", { class: "does" }, h("b", {}, inShort(a.description)), h("ol", {}, a.steps.map(stepRow))));
  if (!live) {
    return h("details", { class: "steps" }, h("summary", {}, icon("chevron", 13), `Plan with ${plural(plan.actions.length, "action")}`), h("div", { class: "card", style: "margin-top:8px;color:var(--text)" }, h("section", {}, h("p", { class: "lead" }, plan.summary)), h("section", {}, actions),
      plan.schedules.length ? h("section", {}, h("h3", {}, "By itself"), plan.schedules.map((s) => h("div", {}, `${inShort(plan.actions.find((a) => a.name === s.action)?.description ?? s.action)}: ${s.enabled ? when(s) : "off"}`))) : null));
  }
  const times = scheduleEditor(plan, plan.schedules);
  const inputs = plan.needs.filter((n) => n.kind !== "secret").map((n) => {
    const input = n.kind === "setting" && typeof n.value === "boolean" ? h("input", { type: "checkbox", class: "switch", checked: n.value })
      : h("input", { class: "field", type: typeof n.value === "number" ? "number" : "text", step: "any", value: Array.isArray(n.value) ? n.value.join(", ") : n.value ?? "", placeholder: n.kind === "folder" ? "Choose a folder" : n.required ? "" : "optional" });
    const browse = n.kind === "folder" ? button("Choose…", async () => { const p = await pickFolder(); if (p) input.value = p; else input.focus(); }, { class: "btn" }) : null;
    return { n, input, element: h("div", { class: "row" }, h("label", {}, n.label), h("div", {}, h("div", { class: "line" }, input, browse), h("div", { class: "note" }, n.why, n.kind === "folder" ? (n.access === "write" ? " It may change files there." : " It only reads there.") : ""))) };
  });
  const said = h("span", { class: "said bad" });
  const confirm = busyButton(change ? "Change it" : "Build it", async () => {
    said.textContent = "";
    try {
      await call("confirm", { id, values: Object.fromEntries(inputs.map(({ n, input }) => [n.key, input.type === "checkbox" ? input.checked : input.value.trim()])), schedules: times.value() });
      after();
    } catch (e) { said.textContent = e.message; }
  }, { class: "btn go" });
  return h("div", { class: "card" },
    h("section", {}, h("p", { class: "lead" }, plan.summary)),
    h("section", {}, h("h3", {}, "What it can do"), actions),
    h("section", {}, h("h3", {}, "When it runs by itself"), times.element),
    inputs.length ? h("section", {}, h("h3", {}, "Settings"), inputs.map((i) => i.element)) : null,
    keys.length || hosts.length ? h("section", {}, h("h3", {}, "Access"), keys.map((k) => h("div", { class: "row" }, h("span", {}, k.label), h("span", { class: "note" }, k.set ? "you already added this key" : "I will ask for this key in the next step"))),
      hosts.length ? h("div", { class: "row" }, h("span", {}, "Websites"), sites(hosts)) : null) : null,
    plan.assumptions.length ? h("section", {}, h("h3", {}, "I assumed"), h("ul", { class: "plain" }, plan.assumptions.map((a) => h("li", {}, a)))) : null,
    h("section", { class: "foot" }, confirm, change ? busyButton("Keep it as it was", async () => { try { await call("send", { id, text: "cancel" }); after(); } catch (e) { said.textContent = e.message; } }, { class: "btn quiet" }) : null, h("span", { class: "note" }, "or write below what should be different"), said));
}

export function accessCard(m, live, id, after) {
  const needs = m.data.needs ?? [];
  if (!live) return h("div", { class: "folded" }, `Asked for: ${needs.map((n) => n.label).join(", ")}`);
  return h("div", { class: "card" }, needs.map((n) => {
    if (n.state === "hosts") {
      const said = h("span", { class: "said bad" });
      return h("section", { class: "need" }, h("b", {}, n.label), h("div", {}, "This bot wants to send your saved key to ", h("code", {}, n.new_hosts.join(", ")), ". So far it only goes to ", h("code", {}, n.hosts.join(", ") || "no website"), "."),
        h("div", { class: "acts" }, busyButton("Allow it", async () => { try { await call("key_allow", { name: n.name, hosts: n.new_hosts }); after(); } catch (e) { said.textContent = e.message; } }, { class: "btn" }), h("span", { class: "note" }, "or write below that it should work without"), said));
    }
    return h("section", { class: "need" }, h("b", {}, n.label), aboutKey(n), n.state === "wrong" ? h("div", { class: "said bad" }, "The website did not accept the key that is saved now.") : null, secretField({ ...n, set: n.state === "wrong" }, async () => { await refresh(); after(); }));
  }), h("section", { class: "foot" }, button("Check again", async () => { await call("recheck", { id }).catch(() => {}); after(); }, { class: "btn quiet" }), h("span", { class: "note" }, "I go on by myself as soon as the key works.")));
}
