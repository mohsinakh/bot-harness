//! The checker, the sandbox, and what a script can reach.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{reply, text, with, Fake};
use harness::reference::READ_EXAMPLE;
use harness::check::{check, reads_outside, sets_state, tidy};
use harness::models::{Effect, Plan, ScriptResult};
use harness::sandbox::{run, Job};
use harness::web::{parse_feed, Folder, Reach, Secret};
use serde_json::{json, Value};

fn plan() -> Plan {
    serde_json::from_value(json!({"summary": "s", "hosts": ["api.x.com", "feeds.x.com"], "tools": ["notes.add"],
        "needs": [{"key": "X_KEY", "kind": "secret", "label": "key", "hosts": ["api.x.com"]}, {"key": "city", "kind": "setting", "label": "City", "value": "Pune"},
            {"key": "notes", "kind": "folder", "label": "Notes", "access": "read"}, {"key": "out", "kind": "folder", "label": "Out", "access": "write"}],
        "actions": [{"name": "a", "description": "d", "steps": [{"kind": "script", "file": "a.js", "purpose": "p"}]}]})).unwrap()
}

struct Set {
    effect: Effect,
    dry_run: bool,
    seconds: f64,
    folders: BTreeMap<String, Folder>,
    data: Value,
    state: Value,
    key: Option<String>,
}

impl Default for Set {
    fn default() -> Self {
        Set { effect: Effect::Read, dry_run: false, seconds: 20.0, folders: BTreeMap::new(), data: json!({}), state: json!({}), key: Some("real-secret-value".into()) }
    }
}

fn go(net: &Arc<Fake>, source: &str, set: Set) -> ScriptResult {
    let object = |v: Value| v.as_object().cloned().unwrap_or_default();
    run(Job {
        file: "a.js".into(), source: source.into(), function: "run".into(), args: object(json!({"topic": "ai", "limit": 3})), data: object(set.data),
        settings: object(json!({"city": "Pune"})), state: object(set.state),
        reach: Reach {
            net: net.clone(), hosts: vec!["api.x.com".into(), "other.com".into(), "feeds.x.com".into()],
            secrets: vec![Secret { name: "X_KEY".into(), value: set.key, hosts: vec!["api.x.com".into()], mark: "KEYxMARKx123".into() }],
            folders: set.folders, closed: std::env::temp_dir().join("bot-harness-closed"), effect: set.effect, dry_run: set.dry_run,
            deadline: Instant::now() + Duration::from_secs_f64(set.seconds), sleep: Box::new(|_| {}),
        },
        tools: vec![("notes.add".into(), true), ("notes.find".into(), false)],
        call_tool: Arc::new(|name, args, _| if name == "notes.find" { Ok(json!({"text": format!("found {}", args["q"].as_str().unwrap_or("")), "data": null})) } else { Ok(json!({"text": "added"})) }),
    })
}

fn body(code: &str) -> String {
    format!("function run(ctx, args, data) {{\n{code}\n}}")
}

fn error(r: &ScriptResult) -> &str {
    r.error.as_deref().unwrap_or("")
}

