//! What the LLM reads about scripts. Everything here must stay true to prelude.js, web.rs and check.rs: the tests run
//! the examples.

pub const READ_EXAMPLE: &str = r#"// fetch_new_issues.js, effect="read": the issues opened since the last run
function run(ctx, args, data) {
  const seen = new Set(ctx.state.get("fetch_new_issues_seen", []));
  const r = ctx.http.get(`https://api.github.com/repos/${ctx.settings.repo}/issues`, {params: {sort: "created", per_page: 30}}).check();
  const items = r.json()
    .filter((i) => !i.pull_request && !seen.has(i.id))
    .map((i) => ({id: String(i.id), title: i.title, body: (i.body ?? "").slice(0, 2000), url: i.html_url}));
  ctx.state.set("fetch_new_issues_seen", [...seen, ...items.map((i) => i.id)].slice(-1000));
  return {items, count: items.length};
}
"#;

pub const WRITE_EXAMPLE: &str = r#"// save_summaries.js, effect="write", only_ok: one text file per item, with the text the llm step wrote
function run(ctx, args, data) {
  const items = (data.items ?? []).map((i) => ({
    ...ctx.files.write("notes", `${ctx.today}-${i.id}.txt`, `${i.title}\n\n${i.llm.summary}\n`, {overwrite: true}), title: i.title,
  }));
  return {items, count: items.length};
}
"#;

pub const CAPABILITIES: &str = "\
What a bot can do. Its scripts fetch, compute and save; its llm steps think and write:
- Web: read and send to https websites that the user approved (JSON APIs, web pages as text), with a key the user pasted if the website wants one.
- RSS and Atom feeds: read entries.
- Search the web and read any public page or PDF, with the ready actions of the connector web, when they are in the list below.
- Files: list, read and write text files in folders the user approved.
- Remember values between runs, and know the current local time.
- Judge and write: an llm step reads what a script found, picks, compares, summarises, translates, explains why something matters, and writes a line about each item or one whole text.
What a bot cannot do:
- Read or send mail, use Google accounts, use a browser, log in to web sites with a password, run programs, control apps, or open Word or image files.
- Reach plain http, this computer, the local network, or a folder the user did not approve. A script reaches only the websites that the user approved.";

pub fn reference() -> String {
    format!(r#"# How to write a script
A script is one JavaScript file that defines exactly this function:

function run(ctx, args, data) {{
  ...
  return {{items: [...]}};
}}

- args: the action's arguments. An optional argument without a value is undefined: use args.name ?? default. Dates are "YYYY-MM-DD" texts.
- data: what the previous step returned, {{}} in the first step. Use data.items ?? [].
- Return an object of plain data. A list of things goes under items: each item is an object with an id text that is the same thing's id on every run. Add short totals next to it, such as count.
- After an llm step every item also has item.llm = {{ok: true or false, reason: text, and the step's output fields}}.
- Keep all fields of an item when you pass it on: {{...item, more}}. Later steps need them.
- At the top level only constants and functions.
- Let errors rise. Never catch an error just to go on: the app reports it with its line. Catch only what the script can really do without.
- Everything on ctx answers at once. No await, no promises, no timers.

# ctx
ctx.settings.key               value the user chose in the plan
ctx.secret("NAME")             a key the user approved, for headers, params or addresses of its own website only
ctx.today                      "YYYY-MM-DD" in local time. The time now: new Date(). A date as such a text: ctx.date(date)
ctx.log(text)                  a line in the log
ctx.dry_run                    true in a test run. Everything that writes already respects it: never test it yourself.
ctx.state.get("key", default)  value remembered from earlier runs
ctx.state.set("key", value)    remember plain data. It is saved only if the whole run succeeds. For lists of seen ids keep the end: ids.slice(-1000)
  All scripts of the bot share this memory, so start each key with the script's name: "fetch_news_seen".
  Only what the user keeps (a list, expenses) has one key for all scripts: the one that the purpose names.

ctx.http.get(url, {{params, headers, auth}}) -> r
ctx.http.getMany(urls, {{headers}}) -> list of r, in the order of urls (at most 500). Fetches them at the same time.
  Use it whenever there is more than one address, such as one per id. Never call ctx.http.get in a loop: a script is stopped after 60 seconds.
  An address that fails gives an r with r.ok false: skip it. Only when all fail is there an error.
    ctx.http.getMany(ids.slice(0, 200).map((id) => `https://api.x.com/item/${{id}}`)).filter((r) => r.ok).map((r) => r.json())
ctx.http.post(url, {{params, headers, json}}) -> r  WRITE. Also put, patch, delete. In a test run nothing is sent and r.json() is {{}}, so read it with ?. and ??
  r.status, r.ok (status below 400), r.json(), r.text, r.headers, r.plain() (a web page as readable text without tags)
  r.check() returns r, or stops the run with a clear error when the status is 400 or higher. Call it before r.json().
  auth: [user, password] for websites that want basic authentication.
  https and approved websites only. Retries and redirects are handled.

ctx.rss.fetch(url, limit) -> list of {{id, title, link, published (ISO text or ""), summary}}

ctx.files.list("folder_key", path) -> list of {{id, path, name, is_folder, size, modified}} (one level)
ctx.files.read("folder_key", path) -> text (text files only)
ctx.files.write("folder_key", path, text, {{overwrite: false}}) -> {{id, path}}  WRITE
  path is relative to the approved folder.

ctx.mcp.call("server.tool", {{arguments}}) -> {{text, data}}  only the tools listed for this bot. One marked [write] counts as WRITE.
ctx.plain(html) -> readable text without tags

Lines marked WRITE are allowed only in a step with effect="write", and such a step must use at least one of them.

# What there is
Plain modern JavaScript: Date, Math, JSON, Map, Set, RegExp. No Intl, import, require, fetch, process, setTimeout, URL, DOM, classes, eval.

# Common mistakes
- Match words with /\bAI\b/i.test(text), never with includes: "ai" is also in "said".
- Compare dates as numbers: new Date(item.date) > Date.now() - 7 * 86400000.
- new Date("2026-05-01") is midnight in UTC. For the weekday or day of such a text use getUTCDay() and getUTCDate(), never getDay().
- There are no names of days and months here, and toLocaleDateString ignores its options. Take them from a list: ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"][d.getUTCDay()].
- Write the names of settings, keys and folders as they are: ctx.settings.city, not ctx.settings[name].
- Remember a position (seen ids, the last date) only when the job is about what is new since the last run. For "show my issues" read without it, or the second answer is empty.
- Do not invent data. If something is missing, return fewer items.
- Do not write reply text or summaries in a script. The llm step does that.

# Example, effect="read"
{READ_EXAMPLE}
# Example, effect="write"
{WRITE_EXAMPLE}"#)
}
