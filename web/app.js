// The web app of the bot harness. One plain module, no build step, no outside requests.
//
// Safety rule: everything that comes from the server (messages, scripts, mail, logs) is untrusted.
// All of it goes through h(), which only ever makes text nodes. Never use innerHTML here.

// ---------- small helpers ----------
const $ = (id) => document.getElementById(id);
const kidsOf = (list) => list.flat(Infinity).filter((x) => x != null && x !== false && x !== '');

function h(tag, props = {}, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (v == null || v === false || k === 'value') continue;
    if (k === 'class') el.className = v;
    else if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else if (v === true) el[k] = true;
    else el.setAttribute(k, v);
  }
  el.append(...kidsOf(kids));
  if (props.value != null) el.value = props.value; // last, so a select already has its options
  return el;
}

/** Replace the children of `box`, keeping keyboard focus on the element with the same id. */
function swap(box, ...kids) {
  const id = box.contains(document.activeElement) ? document.activeElement.id : '';
  box.replaceChildren(...kidsOf(kids));
  if (id) $(id)?.focus({ preventScroll: true });
}

function show(el, text) { // for error lines
  el.textContent = text || '';
  el.hidden = !text;
}

const isNum = (x) => typeof x === 'number' && Number.isFinite(x);
const plural = (n, word) => `${n.toLocaleString()} ${word}${n === 1 ? '' : 's'}`;

function ms(x) {
  if (x < 1000) return `${Math.round(x)} ms`;
  if (x < 60000) return `${(x / 1000).toFixed(1)} s`;
  return `${Math.floor(x / 60000)} min ${Math.round((x % 60000) / 1000)} s`;
}

function percent(p) {
  const n = Math.round(p * 100);
  return n === 100 && p < 1 ? 'over 99%' : `${n}%`;
}

function clock(ts, seconds = false) {
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return '';
  const time = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', ...(seconds && { second: '2-digit' }) });
  return d.toDateString() === new Date().toDateString() ? time : `${d.toLocaleDateString([], { day: 'numeric', month: 'short' })} ${time}`;
}

function copyButton(text) {
  const b = h('button', { type: 'button', class: 'small', onclick: async () => {
    try { await navigator.clipboard.writeText(text); b.textContent = 'Copied'; } catch { b.textContent = 'Copy failed'; }
    setTimeout(() => { b.textContent = 'Copy path'; }, 1500);
  } }, 'Copy path');
  return b;
}

// ---------- a tiny Markdown subset, built from DOM nodes ----------
const INLINE = /(`+)(.+?)\1|\*\*(.+?)\*\*|\*(\S(?:.*?\S)?)\*(?!\w)|\[([^[\]]+)\]\((https?:\/\/[^\s()]+)\)/g;
const ITEM = /^\s*([-*•]|\d{1,4}[.)])\s+(\S.*)$/;
const RULE = /^\s*(-{3,}|\*{3,}|_{3,})\s*$/;
const cells = (line) => line.trim().replace(/^\||\|$/g, '').split('|').map((c) => c.trim());

function inline(line) {
  if (line.length > 5000) return [line]; // plain text, so odd input cannot make the patterns slow
  const out = [];
  let at = 0;
  for (const m of line.matchAll(INLINE)) {
    out.push(line.slice(at, m.index));
    if (m[2] !== undefined) out.push(h('code', {}, m[2]));
    else if (m[3] !== undefined) out.push(h('strong', {}, inline(m[3])));
    else if (m[4] !== undefined) out.push(h('em', {}, inline(m[4])));
    else out.push(`${m[5]} (${m[6]})`); // links stay text, so the real address is always visible
    at = m.index + m[0].length;
  }
  out.push(line.slice(at));
  return out;
}

function markdown(text) {
  const lines = String(text).replace(/\r\n?/g, '\n').split('\n');
  const out = [];
  const isTable = (i) => lines[i].includes('|') && /^[\s|:]*--[-:|\s]*$/.test(lines[i + 1] || '');
  const isBlock = (i) => /^\s*```|^#{1,6}\s/.test(lines[i]) || RULE.test(lines[i]) || ITEM.test(lines[i]) || isTable(i);
  for (let i = 0; i < lines.length;) {
    const line = lines[i];
    const heading = line.match(/^#{1,6}\s+(.*)$/);
    const item = line.match(ITEM);
    if (!line.trim()) i++;
    else if (/^\s*```/.test(line)) {
      const code = [];
      for (i++; i < lines.length && !/^\s*```\s*$/.test(lines[i]); i++) code.push(lines[i]);
      i++;
      out.push(h('pre', { tabindex: '0' }, h('code', {}, code.join('\n'))));
    } else if (heading) {
      out.push(h('p', { class: 'md-head' }, inline(heading[1])));
      i++;
    } else if (isTable(i)) {
      const head = cells(line);
      const rows = [];
      for (i += 2; i < lines.length && lines[i].includes('|'); i++) rows.push(cells(lines[i]));
      out.push(h('div', { class: 'table', tabindex: '0' }, h('table', {},
        h('thead', {}, h('tr', {}, head.map((c) => h('th', {}, inline(c))))),
        h('tbody', {}, rows.map((r) => h('tr', {}, r.map((c) => h('td', {}, inline(c)))))))));
    } else if (RULE.test(line)) {
      out.push(h('hr'));
      i++;
    } else if (item) {
      const ordered = /\d/.test(item[1]);
      const list = h(ordered ? 'ol' : 'ul', { class: /^\s{2}/.test(line) ? 'sub' : null, start: ordered ? String(parseInt(item[1], 10)) : null });
      for (let m; i < lines.length && (m = lines[i].match(ITEM)) && /\d/.test(m[1]) === ordered;) {
        const li = h('li', {}, inline(m[2]));
        for (i++; i < lines.length && /^\s{2,}\S/.test(lines[i]) && !isBlock(i); i++) li.append(' ', ...inline(lines[i].trim()));
        list.append(li);
      }
      out.push(list);
    } else {
      const p = h('p', {}, inline(line));
      for (i++; i < lines.length && lines[i].trim() && !isBlock(i); i++) p.append(h('br'), ...inline(lines[i]));
      out.push(p);
    }
  }
  return out;
}

// ---------- API ----------
class ApiError extends Error {
  constructor(message, status) { super(message); this.status = status; }
}

async function api(path, method = 'GET', body = undefined) {
  const headers = method === 'GET' ? {} : { 'X-Harness': '1' };
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  if (method !== 'GET') S.eager = Date.now() + 6000; // something is about to change: keep polling fast for a moment
  let res;
  try {
    res = await fetch(`/api${path}`, { method, headers, body: body === undefined ? undefined : JSON.stringify(body), signal: AbortSignal.timeout(20000) });
  } catch {
    S.offline = true;
    $('offline').hidden = false;
    throw new ApiError('The harness did not answer. Try again when it is back.', 0);
  }
  if (S.offline) {
    S.offline = false;
    $('offline').hidden = true;
    S.at = {}; // the server may have restarted: read status and bots again
  }
  const data = await res.json().catch(() => null);
  if (!res.ok) {
    const d = data?.detail;
    const text = Array.isArray(d) ? d.map((x) => `${(x.loc || []).slice(1).join('.')}: ${x.msg}`).join('. ') : d;
    throw new ApiError(typeof text === 'string' && text ? text : `The harness answered with error ${res.status}.`, res.status);
  }
  return data;
}

