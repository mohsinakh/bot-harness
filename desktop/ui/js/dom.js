// Small helpers. Text always goes in as text, never as HTML: what bots show comes from the web.

export function h(tag, props = {}, ...children) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props ?? {})) {
    if (v == null || v === false) continue;
    if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else if (k === "class") e.className = v;
    else if (k in e && k !== "list" && k !== "role") e[k] = v;
    else e.setAttribute(k, v === true ? "" : v);
  }
  e.append(...children.flat(9).filter((c) => c != null && c !== false));
  return e;
}

const PATHS = {
  plus: "M8 3v10M3 8h10",
  up: "M8 13V3.5M3.8 7.5 8 3.3l4.2 4.2",
  stop: "M4.5 4.5h7v7h-7z",
  chevron: "m6 4 4 4-4 4",
  down: "m4 6 4 4 4-4",
  check: "m3.5 8.5 3 3 6-7",
  cross: "m4 4 8 8M12 4l-8 8",
  side: "M2.5 3.5h11v9h-11zM6 3.5v9",
  plug: "M6 2v3M10 2v3M4 5h8v2.5a4 4 0 0 1-8 0zM8 11.5V14",
  play: "M5 3.5v9l7-4.5z",
  clock: "M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12zM8 4.8V8l2.2 1.6",
  code: "m5.5 4.5-3.5 3.5 3.5 3.5M10.5 4.5 14 8l-3.5 3.5",
  log: "M3 4h10M3 8h10M3 12h6",
  plan: "M3.2 4.2h1M3.2 8h1M3.2 11.8h1M6.5 4.2h6.3M6.5 8h6.3M6.5 11.8h6.3",
  pen: "m3 13 .7-2.8 7-7 2.1 2.1-7 7z",
  globe: "M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12zM2 8h12M8 2c-4 4-4 8 0 12M8 2c4 4 4 8 0 12",
  search: "M7 11.5a4.5 4.5 0 1 0 0-9 4.5 4.5 0 0 0 0 9zM10.4 10.4 13.5 13.5",
  key: "M9.8 9.2a3.2 3.2 0 1 0-3-3L2.5 10.5V13H5l.8-.8V11H7l1-1z",
  spark: "M8 2.5v3M8 10.5v3M2.5 8h3M10.5 8h3M4.2 4.2l2 2M9.8 9.8l2 2M11.8 4.2l-2 2M6.2 9.8l-2 2",
  folder: "M2.5 4.5h4l1.3 1.5h5.7v6.5h-11z",
  trash: "M3 4.5h10M6.2 4.5V3h3.6v1.5M4.5 4.5l.6 8.5h5.8l.6-8.5",
  more: "M3.5 8h.01M8 8h.01M12.5 8h.01",
  eye: "M1.8 8S4 3.8 8 3.8 14.2 8 14.2 8 12 12.2 8 12.2 1.8 8 1.8 8zM8 9.7a1.7 1.7 0 1 0 0-3.4 1.7 1.7 0 0 0 0 3.4z",
  pulse: "M1.8 8.5h3l1.7-4.5 3 8 1.7-3.5h3",
  out: "M6 3.5H3.5v9h9V10M9 3h4v4M13 3 7.5 8.5",
};
export function icon(name, size = 16) {
  const s = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  for (const [k, v] of Object.entries({ viewBox: "0 0 16 16", width: size, height: size, fill: name === "stop" || name === "play" ? "currentColor" : "none", stroke: "currentColor", "stroke-width": name === "more" ? 2 : 1.3, "stroke-linecap": "round", "stroke-linejoin": "round", "aria-hidden": "true" })) s.setAttribute(k, v);
  const p = document.createElementNS("http://www.w3.org/2000/svg", "path");
  p.setAttribute("d", PATHS[name]);
  s.append(p);
  return s;
}

export const button = (text, onclick, props = {}) => h("button", { type: "button", onclick, ...props }, text);
export const iconButton = (name, label, onclick, props = {}) => h("button", { type: "button", class: "ico", title: label, "aria-label": label, onclick, ...props }, icon(name));

