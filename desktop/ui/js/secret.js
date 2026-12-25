// The one field for keys. What is typed goes to private/keys.env and is never shown again.
import { h, busyButton, link } from "./dom.js";
import { call } from "./api.js";

/** `row` is a key as the app describes it. `done(answer)` runs after a key was saved. */
export function secretField(row, done, { label = "Save and test", placeholder = "" } = {}) {
  const input = h("input", { class: "field", type: "password", autocomplete: "off", spellcheck: false, placeholder: placeholder || (row.set ? "Paste a new key to replace the old one" : `Paste the key for ${row.label}`), "aria-label": `Key for ${row.label}` });
  const said = h("div", { class: "said", role: "status" });
  const save = busyButton(label, async () => {
    const value = input.value.trim();
    if (!value) { input.focus(); return; }
    said.className = "said";
    said.textContent = "Testing it…";
    try {
      const answer = await call("key_save", { name: row.name, value });
      input.value = "";
      said.className = `said ${answer.works ? "good" : ""}`;
      said.textContent = answer.said;
      await done?.(answer);
    } catch (e) {
      said.className = "said bad";
      said.textContent = e.message;
      input.select();
    }
  }, { class: "btn" });
  input.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); save.click(); } });
  return h("div", { class: "need" }, h("div", { class: "secret" }, input, save), said);
}

/** How to get it, and where it goes. */
export function aboutKey(row) {
  const hosts = row.hosts ?? [];
  return h("div", { class: "note" }, row.how ? `${row.how} ` : "", row.help ? [link("Open the page", row.help), ". "] : "", hosts.length ? `It is only ever sent to ${hosts.join(", ")}.` : "");
}