const botPath = (rest = '') => `/bots/${encodeURIComponent(S.id)}${rest}`;

// ---------- state ----------
const STATUS = {
  scoping: ['Waiting for your answer', 'wait'],
  awaiting_confirm: ['Plan ready to confirm', 'wait'],
  awaiting_access: ['Needs access', 'wait'],
  building: ['Writing scripts', 'run'],
  verifying: ['Checking scripts', 'run'],
  training: ['Teaching Laya', 'run'],
  ready: ['Ready', 'ok'],
  failed: ['Setup failed', 'bad'],
};
const SETUP_RUNNING = ['building', 'verifying', 'training'];
const wide = matchMedia('(min-width: 1100px)');

const S = {
  at: {}, eager: 0, offline: false, status: null, bots: null,
  id: null, bot: null, gone: false, problem: '', busy: false,
  seq: 0, messages: [], pending: [], plan: null, liveError: '', drafts: new Map(),
  panel: wide.matches, tab: 'actions', keys: {},
  log: { kind: '', run: '', all: false, limit: 200, events: null, open: new Set(), error: '' },
};

const keysFile = () => S.status?.keys_file || 'private/keys.env';
const working = () => S.busy || SETUP_RUNNING.includes(S.bot?.status);

/** True when `value` differs from the last time this part was drawn. */
function changed(part, value) {
  const key = JSON.stringify(value) ?? '';
  if (S.keys[part] === key) return false;
  S.keys[part] = key;
  return true;
}

// ---------- polling ----------
let timer = 0;
let ticking = false;
let tickAgain = false;

async function tick() {
  clearTimeout(timer);
  if (document.hidden) return;
  if (ticking) { tickAgain = true; return; }
  ticking = true;
  const now = Date.now();
  const due = (part, every) => now - (S.at[part] || 0) >= every && (S.at[part] = now);
  const jobs = [];
  if (due('status', S.status?.laya?.loaded ? 15000 : 4000)) jobs.push(loadStatus());
  if (due('bots', 4000)) jobs.push(loadBots());
  if (S.id && !S.gone) jobs.push(loadMessages(S.id));
  if (S.bot && S.panel && S.tab === 'log' && due('log', working() ? 1500 : 4000)) jobs.push(loadLog());
  await Promise.allSettled(jobs);
  ticking = false;
  if (tickAgain) { tickAgain = false; tick(); return; }
  if (!document.hidden) timer = setTimeout(tick, S.offline ? 2000 : working() || Date.now() < S.eager ? 1000 : 4000);
}

async function loadStatus() {
  S.status = await api('/status');
  drawStatus();
}

async function loadBots() {
  S.bots = (await api('/bots')).bots;
  drawBots();
  drawMain();
}

async function loadBot(id) {
  const bot = await api(`/bots/${encodeURIComponent(id)}`);
  if (id === S.id) S.bot = bot;
}

async function loadMessages(id) {
  try {
    const first = !S.bot;
    const r = await api(`/bots/${encodeURIComponent(id)}/messages?after=${S.seq}`);
    if (id !== S.id) return;
    const fresh = r.messages.filter((m) => m.seq > S.seq);
    const waiting = r.status.startsWith('awaiting_'); // keys may have been filled in meanwhile
    if (first || r.status !== S.bot.status || waiting || fresh.some((m) => m.kind === 'plan')) await loadBot(id);
    if (id !== S.id) return;
    if (fresh.length) S.seq = fresh[fresh.length - 1].seq;
    Object.assign(S.bot, { status: r.status, status_detail: r.status_detail });
    S.busy = r.busy;
    Object.assign(S.bots?.find((b) => b.id === id) || {}, { status: r.status, busy: r.busy }); // the list agrees with the chat
    drawBots();
    if (S.problem) { S.problem = ''; show($('composer-error'), ''); }
    drawMain();
    drawChat(fresh, first);
    drawPanel();
  } catch (e) {
    if (id !== S.id) return;
    if (!(e instanceof ApiError)) console.error(e);
    if (e.status === 404) S.gone = true;
    else if (e.status !== 0) { S.problem = e.message; if (S.bot) show($('composer-error'), e.message); }
    drawMain();
  }
}

document.addEventListener('visibilitychange', () => (document.hidden ? clearTimeout(timer) : tick()));

// ---------- choosing a bot ----------
function openBot(id) {
  if (location.hash.slice(1) === id) selectBot();
  else location.hash = id; // hashchange calls selectBot
}

function selectBot() {
  const id = location.hash.slice(1) || null;
  document.body.classList.toggle('show-bots', !id);
  if (id === S.id) return;
  if (S.id) S.drafts.set(S.id, $('composer-text').value);
  Object.assign(S, { id, bot: null, gone: false, problem: '', busy: false, seq: 0, messages: [], pending: [], plan: null, liveError: '', keys: {} });
  Object.assign(S.log, { run: '', limit: 200, events: null, open: new Set(), error: '' });
  for (const p of document.querySelectorAll('.pending')) p.remove();
  for (const part of ['log', 'live', 'pane']) $(part).replaceChildren();
  $('jump').hidden = true;
  $('composer-text').value = S.drafts.get(id) || '';
  show($('composer-error'), '');
  drawBots();
  drawMain();
  tick();
}

// ---------- left column ----------
function statusLine(status, busy) {
  let [text, tone] = STATUS[status] || [status, 'wait'];
  if (busy && !SETUP_RUNNING.includes(status)) {
    tone = 'run';
    text = { scoping: 'Working out the task', ready: 'Working', awaiting_confirm: 'Changing the plan' }[status] || text;
  }
  return h('span', { class: `state ${tone}` }, text);
}

function drawBots() {
  if (!changed('bots', [S.bots?.map((b) => [b.id, b.name, b.status, b.busy]), S.id])) return;
  swap($('bot-list'), !S.bots ? h('li', { class: 'hint' }, 'Loading.')
    : !S.bots.length ? h('li', { class: 'hint' }, 'No bots yet.')
      : S.bots.map((b) => h('li', {}, h('button', {
        type: 'button', id: `pick-${b.id}`, class: 'pick', 'aria-current': b.id === S.id ? 'true' : null, onclick: () => openBot(b.id),
      }, h('span', { class: 'name' }, b.name), statusLine(b.status, b.busy)))));
}