// ---------- running ----------
#[test]
fn a_script_fetches_and_remembers() {
    let net = Fake::new().on(|r| r.url.starts_with("https://api.x.com/search").then(|| reply(200, &json!({"hits": [{"id": 7, "t": "One"}, {"id": 8, "t": "Two"}]}))));
    let r = go(&net, &body(r#"
        const seen = new Set(ctx.state.get("a_seen", []));
        const r = ctx.http.get("https://api.x.com/search", {params: {q: args.topic, none: null, tag: ["a b", "c"]}, headers: {Authorization: `Bearer ${ctx.secret("X_KEY")}`}}).check();
        const items = r.json().hits.filter(h => !seen.has(h.id)).map(h => ({id: h.id, title: h.t, city: ctx.settings.city}));
        ctx.state.set("a_seen", [...seen, ...items.map(i => i.id)].slice(-1000));
        console.log("got", items.length, ctx.secret("X_KEY"));
        return {items, count: items.length, today: ctx.today};"#), Set { state: json!({"a_seen": [8]}), ..Set::default() });
    assert_eq!(r.error, None);
    assert_eq!(r.data["items"], json!([{"id": "7", "title": "One", "city": "Pune"}]));
    assert_eq!(r.state_patch["a_seen"], json!([8, 7]));
    let sent = &net.seen.lock().unwrap()[0];
    assert_eq!(sent.url, "https://api.x.com/search?q=ai&tag=a+b&tag=c");
    assert!(sent.headers.contains(&("authorization".into(), "Bearer real-secret-value".into())));
    assert!(r.logs.iter().any(|l| l == "got 1 [X_KEY]"), "{:?}", r.logs);
}

#[test]
fn a_script_may_be_async() {
    let net = Fake::new().at("https://api.x.com/", reply(200, &json!({"a": 1})));
    let r = go(&net, "async function run(ctx, args, data) { const r = await ctx.http.get('https://api.x.com/a'); await null; return {a: r.json().a}; }", Set::default());
    assert_eq!((r.error, r.data["a"].clone()), (None, json!(1)));
}

#[test]
fn a_key_goes_only_to_its_own_websites() {
    let ok = reply(200, &json!({"you_sent": "real-secret-value"}));
    let net = Fake::new().at("https://", ok.clone());
    for code in ["ctx.http.get('https://other.com/a', {headers: {x: ctx.secret('X_KEY')}})", "ctx.http.get('https://other.com/' + ctx.secret('X_KEY'))",
        "ctx.http.get('https://other.com/a', {params: {k: ctx.secret('X_KEY')}})", "ctx.http.get('https://other.com/a', {auth: ['me', ctx.secret('X_KEY')]})"] {
        let r = go(&net, &body(&format!("try {{ {code} }} catch {{}} return {{}};")), Set::default());
        assert!(error(&r).contains("The key X_KEY may only go to api.x.com, not to other.com"), "{code}: {r:?}");
    }
    assert_eq!(net.urls().len(), 0);
    // A website that repeats the key does not put it into the results.
    let r = go(&net, &body("return {got: ctx.http.get('https://api.x.com/' + ctx.secret('X_KEY')).json().you_sent};"), Set::default());
    assert_eq!(r.data["got"], "[X_KEY]");
    assert_eq!(net.urls(), ["https://api.x.com/real-secret-value"]);
    // Nor does a redirect take it along.
    let net = Fake::new().at("https://", ok).at("https://api.x.com/go", with(text(302, "text/plain", ""), "location", "https://other.com/there"));
    let r = go(&net, &body("ctx.http.get('https://api.x.com/go', {headers: {'X-Api-Key': ctx.secret('X_KEY')}}); return {};"), Set::default());
    assert_eq!(r.error, None);
    let seen = net.seen.lock().unwrap();
    assert_eq!((seen.len(), seen[1].url.as_str()), (2, "https://other.com/there"));
    assert!(!format!("{:?}", seen[1]).contains("real-secret-value"));
}

#[test]
fn only_approved_places() {
    let net = Fake::new().at("https://", with(text(302, "text/plain", ""), "location", "https://evil.com/x"));
    for (code, wanted) in [("ctx.http.get('https://evil.com/a')", "\"evil.com\" is not approved"), ("ctx.http.get('http://api.x.com/a')", "only https"),
        ("ctx.http.get('https://api.x.com:8443/a')", "only https"), ("ctx.http.get('https://api.x.com/a')", "\"evil.com\" is not approved"),
        ("ctx.http.get('https://api.x.com@evil.com/a')", "user name"), ("ctx.http.getMany(['https://api.x.com/a', 'https://evil.com/a'])", "\"evil.com\" is not approved"),
        ("ctx.http.post('https://api.x.com/a', {json: {}})", "must not POST"), ("ctx.files.list('notes')", "No folder"), ("ctx.secret('OTHER')", "not approved for this bot"),
        ("ctx.mcp.call('notes.add', {})", "must not call"), ("ctx.mcp.call('else.where', {})", "not approved for this bot")] {
        let r = go(&net, &body(&format!("try {{ {code} }} catch {{}} return {{}};")), Set::default());
        assert!(error(&r).contains(wanted), "{code}: {r:?}");
    }
}

#[test]
fn nothing_else_is_there() {
    let net = Fake::new();
    let r = go(&net, &body("return {found: ['require', 'process', 'fetch', 'std', 'os', 'host', 'Deno', 'setTimeout', 'bjson', 'load', 'print'].filter(n => n in globalThis)};"), Set::default());
    assert_eq!((r.error, r.data["found"].clone()), (None, json!([])));
    let r = go(&net, &body("ctx.http.get = null; return {};"), Set::default());
    assert!(error(&r).contains("TypeError"), "{r:?}");
}

#[test]
fn time_and_memory_are_limited() {
    let net = Fake::new();
    let started = Instant::now();
    let r = go(&net, &body("while (true) { try { while (true) {} } catch {} }"), Set { seconds: 0.5, ..Set::default() });
    assert!(error(&r).contains("ran longer than") && started.elapsed() < Duration::from_secs(4), "{r:?}");
    let r = go(&net, &body("const a = []; while (true) a.push(new Array(100000).fill(1.5));"), Set::default());
    assert!(error(&r).contains("memory"), "{r:?}");
    let r = go(&net, "function f(n) { return f(n + 1) + 1; }\nfunction run(ctx, args, data) { return {a: f(0)}; }", Set::default());
    assert!(error(&r).contains("stack"), "{r:?}");
}

#[test]
fn errors_say_where_and_who() {
    let net = Fake::new();
    let r = go(&net, "function title(x) {\n  return x.name.first;\n}\nfunction run(ctx, args, data) {\n  return {t: title({})};\n}", Set::default());
    assert!(error(&r).starts_with("TypeError: ") && error(&r).ends_with("(a.js line 2: return x.name.first;)"), "{r:?}");
    assert!(r.trace.as_deref().unwrap_or("").contains("a.js line 5, in run"), "{r:?}");
    let r = go(&net, &body("return ctx.http.get('https://api.x.com/a').json();"), Set::default());
    assert!(error(&r).starts_with("Network problem: api.x.com did not answer"), "{r:?}");
    assert_eq!(net.count("https://api.x.com/a"), 3);
    let r = go(&net, &body("ctx.secret('X_KEY'); return {};"), Set { key: None, ..Set::default() });
    assert!(error(&r).starts_with("Access needed: X_KEY is not set"), "{r:?}");
    for (code, wanted) in [("return 5;", "must return an object"), ("return {items: 5};", "items must be a list"), ("return {items: [{a: 1}]};", "items[0] must be an object with an id"),
        ("", "must return an object"), ("throw 'no';", "The script threw \"no\""), ("throw new Error('mine');", "Error: mine")] {
        let r = go(&net, &body(code), Set::default());
        assert!(error(&r).contains(wanted), "{code}: {r:?}");
    }
}

#[test]
fn network_trouble_can_be_caught() {
    let net = Fake::new().at("https://api.x.com/b", text(500, "text/plain", "down"));
    let r = go(&net, &body("let n = 0; try { ctx.http.get('https://api.x.com/a'); } catch (e) { n += e.network ? 1 : 0; } const r = ctx.http.get('https://api.x.com/b'); return {n, status: r.status, ok: r.ok};"), Set::default());
    assert_eq!((r.error, json!(r.data)), (None, json!({"n": 1, "status": 500, "ok": false})));
}

#[test]
fn many_addresses_at_once() {
    let net = Fake::new().on(|r| r.url.rsplit('/').next()?.parse::<u64>().ok().map(|n| if n == 3 { text(404, "text/plain", "no") } else { reply(200, &json!({"n": n})) }));
    let r = go(&net, &body("return {got: ctx.http.getMany([1, 2, 3, 4].map(i => `https://api.x.com/i/${i}`)).filter(r => r.ok).map(r => r.json().n)};"), Set::default());
    assert_eq!((r.error, r.data["got"].clone()), (None, json!([1, 2, 4])));
    let r = go(&Fake::new(), &body("return {got: ctx.http.getMany(['https://api.x.com/1', 'https://api.x.com/2'])};"), Set::default());
    assert!(error(&r).starts_with("Network problem"), "{r:?}");
}

#[test]
fn a_test_run_writes_nothing() {
    let net = Fake::new().at("https://api.x.com/", reply(201, &json!({"id": 5})));
    let code = body("const r = ctx.http.post('https://api.x.com/a', {json: {t: 1}}).check(); ctx.mcp.call('notes.add', {t: 1}); return {id: r.json().id ?? null, dry: ctx.dry_run};");
    let r = go(&net, &code, Set { effect: Effect::Write, dry_run: true, ..Set::default() });
    assert_eq!((r.error, r.data["id"].clone(), net.urls().len()), (None, Value::Null, 0));
    assert!(r.logs.iter().any(|l| l.starts_with("[test run] would POST {\"t\":1}")), "{:?}", r.logs);
    let r = go(&net, &code, Set { effect: Effect::Write, ..Set::default() });
    assert_eq!((r.error, r.data["id"].clone()), (None, json!(5)));
    assert_eq!(net.seen.lock().unwrap()[0].json(), json!({"t": 1}));
}

#[test]
fn files_stay_in_their_folder() {
    let dir = common::home().dir().canonicalize().unwrap();
    std::fs::write(dir.join("a.txt"), "hello").unwrap();
    std::fs::write(dir.join(".hidden"), "x").unwrap();
    std::fs::create_dir(dir.join("sub")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc", dir.join("link")).unwrap();
    let folder = |access| -> BTreeMap<String, Folder> { [("notes".to_string(), Folder { path: dir.to_string_lossy().into(), access })].into() };
    let read = |code: &str| go(&Fake::new(), &body(code), Set { folders: folder(Effect::Read), ..Set::default() });
    let r = read("return {files: ctx.files.list('notes').map(f => f.name), text: ctx.files.read('notes', 'a.txt')};");
    assert_eq!((r.error, r.data["files"].clone(), r.data["text"].clone()), (None, json!(["a.txt", "sub"]), json!("hello")));
    for path in ["../x", "/etc/hosts", "sub/../../x", #[cfg(unix)] "link/hosts"] {
        let r = read(&format!("return {{t: ctx.files.read('notes', {path:?})}};"));
        assert!(error(&r).contains("outside the approved folder"), "{path}: {r:?}");
    }
    let write = |code: &str, access| go(&Fake::new(), &body(code), Set { effect: Effect::Write, folders: folder(access), ..Set::default() });
    assert!(error(&write("ctx.files.write('notes', 'b.txt', 'x'); return {};", Effect::Read)).contains("reading only"));
    assert_eq!(write("ctx.files.write('notes', 'new/b.txt', 'x'); return {};", Effect::Write).error, None);
    assert_eq!(std::fs::read_to_string(dir.join("new/b.txt")).unwrap(), "x");
    assert!(error(&write("ctx.files.write('notes', 'a.txt', 'x'); return {};", Effect::Write)).contains("already exists"));
}

#[test]
fn feeds() {
    let xml = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/rss.json")).unwrap();
    for row in serde_json::from_str::<Vec<Value>>(&xml).unwrap() {
        let mut got = parse_feed(row["xml"].as_str().unwrap(), "u").unwrap();
        for item in &mut got {
            let at = chrono::DateTime::parse_from_rfc3339(item["published"].as_str().unwrap()).map_or(0, |d| d.timestamp());
            item["published"] = at.into();
        }
        let mut want = row["want"].clone();
        want.as_array_mut().unwrap().iter_mut().for_each(|w| w["published"] = json!(w["published"].as_f64().unwrap() as i64));
        assert_eq!(json!(got), want);
    }
    assert!(parse_feed("<html><body><p>hi</p></body></html>", "u").unwrap().is_empty());
    assert!(parse_feed("hello", "u").is_err());
}

// ---------- checking ----------
#[test]
fn good_scripts_pass() {
    for (code, effect) in [
        ("const BASE = 'https://api.x.com';\nconst pick = (h) => ({id: h.id});\nfunction run(ctx, args, data) {\n  const r = ctx.http.get(`${BASE}/v1`, {params: {q: args.q}});\n  return {items: r.json().map(pick), city: ctx.settings.city, k: ctx.secret('X_KEY')};\n}", Effect::Read),
        ("function run(ctx, args, data) {\n  const rs = ctx.http.getMany((data.items ?? []).map(i => `https://api.x.com/i/${i.id}`));\n  return {items: rs.filter(r => r.ok).map(r => r.json()), now: new Date().toISOString()};\n}", Effect::Read),
        ("function run(ctx, args, data) {\n  for (const i of data.items) ctx.files.write('out', `${i.id}.txt`, i.llm.text);\n  return {items: data.items};\n}", Effect::Write),
        ("async function run(ctx, args) {\n  const add = await ctx.mcp.call('notes.add', {a: 1});\n  return {add};\n}", Effect::Write),
    ] {
        assert_eq!(check(code, "a.js", effect, &plan()), Vec::<String>::new(), "{code}");
    }
    assert_eq!(tidy("export default function run(a) {}\r\nexport const x = 1;"), "function run(a) {}\nconst x = 1;");
}

#[test]
fn bad_scripts_are_explained() {
    for (code, effect, wanted) in [
        ("function run(ctx, args, data) { return {; }", Effect::Read, "line 1: JavaScript cannot read a.js"),
        ("```js\nfunction run(ctx, args, data) { return {}; }\n```", Effect::Read, "must define function run"),
        ("const x = 1;", Effect::Read, "must define function run"),
        ("function run(ctx, data) { return {}; }", Effect::Read, "parameters must be exactly"),
        ("function run(ctx, args, data) { [1].map(x => { return x; }); }", Effect::Read, "run never returns"),
        ("function run(ctx, args, data) { return fetch('https://api.x.com'); }", Effect::Read, "fetch is not known here: use ctx.http.get"),
        ("function f() { return ctx.today; }\nfunction run(ctx, args, data) { return {a: f()}; }", Effect::Read, "line 1: ctx is not known here: pass it"),
        ("import x from 'y';\nfunction run(ctx, args, data) { return {}; }", Effect::Read, "Nothing can be imported"),
        ("function run(ctx, args, data) { return {a: ctx.http.fetch('x')}; }", Effect::Read, "ctx.http.fetch does not exist. ctx.http has: get, getMany"),
        ("function run(ctx, args, data) { return {a: ctx.gmail.fetch()}; }", Effect::Read, "ctx.gmail does not exist"),
        ("function run(ctx, args, data) { return {a: ctx.now()}; }", Effect::Read, "write new Date()"),
        ("function run(ctx, args, data) { return {a: ctx.http.get('https://evil.com/x')}; }", Effect::Read, "host evil.com is not in the approved plan"),
        ("const B = 'https://evil.com';\nfunction run(ctx, args, data) { return {a: ctx.http.getMany(args.x.map(i => `${B}/${i}`))}; }", Effect::Read, "host evil.com is not"),
        ("function run(ctx, args, data) { return {a: ctx.http.post('https://api.x.com/x')}; }", Effect::Read, "must not call ctx.http.post"),
        ("function run(ctx, args, data) { return {a: 1}; }", Effect::Write, "writes nothing"),
        ("function run(ctx, args, data) { return {a: ctx.settings.town}; }", Effect::Read, "setting \"town\" is not in the approved plan. Settings: city"),
        ("function run(ctx, args, data) { return {a: ctx.settings.notes}; }", Effect::Read, "notes is a folder, not a setting. Give its key as a text: ctx.files."),
        ("function run(ctx, args, data) { return {a: ctx.settings.X_KEY}; }", Effect::Read, "X_KEY is a key, not a setting: ctx.secret(\"X_KEY\")"),
        ("function run(ctx, args, data) { return {a: ctx.secret('Y')}; }", Effect::Read, "key \"Y\" is not in the approved plan. Approved: X_KEY"),
        ("function run(ctx, args, data) { return {a: ctx.files.write('notes', 'a', 'b')}; }", Effect::Write, "approved for reading only"),
        ("function run(ctx, args, data) { return {a: ctx.mcp.call('x.y', {})}; }", Effect::Read, "tool \"x.y\" is not in the approved plan"),
        ("function run(ctx, args, data) { const {http} = ctx; return {a: http.get('https://api.x.com/')}; }", Effect::Read, "in full"),
        ("class A {}\nfunction run(ctx, args, data) { return {}; }", Effect::Read, "Only constants and functions"),
        ("function run(ctx, args, data) { return {a: new Intl.DateTimeFormat('en').format()}; }", Effect::Read, "Intl is not known here: take the names"),
        ("function run(ctx, args, data) { return {a: new Date().toLocaleDateString('en-US', {weekday: 'long'})}; }", Effect::Read, "toLocaleDateString ignores the language"),
        ("function run(ctx, args, data) { return {a: ctx.date}; }", Effect::Read, "ctx.date is a function"),
    ] {
        let found = check(code, "a.js", effect, &plan());
        assert!(found.iter().any(|p| p.contains(wanted)), "{code}\n{found:?}");
    }
}

#[test]
fn it_sees_which_scripts_change_what_a_bot_remembers() {
    for source in ["ctx.state.set('list', [])", "ctx . state . set('list', [])", "const s = ctx.state;\ns.set('list', [])", "const {state} = ctx; state.set('list', [])",
        "const {state: s} = ctx; s.set('list', [])", "const {set} = ctx.state;", "ctx.state['set']('list', [])"] {
        assert!(sets_state(source), "{source}");
    }
    for source in ["const list = ctx.state.get('list', []);\nconst m = new Map(); m.set(1, list)", "return {items: [], statement: 1}", "const old = ctx.state.get('state', {})"] {
        assert!(!sets_state(source), "{source}");
    }
    assert!(reads_outside(READ_EXAMPLE) && sets_state(READ_EXAMPLE) && !reads_outside("ctx.state.set('list', [])"));
}