/** Runs an async click handler once at a time and shows what went wrong next to it. */
export function busyButton(text, work, props = {}) {
  const b = button(text, async () => {
    b.disabled = true;
    b.classList.add("working");
    try { await work(b); } finally { b.disabled = false; b.classList.remove("working"); }
  }, props);
  return b;
}

let openLink = () => {};
export const onLink = (f) => { openLink = f; };
export const link = (text, url) => h("a", { href: url, onclick: (e) => { e.preventDefault(); openLink(url); } }, text);

// ---------- Markdown, as far as answers use it ----------
function inline(text) {
  const out = [];
  const find = /\*\*(.+?)\*\*|`([^`]+)`|\[([^\]]+)\]\((https:\/\/[^\s)]+)\)|(https:\/\/[^\s<>"')\]]+[^\s<>"')\].,;:!?])|(?<![\w*])\*([^*\s][^*]*?)\*(?![\w*])/g;
  let at = 0;
  for (const m of text.matchAll(find)) {
    if (m.index > at) out.push(text.slice(at, m.index));
    if (m[1]) out.push(h("strong", {}, inline(m[1])));
    else if (m[2]) out.push(h("code", {}, m[2]));
    else if (m[3]) out.push(link(m[3], m[4]));
    else if (m[5]) out.push(link(short(m[5]), m[5]));
    else out.push(h("em", {}, inline(m[6])));
    at = m.index + m[0].length;
  }
  if (at < text.length) out.push(text.slice(at));
  return out;
}
const short = (url) => { const t = url.replace(/^https:\/\/(www\.)?/, "").replace(/\/$/, ""); return t.length > 48 ? t.slice(0, 46) + "…" : t; };

export function markdown(text) {
  const root = h("div", { class: "md" });
  const lines = text.replace(/\r/g, "").split("\n");
  let para = [];
  let lists = [];
  const flush = () => { if (para.length) root.append(h("p", {}, para.flatMap((l, i) => (i ? [h("br"), ...inline(l)] : inline(l))))); para = []; };
  const endLists = () => { lists = []; };
  for (let i = 0; i < lines.length; i++) {
    const l = lines[i];
    let m;
    if (/^\s*```/.test(l)) {
      flush(); endLists();
      const code = [];
      while (++i < lines.length && !/^\s*```/.test(lines[i])) code.push(lines[i]);
      root.append(h("pre", {}, h("code", {}, code.join("\n"))));
    } else if (/^\s*\|.*\|\s*$/.test(l) && /^\s*\|[\s:|-]+\|\s*$/.test(lines[i + 1] ?? "")) {
      flush(); endLists();
      const cells = (row) => row.trim().slice(1, -1).split("|").map((c) => c.trim());
      const head = h("tr", {}, cells(l).map((c) => h("th", {}, inline(c))));
      const body = [];
      for (i += 2; i < lines.length && /^\s*\|.*\|\s*$/.test(lines[i]); i++) body.push(h("tr", {}, cells(lines[i]).map((c) => h("td", {}, inline(c)))));
      i--;
      root.append(h("div", { class: "wide" }, h("table", {}, h("thead", {}, head), h("tbody", {}, body))));
    } else if ((m = l.match(/^(#{1,4})\s+(.*)/))) {
      flush(); endLists();
      root.append(h("h4", {}, inline(m[2])));
    } else if ((m = l.match(/^(\s*)([-*•]|\d+[.)])\s+(.*)/))) {
      flush();
      const depth = m[1].length;
      while (lists.length && lists.at(-1).depth > depth) lists.pop();
      if (!lists.length || lists.at(-1).depth < depth) {
        const list = h(/\d/.test(m[2]) ? "ol" : "ul", /\d/.test(m[2]) ? { start: parseInt(m[2], 10) } : {});
        (lists.at(-1)?.item ?? root).append(list);
        lists.push({ depth, list });
      }
      const item = h("li", {}, inline(m[3]));
      lists.at(-1).list.append(item);
      lists.at(-1).item = item;
    } else if (!l.trim()) {
      flush();
      if (!/^\s*([-*•]|\d+[.)])\s/.test(lines[i + 1] ?? "")) endLists();
    } else if (lists.length && /^\s+/.test(l)) {
      lists.at(-1).item.append(h("br"), ...inline(l.trim()));
    } else {
      endLists();
      para.push(l);
    }
  }
  flush();
  return root;
}

// ---------- menus ----------
/** A small panel next to `anchor`. Closes on Escape, on a click outside, or when it is opened again. */
export function popover(anchor, content, { align = "start", className = "" } = {}) {
  const layer = document.getElementById("float");
  const again = layer.firstChild?.anchor === anchor;
  closePopover();
  if (again) return null;
  const box = h("div", { class: `pop ${className}` }, content);
  box.anchor = anchor;
  layer.append(box);
  const place = () => {
    const a = anchor.getBoundingClientRect();
    const b = box.getBoundingClientRect();
    const x = align === "end" ? a.right - b.width : a.left;
    const above = a.top > innerHeight - a.bottom;
    box.style.left = `${Math.max(8, Math.min(x, innerWidth - b.width - 8))}px`;
    box.style.top = above ? "" : `${a.bottom + 6}px`;
    box.style.bottom = above ? `${innerHeight - a.top + 6}px` : "";
    box.style.maxHeight = `${(above ? a.top : innerHeight - a.bottom) - 20}px`;
  };
  place();
  box.place = place;
  setTimeout(() => (box.querySelector("[autofocus]") ?? box.querySelector("input, button"))?.focus());
  return box;
}
export function closePopover() {
  const box = document.getElementById("float").firstChild;
  if (!box) return false;
  const back = box.contains(document.activeElement) && box.anchor;
  box.remove();
  if (back) back.focus();
  return true;
}
addEventListener("pointerdown", (e) => {
  const box = document.getElementById("float").firstChild;
  if (box && !box.contains(e.target) && !box.anchor?.contains(e.target)) closePopover();
});
addEventListener("resize", closePopover);

// ---------- words ----------
export function ago(iso) {
  const s = (Date.now() - new Date(iso)) / 1000;
  if (s < 60) return "now";
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  if (s < 86400) return `${Math.floor(s / 3600)}h`;
  if (s < 7 * 86400) return `${Math.floor(s / 86400)}d`;
  return new Date(iso).toLocaleDateString(undefined, { day: "numeric", month: "short" });
}
export function size(n) {
  if (!n) return "";
  return n >= 1e6 ? `${+(n / 1e6).toFixed(1)}M` : `${Math.round(n / 1000)}K`;
}
export const seconds = (ms) => (ms < 1 ? "under 1 ms" : ms < 950 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(ms < 9950 ? 1 : 0)} s`);
export const DAYS = { mon: "Monday", tue: "Tuesday", wed: "Wednesday", thu: "Thursday", fri: "Friday", sat: "Saturday", sun: "Sunday" };
export function onDays(days) {
  if (!days?.length) return "every day";
  if (days.length === 5 && !days.includes("sat") && !days.includes("sun")) return "Monday to Friday";
  const names = Object.keys(DAYS).filter((d) => days.includes(d)).map((d) => DAYS[d]);
  return `every ${names.length > 1 ? `${names.slice(0, -1).join(", ")} and ${names.at(-1)}` : names[0]}`;
}
export function when(s) {
  if (s.daily_at) return `${onDays(s.on_days)} at ${s.daily_at}`;
  const n = s.every_minutes;
  if (n % 60 === 0) return n === 60 ? "every hour" : `every ${n / 60} hours`;
  return n === 1 ? "every minute" : `every ${n} minutes`;
}
export const inShort = (description) => { const t = description.trim().replace(/^the user (wants|asks)( to)?\s+/i, "").replace(/\.$/, ""); return t.charAt(0).toUpperCase() + t.slice(1); };
export const plural = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;