function drawStatus() {
  if (!changed('status', S.status)) return;
  const { llm = {}, laya = {} } = S.status;
  const row = (name, tone, text, extra) => [h('dt', {}, name), h('dd', {}, h('span', { class: `state ${tone}` }, text), extra && h('span', { class: 'hint' }, extra))];
  const llmBad = !llm.key_present || llm.ok === false;
  swap($('status'), h('h2', {}, 'Status'), h('dl', {},
    row('LLM', llmBad ? 'bad' : 'ok', !llm.key_present ? 'Key missing' : llm.ok === false ? 'Key present, not working' : 'Key present',
      [llm.model, llmBad && llm.detail].filter(Boolean).join('. ')),
    row('Laya', laya.ok === false ? 'bad' : laya.loaded ? 'ok' : 'wait', laya.ok === false ? 'Not working' : laya.loaded ? 'Loaded' : 'Not loaded yet',
      laya.loaded ? laya.device && `On ${laya.device}` : laya.detail)),
  h('h3', {}, 'Keys file'), h('p', { class: 'path' }, keysFile()), copyButton(keysFile()));
}

// ---------- header and which part is visible ----------
function drawMain() {
  const has = Boolean(S.id && !S.gone && S.bot);
  $('chat').hidden = !has;
  $('panel').hidden = !has || !S.panel;
  $('toggle-panel').hidden = !has;
  $('toggle-panel').setAttribute('aria-expanded', String(S.panel));
  $('toggle-panel').textContent = !S.panel ? 'Details' : wide.matches ? 'Hide details' : 'Back to chat';
  document.body.classList.toggle('show-panel', has && S.panel);
  $('empty').hidden = has;
  if (changed('empty', [has, S.id, S.gone, S.problem, S.bots?.length ?? null])) {
    const newBot = h('button', { type: 'button', id: 'empty-new', class: 'primary', onclick: openCreate }, 'New bot');
    swap($('empty'), S.gone ? [h('p', {}, 'This bot does not exist any more. It may have been moved to the trash.'), newBot]
      : S.problem ? h('p', { class: 'error-text' }, S.problem)
        : S.id || !S.bots ? h('p', { class: 'hint' }, 'Loading.')
          : S.bots.length ? h('p', {}, 'Choose a bot from the list, or make a new one.')
            : [h('p', {}, 'There are no bots yet. Make one and say what it should do. It asks for what it needs in the chat.'), newBot]);
  }
  document.title = has ? `${S.bot.name} - Bot harness` : 'Bot harness';
  if (changed('header', has ? [S.bot.name, S.bot.status, S.bot.status_detail, S.busy] : null)) {
    $('bot-name').textContent = has ? S.bot.name : 'Bot harness';
    $('bot-status').replaceChildren(...(has ? [statusLine(S.bot.status, S.busy), ' ', h('span', { class: 'hint' }, S.bot.status_detail)] : []));
  }
}

function setPanel(open) {
  S.panel = open;
  S.at.log = 0;
  drawMain();
  drawPanel();
  tick();
}

// ---------- chat ----------
function nearEnd() {
  const s = $('scroller');
  return s.scrollHeight - s.scrollTop - s.clientHeight < 60;
}
function toEnd() {
  $('scroller').scrollTop = $('scroller').scrollHeight;
  $('jump').hidden = true;
}

function drawChat(fresh, first) {
  const follow = first || nearEnd();
  if (first) growComposer();
  if (first && S.bot.purpose && !fresh.some((m) => m.role === 'user' && m.text.trim() === S.bot.purpose.trim())) {
    $('log').append(h('div', { class: 'intro' }, h('h2', {}, 'What it should do'), h('p', { class: 'plain' }, S.bot.purpose)));
  }
  for (const m of fresh) addMessage(m, first);
  S.messages.push(...fresh);
  const card = drawPlanState();
  drawLive();
  drawComposer();
  if (follow && card) $('scroller').scrollTop = card.offsetTop - 12; // a new plan is read from its top
  else if (follow) toEnd();
  else if (fresh.length) $('jump').hidden = false;
}

function dropPending(p) {
  p.el.remove();
  S.pending = S.pending.filter((x) => x !== p);
}

const stamp = (m) => h('time', { datetime: m.ts }, clock(m.ts));

function addMessage(m, history) {
  const log = $('log');
  if (m.role === 'user') {
    const p = S.pending.find((x) => x.seq === m.seq || x.text === m.text.trim());
    if (p) dropPending(p);
    log.append(h('div', { class: 'msg user' }, h('span', { class: 'visually-hidden' }, 'You: '), h('p', { class: 'plain' }, m.text), stamp(m)));
    return;
  }
  if (m.kind === 'progress') {
    const mark = m.data.ok === true ? 'done' : m.data.ok === false ? 'failed' : '';
    let group = log.lastElementChild;
    if (!group?.classList.contains('progress')) {
      group = h('details', { class: 'progress', open: true }, h('summary'), h('ol'));
      log.append(group);
    }
    const [title, list] = group.children;
    list.append(h('li', {}, stamp(m), h('span', {}, m.text, mark && h('span', { class: `mark ${mark}` }, mark === 'done' ? 'Done' : 'Failed'))));
    title.textContent = `Setup log, ${plural(list.childElementCount, 'line')}`;
    return;
  }
  if (history && log.lastElementChild?.classList.contains('progress')) log.lastElementChild.open = false; // old setup logs start closed
  if (m.kind === 'plan') {
    if (S.plan) S.plan.replaced = true;
    const slot = h('div', { class: 'msg bot' });
    log.append(slot);
    S.plan = { slot, message: m, previous: S.plan, isNew: true };
    return;
  }
  const more = m.data.detail || m.data.traceback;
  log.append(h('div', { class: `msg bot ${m.kind === 'error' ? 'error' : ''}` },
    h('span', { class: 'visually-hidden' }, m.kind === 'error' ? 'Problem: ' : 'Bot: '),
    m.data.trigger === 'schedule' && h('p', { class: 'by' }, 'Scheduled run'),
    // the card at the end of the chat says how to fill these in, so the chat only keeps what was asked
    h('div', { class: 'text' }, m.data.missing ? h('p', {}, 'Access is missing: ', m.data.missing.map((x, i) => [i > 0 && ', ', h('code', {}, x)])) : markdown(m.text)),
    more && h('details', { class: 'more' }, h('summary', {}, 'Technical detail'), h('pre', { tabindex: '0' }, typeof more === 'string' ? more : JSON.stringify(more, null, 2))),
    handledLine(m.data), stamp(m)));
}

// Laya reads "The user wants to see ..."; a person reads "See ...".
const spoken = (text) => {
  const t = text.replace(/^the user (wants to|wants|asks to|asks for|would like to)\s+/i, '');
  return t.charAt(0).toUpperCase() + t.slice(1);
};

// ---------- how an answer was handled ----------
const option = (label) => (label === 'llm_answer' ? 'no script' : h('code', {}, label));

function handledLine(d) {
  const { route, llm } = d;
  const scripts = d.scripts || [];
  if (!route && !scripts.length && !llm) return null;
  const final = d.final || d.action || route?.label;
  const by = d.decided_by || (route?.route === 'review' ? 'llm' : 'laya');
  const steps = [];
  const facts = [];
  const step = (who, name, ...what) => steps.push(h('span', { class: `who ${who}` }, h('b', {}, name), what.length > 0 && ' ', what));
  const fact = (name, ...what) => facts.push(h('dt', {}, name), h('dd', {}, what));

  if (route) {
    const failed = route.source === 'rule' && route.route === 'review'; // the engine's stand-in when Laya could not run
    const how = `${percent(route.confidence)}, ${ms(route.ms)}`;
    if (by === 'question') step('plainly', 'Your answer to its question', 'continued ', option(final));
    else if (failed) step('laya', 'Laya', 'did not run');
    else if (route.route === 'auto') step('laya', 'Laya', 'chose ', option(route.label), `, ${how}`);
    else step('laya', 'Laya', `not sure, ${how}`);
    if (by === 'llm') {
      const agreed = route.route === 'auto' && final === route.label;
      step('llm', 'LLM', agreed ? 'agreed' : route.route === 'auto' ? 'changed it to ' : 'decided: ', !agreed && option(final));
    }
    if (by === 'fallback') step('plainly', 'LLM not reachable, so no script ran');

    fact('Laya', failed ? 'Did not run. The log has the reason.' : [option(route.label), ` with ${percent(route.confidence)} confidence in ${ms(route.ms)}`]);
    fact('Decision', {
      laya: 'Automatic, no LLM used to decide',
      llm: [d.corrected && route.route === 'auto' && !d.checked ? 'Laya chose no script, but the LLM saw that this message needs one: ' : d.checked ? 'This action changes something, so the LLM checked Laya\'s choice: ' : 'Laya was not sure enough, so the LLM decided: ', option(final)],
      fallback: d.checked ? 'This action changes something, and the LLM could not be reached to check the choice, so no script ran' : 'Laya was not sure enough and the LLM could not be reached, so no script ran',
      question: ['This message answered the bot\'s question, so it went on with ', option(final)],
    }[by] || by);
    const chances = Object.entries(route.probabilities || {}).sort((a, b) => b[1] - a[1]).slice(0, 5);
    if (chances.length > 1) {
      fact('Options', h('ul', { class: 'chances' }, chances.map(([label, p]) => {
        const bar = h('span', { class: 'bar' });
        bar.style.width = `${Math.max(1, p * 100)}%`;
        return h('li', {}, h('span', {}, option(label)), h('span', { class: 'track' }, bar), h('span', { class: 'num' }, percent(p)));
      })));
    }
  } else {
    const text = { button: 'You pressed Run', schedule: 'Started by the schedule' }[d.trigger] || 'Fixed rule, no model used';
    step('plainly', text);
    fact('Decision', text);
  }
  if (scripts.length) {
    const bad = scripts.some((s) => s.ok === false);
    step('script', scripts.length > 1 ? 'Scripts' : 'Script', scripts.map((s, i) => [i > 0 && ', ', h('code', {}, s.file)]), bad && h('span', { class: 'bad-text' }, ' failed'));
    fact('Scripts', h('ul', {}, scripts.map((s) => h('li', {}, h('code', {}, s.file), isNum(s.ms) && `, ${ms(s.ms)}`, s.ok === false && ', failed'))));
  }
  if (isNum(llm?.calls)) {
    const known = isNum(llm.prompt_tokens) || isNum(llm.completion_tokens);
    const [sent, got] = [llm.prompt_tokens || 0, llm.completion_tokens || 0];
    if (llm.calls) step('llm', 'LLM', plural(llm.calls, 'call'), known && `, ${plural(sent + got, 'token')}`);
    else if (!['llm', 'fallback'].includes(by)) step('plainly', 'No LLM used');
    fact('LLM', llm.calls ? [plural(llm.calls, 'call'), known && `, ${plural(sent, 'token')} in and ${plural(got, 'token')} out`, isNum(llm.ms) && `, ${ms(llm.ms)}`] : 'Not used');
  }
  if (isNum(d.ms)) fact('Total time', ms(d.ms));
  return h('details', { class: 'handled' },
    h('summary', {}, h('span', { class: 'visually-hidden' }, 'How this was handled: '), steps),
    h('dl', {}, facts),
    d.run_id && h('button', { type: 'button', class: 'small', onclick: () => showRun(d.run_id) }, 'Show this run in the log'));
}

function showRun(runId) {
  Object.assign(S.log, { run: runId, kind: '', all: false, events: null });
  S.tab = 'log';
  setPanel(true);
}

// ---------- the plan card ----------
/** Draw each plan as live, closed or replaced. Returns the newest card when it has just become live. */
function drawPlanState() {
  let arrived = null;
  for (let p = S.plan; p; p = p.previous) {
    const mode = p.replaced ? 'replaced' : S.bot.status === 'awaiting_confirm' ? 'live' : 'closed';
    if (p.mode !== mode) {
      // what the user confirmed may differ from what was proposed, and the bot holds the confirmed plan
      p.card = planCard(mode === 'closed' && S.bot.plan ? S.bot.plan : p.message.data.plan, p.message, mode);
      p.slot.replaceChildren(p.card.el, stamp(p.message));
      if (mode === 'live' && p.isNew) arrived = p.slot;
      Object.assign(p, { mode, isNew: false });
    }
    if (mode === 'live') p.card.update();
  }
  return arrived;
}

function planCard(plan, message, mode) {
  const live = mode === 'live';
  const secrets = plan.needs.filter((n) => n.kind === 'secret');
  const fields = plan.needs.filter((n) => n.kind !== 'secret').map((n) => needField(n, `need-${message.seq}-${n.key}`));
  const times = plan.schedules.map((s, i) => scheduleRow(s, plan, `time-${message.seq}-${i}`));
  const access = h('ul', { class: 'rows' });
  const later = h('p', { class: 'hint' }, 'You can confirm now and fill in the missing lines afterwards.');
  const error = h('p', { class: 'error-text', role: 'alert', hidden: true });
  const confirm = h('button', { type: 'submit', class: 'primary' }, 'Confirm and build');
  const part = (title, ...kids) => h('section', {}, h('h3', {}, title), kids);
  let drawn = '';

  function update() {
    const have = S.bot.secrets || message.data.secrets || {};
    confirm.disabled = S.busy;
    later.hidden = !live || secrets.every((n) => have[n.key]);
    const key = JSON.stringify([have, keysFile()]);
    if (key !== drawn) access.replaceChildren(...secrets.map((n) => secretRow(n, have[n.key])));
    drawn = key;
  }

  async function submit(event) {
    event.preventDefault();
    show(error, '');
    try {
      const values = {};
      for (const f of fields) if (f.read) values[f.key] = f.read();
      const schedules = times.map((t) => t.read());
      confirm.disabled = true;
      await api(botPath('/confirm'), 'POST', { values, schedules });
      S.busy = true;
    } catch (e) {
      show(error, e.message);
      e.field?.focus();
    }
    update();
    tick();
  }

  const body = h('fieldset', { class: 'plan-body', disabled: !live },
    h('legend', { class: 'visually-hidden' }, 'Plan'),
    h('p', { class: 'summary' }, plan.summary),
    part('What it can do', h('ul', { class: 'rows' }, plan.actions.map((a) => h('li', {}, h('p', {}, spoken(a.description), ' ', h('code', {}, a.name)), stepList(a))))),
    (secrets.length > 0 || plan.hosts.length > 0) && part('Access it needs', access, later,
      plan.hosts.length > 0 && h('p', {}, 'Websites its scripts may contact: ', plan.hosts.map((x, i) => [i > 0 && ', ', h('code', {}, x)]))),
    fields.length > 0 && part('Settings and folders', fields.map((f) => f.el)),
    times.length > 0 && part('Timings', times.map((t) => t.el)),
    plan.assumptions.length > 0 && part('Assumptions', h('ul', {}, plan.assumptions.map((x) => h('li', {}, x)))),
    live && h('div', { class: 'confirm' }, error, confirm, h('p', { class: 'hint' }, 'To change anything else, write it in the chat. You get a new plan to confirm.')));

  update();
  const title = { live: 'Plan, waiting for you', closed: ['scoping', 'failed'].includes(S.bot.status) ? 'Plan' : 'Plan, confirmed', replaced: 'Earlier plan, replaced by a newer one' }[mode];
  return { update, el: h('form', { class: `plan ${mode}`, novalidate: '', onsubmit: submit },
    h('details', { open: live }, h('summary', {}, title), body)) };
}

function stepList(action) {
  return h('ol', { class: 'steps' }, action.steps.map((s) => {
    const script = s.kind === 'script';
    const writes = Object.keys(s.output_fields || {}).join(', ');
    return h('li', {},
      h('span', { class: `tag ${script ? 'script' : 'llm'}` }, script ? 'Script' : 'LLM'),
      script && effectTag(s), ' ', script ? s.purpose : s.instructions, ' ',
      h('span', { class: 'hint' }, script ? [h('code', {}, s.file), s.only_ok && ', only items the LLM marked OK'] : writes && `Writes: ${writes}`));
  }));
}

const effectTag = (step) => h('span', { class: `tag ${step.effect}` }, step.effect === 'write' ? 'Changes something' : 'Reads');

function secretRow(need, present) {
  return h('li', {}, h('p', {}, h('strong', {}, need.label), ' ',
    h('span', { class: `state ${present ? 'ok' : need.required ? 'bad' : 'wait'}` }, present ? 'Present' : need.required ? 'Missing' : 'Missing, optional')),
  h('p', { class: 'hint' }, need.why),
  h('p', { class: 'hint' }, 'Line ', h('code', {}, `${need.key}=`), ' in ', h('span', { class: 'path' }, keysFile())));
}

function fieldError(message, field) {
  field.setAttribute('aria-invalid', 'true');
  field.addEventListener('input', () => field.removeAttribute('aria-invalid'), { once: true });
  return Object.assign(new Error(message), { field });
}

/** An editor for one setting or folder. The kind of control follows the type of the proposed value. */
function needField(need, id) {
  const v = need.value;
  const list = Array.isArray(v);
  const hint = [need.why, need.kind === 'folder' && (need.access === 'write' ? 'The bot may read and change files here.' : 'The bot may only read files here.'), list && 'One per line.'].filter(Boolean).join(' ');
  const about = { id, 'aria-describedby': `${id}-why` };
  const why = h('p', { class: 'hint', id: `${id}-why` }, hint);
  const label = h('label', { for: id }, need.label, !need.required && ' (optional)');
  if (typeof v === 'boolean') {
    const box = h('input', { ...about, type: 'checkbox', checked: v });
    return { key: need.key, read: () => box.checked, el: h('div', { class: 'field check' }, box, label, why) };
  }
  if (v && typeof v === 'object' && !list) { // not editable here, so it is left out of the values sent
    return { key: need.key, el: h('div', { class: 'field' }, h('strong', {}, need.label), why, h('pre', { tabindex: '0' }, JSON.stringify(v, null, 2))) };
  }
  const long = list || (typeof v === 'string' && (v.length > 80 || v.includes('\n')));
  const input = long ? h('textarea', { ...about, rows: '3', value: list ? v.join('\n') : v })
    : h('input', { ...about, type: isNum(v) ? 'number' : 'text', step: isNum(v) ? 'any' : null, spellcheck: 'false', autocomplete: 'off', value: v });
  const read = () => {
    const text = input.value.trim();
    if (input.validity.badInput) throw fieldError(`"${need.label}" must be a number.`, input);
    if (!text && need.required) throw fieldError(`Fill in "${need.label}" first.`, input);
    if (list) return text.split('\n').map((x) => x.trim()).filter(Boolean);
    return !text ? null : isNum(v) ? Number(text) : text;
  };
  return { key: need.key, read, el: h('div', { class: 'field' }, label, why, input) };
}

/** An editor for one schedule. onToggle and onEdit are used by the Schedules tab only. */
function scheduleRow(s, plan, id, { onToggle, onEdit } = {}) {
  const what = spoken(plan.actions.find((a) => a.name === s.action)?.description || s.action);
  const on = h('input', { type: 'checkbox', role: 'switch', id: `${id}-on`, checked: s.enabled, onchange: () => onToggle?.() });
  const mode = h('select', { id: `${id}-mode`, value: s.daily_at ? 'daily' : 'every', onchange: () => { sync(); onEdit?.(); } },
    h('option', { value: 'every' }, 'Every'), h('option', { value: 'daily' }, 'Every day at'));
  const every = h('input', { type: 'number', id: `${id}-every`, 'aria-label': 'Minutes between runs', min: '1', max: '10080', step: '1', value: s.every_minutes ?? 60, oninput: () => onEdit?.() });
  const daily = h('input', { type: 'time', id: `${id}-daily`, 'aria-label': 'Time of day', value: s.daily_at ?? '08:00', oninput: () => onEdit?.() });
  const everyBox = h('span', {}, every, ' minutes');
  const sync = () => { everyBox.hidden = mode.value !== 'every'; daily.hidden = mode.value !== 'daily'; };
  sync();
  const args = Object.entries(s.args);
  const read = () => {
    const out = { action: s.action, args: s.args, enabled: on.checked, every_minutes: null, daily_at: null };
    if (mode.value === 'daily') {
      if (!daily.value) throw fieldError('Choose a time of day.', daily);
      out.daily_at = daily.value.slice(0, 5);
    } else {
      out.every_minutes = Number(every.value);
      if (!Number.isInteger(out.every_minutes) || out.every_minutes < 1 || out.every_minutes > 10080) throw fieldError('Minutes must be a whole number from 1 to 10080 (one week).', every);
    }
    return out;
  };
  return { read, on, el: h('div', { class: 'schedule' },
    h('div', { class: 'check' }, on, h('label', { for: `${id}-on` }, what)),
    h('div', { class: 'timing' }, h('label', { class: 'visually-hidden', for: `${id}-mode` }, 'How often'), mode, everyBox, daily),
    args.length > 0 && h('p', { class: 'hint' }, `With ${args.map(([k, v]) => `${k} = ${JSON.stringify(v)}`).join(', ')}`)) };
}

// ---------- the end of the chat: what is going on, and what the user has to do ----------
function drawLive() {
  const { status, status_detail: detail, secrets = {}, plan } = S.bot;
  if (!changed('live', [status, detail, secrets, S.busy, S.seq, keysFile(), S.liveError])) return;
  const act = (path) => async (event) => {
    event.currentTarget.disabled = true;
    S.liveError = '';
    try { await api(botPath(path), 'POST'); S.busy = true; } catch (e) { S.liveError = e.message; }
    S.keys.live = '';
    if (S.bot) drawLive();
    tick();
  };
  const error = S.liveError && h('p', { class: 'error-text', role: 'alert' }, S.liveError);
  const out = [];
  if (status === 'awaiting_access') {
    const needs = (plan?.needs || []).filter((n) => n.kind === 'secret');
    const asked = S.messages.findLast((m) => m.data.missing)?.data.missing || [];
    const names = [...new Set([...needs.map((n) => n.key), ...asked])].filter((n) => !secrets[n]);
    const isOptional = (name) => needs.some((n) => n.key === name && !n.required);
    const todo = names.some((n) => !isOptional(n)); // false when the bot waits for something outside the keys file
    out.push(h('section', { class: 'card', 'aria-label': 'Access needed' },
      h('h3', {}, todo ? 'Fill in these lines' : asked.length ? 'All lines are filled in' : 'Continue when you are ready'),
      todo && [h('p', {}, 'Open this file in a text editor and put each value after the equals sign:'),
        h('p', {}, h('span', { class: 'path' }, keysFile()), ' ', copyButton(keysFile())),
        h('ul', { class: 'rows' }, names.map((name) => {
          const n = needs.find((x) => x.key === name);
          return h('li', {}, h('code', {}, `${name}=`), n && h('p', { class: 'hint' }, `${n.label}${n.required ? '' : ' (optional)'}. ${n.why}`));
        })),
        h('p', { class: 'hint' }, 'Values stay in that file. Do not paste them into the chat.')],
      error, h('button', { type: 'button', id: 'recheck', class: 'primary', disabled: S.busy, onclick: act('/recheck') }, todo ? 'I\'ve added them' : 'Continue')));
  }
  if (status === 'failed') {
    const told = S.messages.at(-1)?.text === detail; // the bot's last message says it already
    out.push(h('section', { class: 'card failed', 'aria-label': 'Setup failed' },
      h('h3', {}, 'Setup failed'), !told && h('p', { class: 'plain' }, detail || 'No reason was given. The log has the details.'),
      error, h('button', { type: 'button', id: 'retry', class: 'primary', disabled: S.busy, onclick: act('/retry') }, 'Retry')));
  }
  if (working()) out.push(h('p', { class: 'working' }, detail || 'Working.'));
  swap($('live'), out);
}

function drawComposer() {
  const { status } = S.bot;
  if (!changed('composer', status)) return;
  const blocked = SETUP_RUNNING.includes(status);
  $('composer-text').disabled = blocked;
  $('send').disabled = blocked;
  const about = { scoping: 'Say what the bot should do. ', awaiting_confirm: 'Write here to change the plan. ', awaiting_access: 'Do not paste keys here. ' }[status] || '';
  $('composer-hint').textContent = blocked ? 'Setup is running. You can write again when it is done.' : `${about}Enter sends, Shift+Enter starts a new line.`;
}

function growComposer() {
  const t = $('composer-text');
  t.style.height = '';
  if (t.value && t.scrollHeight > t.clientHeight) t.style.height = `${Math.min(t.scrollHeight + 2, 200)}px`;
}

async function send(event) {
  event?.preventDefault();
  const box = $('composer-text');
  const text = box.value.trim();
  if (!text || box.disabled) return;
  const id = S.id;
  const p = { text, el: h('div', { class: 'msg user pending' }, h('p', { class: 'plain' }, text), h('span', { class: 'hint' }, 'Sending')) };
  S.pending.push(p);
  $('live').before(p.el);
  box.value = '';
  growComposer();
  show($('composer-error'), '');
  toEnd();
  try {
    const { message } = await api(botPath('/messages'), 'POST', { text });
    if (id !== S.id) return;
    p.seq = message.seq;
    S.busy = true;
    if (p.seq <= S.seq) dropPending(p); // a poll was faster
  } catch (e) {
    if (id !== S.id) { S.drafts.set(id, text); return; }
    dropPending(p);
    if (!box.value) box.value = text; // nothing typed is lost
    growComposer();
    show($('composer-error'), `Not sent. ${e.message}`);
  }
  tick();
}

// ---------- details panel ----------
const TABS = ['actions', 'schedules', 'scripts', 'log'];
const note = (text) => h('p', { class: 'hint' }, text);

function drawPanel() {
  if (!S.panel || !S.bot || S.gone) return;
  if (changed('tab', S.tab)) {
    for (const t of TABS) {
      $(`tab-${t}`).setAttribute('aria-selected', String(t === S.tab));
      $(`tab-${t}`).tabIndex = t === S.tab ? 0 : -1;
    }
    $('pane').setAttribute('aria-labelledby', `tab-${S.tab}`);
    $('pane').replaceChildren();
    S.keys.pane = '';
  }
  ({ actions: drawActions, schedules: drawSchedules, scripts: drawScripts, log: drawLog })[S.tab]();
}

function setTab(tab) {
  S.tab = tab;
  S.at.log = 0;
  drawPanel();
  if (tab === 'log') tick();
}

function drawActions() {
  const { plan, router, status } = S.bot;
  if (changed('pane', [plan, router?.report])) {
    const report = router?.report || {};
    swap($('pane'), plan ? [h('p', { class: 'hint', id: 'run-note' }), h('ul', { class: 'rows' }, plan.actions.map(actionRow))] : note('Actions are listed here once there is a plan.'),
      isNum(report.test_accuracy) && h('details', { class: 'more' }, h('summary', {}, `Laya chose right in ${percent(report.test_accuracy)} of its tests`),
        h('pre', { tabindex: '0' }, JSON.stringify(report, null, 2))),
      h('div', { class: 'remove' }, h('button', { type: 'button', id: 'open-remove', class: 'small', onclick: openRemove }, 'Move this bot to the trash')));
  }
  const ready = status === 'ready';
  if (plan) $('run-note').textContent = !ready ? 'These can be run once the setup is done.' : S.busy ? 'The bot is working. You can run actions again when it is done.' : 'Run starts an action without asking Laya. The result appears in the chat.';
  for (const x of $('pane').querySelectorAll('form :is(input, select, button)')) x.disabled = !ready || (S.busy && x.type === 'submit');
}

function actionRow(a) {
  const inputs = a.args.map((arg) => argField(arg, `arg-${a.name}-${arg.name}`));
  const error = h('p', { class: 'error-text', role: 'alert', hidden: true });
  const run = async (event) => {
    event.preventDefault();
    show(error, '');
    try {
      const args = {};
      for (const f of inputs) { const v = f.read(); if (v !== undefined) args[f.name] = v; }
      await api(botPath(`/actions/${encodeURIComponent(a.name)}/run`), 'POST', { args });
      S.busy = true;
      drawActions();
      if (!wide.matches) setPanel(false); // the result comes up in the chat
      toEnd();
    } catch (e) { show(error, e.message); e.field?.focus(); }
    tick();
  };
  return h('li', {}, h('form', { novalidate: '', onsubmit: run },
    h('p', {}, spoken(a.description), ' ', h('code', {}, a.name)),
    h('details', { class: 'more' }, h('summary', {}, plural(a.steps.length, 'step')), stepList(a)),
    inputs.map((f) => f.el), error,
    h('button', { type: 'submit', 'aria-label': `Run ${a.name}` }, 'Run')));
}

function argField(arg, id) {
  const about = { id, 'aria-describedby': `${id}-why` };
  const why = h('p', { class: 'hint', id: `${id}-why` }, arg.description);
  const label = h('label', { for: id }, arg.name, !arg.required && ' (optional)');
  if (arg.type === 'boolean') {
    const box = h('input', { ...about, type: 'checkbox', checked: arg.default === true });
    return { name: arg.name, read: () => box.checked, el: h('div', { class: 'field check' }, box, label, why) };
  }
  const number = arg.type === 'integer' || arg.type === 'number';
  const input = arg.enum ? h('select', { ...about, value: arg.default ?? '' }, h('option', { value: '' }, 'Not set'), arg.enum.map((x) => h('option', { value: x }, x)))
    : h('input', { ...about, type: number ? 'number' : arg.type === 'date' ? 'date' : 'text', step: arg.type === 'number' ? 'any' : null, autocomplete: 'off', value: arg.default });
  const read = () => {
    if (input.validity.badInput) throw fieldError(`"${arg.name}" is not valid.`, input);
    const text = input.value.trim();
    if (!text && arg.required) throw fieldError(`Fill in "${arg.name}" first.`, input);
    if (!text) return undefined;
    if (arg.type === 'integer' && !Number.isInteger(Number(text))) throw fieldError(`"${arg.name}" must be a whole number.`, input);
    return number ? Number(text) : text;
  };
  return { name: arg.name, read, el: h('div', { class: 'field' }, label, why, input) };
}

function drawSchedules() {
  const { plan, status } = S.bot;
  const ready = status === 'ready';
  if (!changed('pane', [plan?.schedules, ready])) return;
  if (!plan?.schedules.length) {
    swap($('pane'), note(plan ? 'This bot has no schedules. It runs when you write to it or press Run.' : 'Schedules are listed here once there is a plan.'));
    return;
  }
  const error = h('p', { class: 'error-text', role: 'alert', hidden: true });
  const saveButton = h('button', { type: 'submit', class: 'primary', hidden: true }, 'Save timings');
  const save = async () => {
    show(error, '');
    try {
      const bot = await api(botPath('/schedules'), 'POST', { schedules: rows.map((r) => r.read()) });
      if (bot.id !== S.id) return;
      S.bot = { ...S.bot, ...bot };
      S.keys.pane = '';
      drawPanel();
      if ($('schedule-note')) $('schedule-note').textContent = 'Saved.';
      return;
    } catch (e) { show(error, e.message); e.field?.focus(); throw e; }
  };
  const rows = plan.schedules.map((s, i) => {
    const row = scheduleRow(s, plan, `schedule-${i}`, {
      onEdit: () => { saveButton.hidden = false; },
      onToggle: () => save().catch(() => { row.on.checked = !row.on.checked; }),
    });
    return row;
  });
  swap($('pane'), h('form', { novalidate: '', onsubmit: (e) => { e.preventDefault(); save().catch(() => {}); } },
    h('p', { class: 'hint', id: 'schedule-note', role: 'status' }, ready ? 'Turning a schedule on or off takes effect at once.' : 'Schedules start once the setup is done.'),
    h('fieldset', { disabled: !ready }, h('legend', { class: 'visually-hidden' }, 'Schedules'), rows.map((r) => r.el)), error, saveButton));
}

async function drawScripts() {
  const { plan, updated_at: at, status } = S.bot;
  if (!changed('pane', [status, at])) return;
  const id = S.id;
  let files = {};
  let error = '';
  try { ({ files } = await api(botPath('/scripts'))); } catch (e) { error = e.message; }
  if (id !== S.id || S.tab !== 'scripts') return;
  if (error) { S.keys.pane = ''; swap($('pane'), h('p', { class: 'error-text' }, error)); return; }
  const names = Object.keys(files).sort();
  const wasOpen = new Set([...$('pane').querySelectorAll('details[open]')].map((d) => d.id));
  const steps = new Map((plan?.actions || []).flatMap((a) => a.steps).filter((s) => s.kind === 'script').map((s) => [s.file, s]));
  swap($('pane'), !names.length ? note('No scripts yet. They are written after you confirm the plan.') : [
    note('The files this bot runs. They can only be read here.'),
    names.map((name) => h('details', { class: 'file', id: `file-${name}`, open: names.length === 1 || wasOpen.has(`file-${name}`) },
      h('summary', {}, h('code', {}, name), ' ', steps.has(name) && effectTag(steps.get(name))),
      steps.has(name) && note(steps.get(name).purpose),
      h('pre', { tabindex: '0', 'aria-label': `Source of ${name}` }, h('code', {}, files[name]))))]);
}

// ---------- log tab ----------
const KINDS = { '': 'Everything', laya: 'Laya decisions', llm: 'LLM calls', script: 'Scripts', run: 'Runs', route: 'Final choices', setup: 'Setup', schedule: 'Schedules', http: 'Requests from this page', error: 'Errors' };

async function loadLog() {
  const L = S.log;
  const asked = () => JSON.stringify([S.id, L.run, L.kind, L.all]);
  const before = asked();
  const q = new URLSearchParams({ limit: L.limit });
  if (!L.all) q.set('bot_id', S.id);
  if (L.kind) q.set('kind', L.kind);
  if (L.run) q.set('run_id', L.run);
  let { events } = L;
  let error = '';
  try { ({ events } = await api(`/logs?${q}`)); } catch (e) { error = e.message; }
  if (asked() !== before) return; // the user chose something else meanwhile
  Object.assign(L, { events, error });
  if (S.tab === 'log') drawPanel();
}

function drawLog() {
  const L = S.log;
  const reload = (patch) => { Object.assign(L, patch, { events: null }); drawLog(); S.at.log = 0; tick(); };
  if (changed('pane', ['log', L.run, L.kind, L.all])) {
    swap($('pane'), h('div', { class: 'log-tools' },
      h('label', { for: 'log-kind' }, 'Show'),
      h('select', { id: 'log-kind', value: L.kind, onchange: (e) => reload({ kind: e.target.value }) }, Object.entries(KINDS).map(([k, v]) => h('option', { value: k }, v))),
      h('span', { class: 'check' }, h('input', { type: 'checkbox', id: 'log-all', checked: L.all, onchange: (e) => reload({ all: e.target.checked }) }), h('label', { for: 'log-all' }, 'All bots')),
      L.run && h('p', {}, 'Only run ', h('code', {}, L.run), ' ', h('button', { type: 'button', class: 'small', onclick: () => reload({ run: '' }) }, 'Show all runs'))),
    h('div', { id: 'events' }));
    S.keys.events = '';
  }
  const { events } = L;
  if (!changed('events', [events?.length, events?.[0]?.id, events?.at(-1)?.id, L.error])) return;
  const pane = $('pane');
  const fromEnd = pane.scrollHeight - pane.scrollTop;
  swap($('events'), L.error && h('p', { class: 'error-text' }, L.error),
    !events ? !L.error && note('Loading.') : !events.length ? note('Nothing has been logged here yet.') : groupByRun(events).map((g) => (g.run ? runGroup(g) : eventRow(g.events[0]))),
    events?.length >= L.limit && L.limit < 1000 && h('button', { type: 'button', id: 'log-more', onclick: () => { L.limit += 200; S.at.log = 0; tick(); } }, 'Show older events'));
  if (pane.scrollTop > 0) pane.scrollTop = pane.scrollHeight - fromEnd; // new events arrive on top: stay where the reader is
}

function groupByRun(events) {
  const runs = new Map();
  const out = [];
  for (const e of events) {
    if (e.run_id && runs.has(e.run_id)) { runs.get(e.run_id).events.push(e); continue; }
    const g = { run: e.run_id, events: [e] };
    if (e.run_id) runs.set(e.run_id, g);
    out.push(g);
  }
  return out;
}

/** A <details> that stays open when the list is drawn again, and builds its content only when opened. */
function fold(key, cls, summary, content) {
  const el = h('details', { class: cls }, h('summary', { id: `fold-${key}` }, summary));
  const fill = () => { if (el.open && el.childElementCount === 1) el.append(...[content()].flat()); };
  el.addEventListener('toggle', () => { S.log.open[el.open ? 'add' : 'delete'](key); fill(); });
  if (S.log.open.has(key)) { el.open = true; fill(); }
  return el;
}

function runGroup(g) {
  const all = Object.assign({}, ...g.events.map((e) => e.data)); // events are newest first, so the start of the run wins
  const end = g.events.find((e) => e.kind === 'run.end')?.data;
  const calls = g.events.filter((e) => e.kind === 'llm.call').length;
  if (S.log.run) S.log.open.add(g.run);
  return fold(g.run, 'run-group', [
    h('time', {}, clock(g.events[0].ts, true)), h('strong', {}, all.action || 'Answer without a script'),
    end && h('span', { class: `state ${end.ok === false ? 'bad' : 'ok'}` }, end.ok === false ? 'Failed' : 'Done'),
    h('span', { class: 'hint' }, [plural(g.events.length, 'event'), calls && plural(calls, 'LLM call'), isNum(end?.ms) && ms(end.ms)].filter(Boolean).join(', '))],
  () => g.events.map(eventRow));
}

function eventRow(e) {
  const d = e.data || {};
  const error = typeof d.error === 'string' ? d.error : '';
  const text = [d.action, d.step, d.file, d.purpose, d.method, d.path, d.label, isNum(d.confidence) && percent(d.confidence), d.route, isNum(d.tokens_in) && plural(d.tokens_in + (d.tokens_out || 0), 'token'),
    isNum(d.ms) && ms(d.ms), error || d.reason || d.detail || d.where]
    .filter((x) => typeof x === 'string' && x).join(', ').slice(0, 300);
  return fold(e.id, 'event', [h('time', {}, clock(e.ts, true)), h('code', { class: `kind ${e.kind.split('.')[0]}` }, e.kind),
    h('span', { class: error || d.ok === false ? 'bad-text' : 'hint' }, text)],
  () => h('pre', { tabindex: '0' }, JSON.stringify(e, null, 2)));
}

// ---------- dialogs ----------
const IDEAS = [
  ['Draft mail replies', 'Every 15 minutes, look at my unread Gmail and write a draft reply to the mails that need one. Never send anything.'],
  ['Watch a news feed', 'Each morning at 8, read the Hacker News RSS feed and tell me the five stories about AI that matter most.'],
  ['Summarise a folder', 'When I ask, read the text files in a folder I choose and summarise what is new since last time.'],
];

function openCreate() {
  show($('create-error'), '');
  $('create').showModal();
  $('create-name').focus();
}

async function create(event) {
  event.preventDefault();
  show($('create-error'), '');
  $('create-submit').disabled = true;
  try {
    const bot = await api('/bots', 'POST', { name: $('create-name').value.trim(), purpose: $('create-purpose').value.trim() });
    $('create').close();
    $('create-form').reset();
    S.at.bots = 0;
    openBot(bot.id);
  } catch (e) { show($('create-error'), e.message); }
  $('create-submit').disabled = false;
}

function openRemove() {
  $('remove-text').textContent = `"${S.bot.name}" stops working and its schedules stop. Its folder is moved to data/trash, not deleted.`;
  show($('remove-error'), '');
  $('remove').showModal();
}

async function remove(event) {
  event.preventDefault();
  $('remove-submit').disabled = true;
  try {
    await api(botPath(), 'DELETE');
    $('remove').close();
    S.at.bots = 0;
    location.hash = '';
  } catch (e) { show($('remove-error'), e.message); }
  $('remove-submit').disabled = false;
}

// ---------- wiring ----------
$('new-bot').addEventListener('click', openCreate);
$('create-cancel').addEventListener('click', () => $('create').close());
$('create-form').addEventListener('submit', create);
$('ideas').append(...IDEAS.map(([label, text]) => h('button', { type: 'button', class: 'small', onclick: () => { $('create-purpose').value = text; $('create-purpose').focus(); } }, label)));
$('remove-cancel').addEventListener('click', () => $('remove').close());
$('remove-form').addEventListener('submit', remove);
$('open-bots').addEventListener('click', () => document.body.classList.add('show-bots'));
$('toggle-panel').addEventListener('click', () => setPanel(!S.panel));
wide.addEventListener('change', drawMain);
for (const t of TABS) $(`tab-${t}`).addEventListener('click', () => setTab(t));
$('tabs').addEventListener('keydown', (e) => {
  const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
  if (!step) return;
  e.preventDefault();
  setTab(TABS[(TABS.indexOf(S.tab) + step + TABS.length) % TABS.length]);
  $(`tab-${S.tab}`).focus();
});
$('composer').addEventListener('submit', send);
$('composer-text').addEventListener('input', growComposer);
$('composer-text').addEventListener('keydown', (e) => {
  if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) { e.preventDefault(); send(); }
});
$('scroller').addEventListener('scroll', () => { if (nearEnd()) $('jump').hidden = true; }, { passive: true });
$('jump').addEventListener('click', toEnd);
window.addEventListener('hashchange', selectBot);

selectBot();
drawBots();
drawMain();
tick();
