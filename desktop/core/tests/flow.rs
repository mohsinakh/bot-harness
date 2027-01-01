//! Whole bots, from the first sentence to the answer, with a stand-in for the LLM and for the web.

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{reply, Fake};
use harness::api::App;
use harness::app::Harness;
use harness::home::Home;
use harness::net::Request;
use serde_json::{json, Value};

/// Answers like an LLM would: the closure gets the system text and the user text.
fn llm(net: &Arc<Fake>, answer: impl Fn(&str, &str) -> String + Send + Sync + 'static) {
    net.on(move |r: &Request| {
        if !r.url.ends_with("/chat/completions") {
            return None;
        }
        let body = r.json();
        let text = |role: &str| body["messages"].as_array().unwrap().iter().filter(|m| m["role"] == role).map(|m| m["content"].as_str().unwrap_or("").to_string()).collect::<Vec<_>>().join("\n");
        let said = answer(&text("system"), &text("user"));
        Some(reply(200, &json!({"choices": [{"message": {"content": said}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 10, "completion_tokens": 5}})))
    });
}

fn app(net: &Arc<Fake>) -> App {
    let home: Home = common::home();
    home.set_key("GROQ_API_KEY", Some("gsk_test_only_not_a_real_key_1")).unwrap();
    let h = Harness::with(home, net.clone(), chrono::Local::now, |_| {}, |_| Ok(()));
    let mut s = h.home.settings();
    s.model = Some(harness::settings::ModelChoice { provider: "groq".into(), model: "openai/gpt-oss-120b".into(), ..Default::default() });
    h.home.save_settings(&s).unwrap();
    App::new(h)
}

fn wait(app: &App, id: &str) -> Value {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        let r = app.call("messages", json!({"id": id})).unwrap();
        if r["busy"] == false {
            return r;
        }
        assert!(Instant::now() < until, "still busy: {}", r["status_detail"]);
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn texts(r: &Value) -> String {
    r["messages"].as_array().unwrap().iter().map(|m| format!("[{} {}] {}", m["role"].as_str().unwrap(), m["kind"].as_str().unwrap(), m["text"].as_str().unwrap())).collect::<Vec<_>>().join("\n")
}
fn last(r: &Value) -> &Value {
    r["messages"].as_array().unwrap().last().unwrap()
}

fn lessons(actions: &[(&str, &[&str])]) -> String {
    let mut examples = json!({"llm_answer": {"chat": ["hi", "hello there", "thanks a lot", "who are you", "ok cool", "good night"], "near_misses": ["explain what a compiler is", "that was a nice list", "why is the sky blue"],
        "cannot_do": ["play some music", "book me a cab", "order a pizza", "call my mother"]}});
    for (name, rows) in actions {
        examples[*name] = json!({"all": rows});
    }
    json!({"instructions": "Which?", "descriptions": {}, "examples": examples}).to_string()
}

const STORIES: &[&str] = &["show the stories", "stories please", "top stories", "any new stories?", "hacker stories", "give me stories", "latest stories now", "stories?", "list top stories", "whats in the stories", "new stories today", "stories from hn"];

/// A bot with a script, an llm step and a step that writes files.
fn stories_plan(folder: &str) -> Value {
    json!({"summary": "Shows stories and saves them.", "needs": [{"key": "notes", "kind": "folder", "label": "Notes", "access": "write", "value": folder}, {"key": "limit", "kind": "setting", "label": "How many", "value": 5}],
        "hosts": ["https://stories.example.com/"], "actions": [
            {"name": "show_stories", "description": "The user wants the top stories every morning at 8am", "steps": [{"kind": "script", "file": "fetch_stories.py", "effect": "read", "purpose": "GET stories with ctx.http. Items: id, title."}]},
            {"name": "save_stories", "description": "The user wants to save the stories as files", "steps": [
                {"kind": "script", "file": "fetch_stories.py", "effect": "read", "purpose": "GET stories with ctx.http. Items: id, title."},
                {"kind": "llm", "instructions": "ok if it is about Rust", "output_fields": {"why": "one sentence"}},
                {"kind": "script", "file": "save_stories.py", "effect": "write", "purpose": "ctx.files.write into notes"}]}],
        "schedules": [{"action": "show_stories", "daily_at": "08:00"}], "assumptions": ["Five at most"]})
}

const FETCH: &str = "```js\nfunction run(ctx, args, data) {\n  const rows = ctx.http.get('https://stories.example.com/top').check().json();\n  return {items: rows.slice(0, ctx.settings.limit).map((s) => ({id: String(s.id), title: s.title}))};\n}\n```";
const SAVE: &str = "```js\nfunction run(ctx, args, data) {\n  return {items: (data.items ?? []).map((i) => ({...i, ...ctx.files.write('notes', `${i.id}.txt`, `${i.title}\\n${i.llm.why}`, {overwrite: true})}))};\n}\n```";

fn stories(net: &Arc<Fake>) {
    net.at("https://stories.example.com/top", reply(200, &json!([{"id": 1, "title": "Rust 2.0"}, {"id": 2, "title": "Cats"}])));
}

fn builder_llm(system: &str, text: &str, plan: &Value) -> Option<String> {
    let starts = |s: &str| system.contains(s);
    Some(if starts("You check whether a request") {
        json!({"verdict": "clear", "summary": "Shows stories.", "assumptions": []}).to_string()
    } else if starts("You plan a small personal bot") {
        plan.to_string()
    } else if starts("You write one small JavaScript") {
        if text.contains("The file to write: save_stories.js") { SAVE.into() } else { FETCH.into() }
    } else if starts("You check the first test run") {
        json!({"ok": true, "problems": []}).to_string()
    } else if starts("A small fast model") {
        lessons(&[("show_stories", STORIES), ("save_stories", &["save the stories", "save them as files", "write stories to my notes", "store the stories", "save stories to disk", "put stories in my folder", "keep these as files", "save rust stories", "export stories to files", "save to notes", "store in notes folder", "save it"])])
    } else if starts("A bot has these actions") {
        json!({"requests": []}).to_string()
    } else if starts("You process a list of items") {
        text.lines().filter_map(|l| l.strip_prefix("<item id=\"")).map(|l| {
            let (n, rest) = l.split_once('"').unwrap();
            json!({"id": n.parse::<i64>().unwrap(), "ok": rest.contains("Rust"), "reason": "", "why": "It is about Rust."}).to_string()
        }).collect::<Vec<_>>().join("\n")
    } else {
        return None;
    })
}

#[test]
fn a_bot_from_the_first_sentence_to_saved_files() {
    let net = Fake::new();
    stories(&net);
    let folder = common::home().dir().to_path_buf();
    // The app refuses folders outside of what a user would choose, so the test uses one it accepts.
    let plan = stories_plan(&folder.to_string_lossy());
    let routed = Arc::new(Mutex::new("save_stories".to_string()));
    let answer = routed.clone();
    llm(&net, move |system, text| builder_llm(system, text, &plan).unwrap_or_else(|| {
        if system.starts_with("Pick the one option") {
            json!({"option": *answer.lock().unwrap()}).to_string()
        } else if system.contains("just ran for the user") {
            "Here they are: Rust 2.0.".into()
        } else if system.contains("a bot on the user's own computer") {
            if text.ends_with("fetch it again") { "RUN: show_stories".into() } else if text.ends_with("write it") { "RUN: save_stories".into() } else { "Hello!".into() }
        } else {
            panic!("an unexpected question to the LLM: {system}")
        }
    }));
    let app = app(&net);
    let bot = app.call("create", json!({"purpose": "show me the top stories every morning and save the rust ones as files in my notes folder"})).unwrap();
    let id = bot["id"].as_str().unwrap().to_string();
    let r = wait(&app, &id);
    assert_eq!(r["status"], "awaiting_confirm", "{}", texts(&r));
    let card = &last(&r)["data"]["plan"];
    assert_eq!(card["actions"][0]["description"], "The user wants the top stories", "no timing in what the decision learns from");
    assert_eq!(card["actions"][1]["steps"][2]["only_ok"], true, "nothing the LLM rejected may be written");
    assert_eq!(card["actions"][0]["steps"][0]["file"], "fetch_stories.js");
    assert_eq!(card["hosts"], json!(["stories.example.com"]));

    app.call("confirm", json!({"id": id, "values": {"limit": "2"}})).unwrap();
    let r = wait(&app, &id);
    assert_eq!(r["status"], "ready", "{}", texts(&r));
    assert!(texts(&r).contains("Only simulated:"), "{}", texts(&r));
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0, "a test run writes nothing");

    // A clear message needs no LLM to decide.
    let before = net.count("https://api.groq.com");
    app.call("send", json!({"id": id, "text": "top stories please"})).unwrap();
    let r = wait(&app, &id);
    let m = last(&r);
    assert_eq!((m["kind"].as_str(), m["data"]["final"].as_str()), (Some("run"), Some("show_stories")), "{}", texts(&r));
    assert_eq!(m["text"], "Here they are: Rust 2.0.");
    assert_eq!(m["data"]["llm"]["calls"].as_f64().unwrap() as usize, net.count("https://api.groq.com") - before);

    // One that writes always needs the LLM's agreement.
    app.call("send", json!({"id": id, "text": "save the stories"})).unwrap();
    let r = wait(&app, &id);
    assert_eq!(last(&r)["data"]["decided_by"], "llm", "{}", texts(&r));
    let files: Vec<String> = std::fs::read_dir(&folder).unwrap().map(|f| std::fs::read_to_string(f.unwrap().path()).unwrap()).collect();
    assert_eq!(files, ["Rust 2.0\nIt is about Rust."], "only what the LLM approved is written");

    // The LLM notices while answering that an action was needed after all. For one that writes, a second look has to agree.
    *routed.lock().unwrap() = "llm_answer".into();
    app.call("send", json!({"id": id, "text": "hm, fetch it again"})).unwrap();
    let r = wait(&app, &id);
    assert_eq!((last(&r)["data"]["corrected"].as_bool(), last(&r)["data"]["final"].as_str()), (Some(true), Some("show_stories")), "{}", texts(&r));
    app.call("send", json!({"id": id, "text": "well, write it"})).unwrap();
    let r = wait(&app, &id);
    assert!(last(&r)["text"].as_str().unwrap().starts_with("I did not run save_stories"), "{}", texts(&r));

    // Buttons, schedules and scripts.
    app.call("run", json!({"id": id, "action": "show_stories"})).unwrap();
    assert!(last(&wait(&app, &id))["text"].as_str().unwrap().contains("Rust 2.0"));
    assert!(app.call("run", json!({"id": id, "action": "nothing"})).is_err());
    assert_eq!(app.call("scripts", json!({"id": id})).unwrap().as_array().unwrap().len(), 2);
    assert!(app.call("bot", json!({"id": id})).unwrap()["next_runs"][0].is_string());
    app.call("schedules", json!({"id": id, "schedules": [{"action": "show_stories", "every_minutes": 5}]})).unwrap();
    app.scheduler().tick();
    let r = wait(&app, &id);
    assert!(last(&r)["text"].as_str().unwrap().starts_with("Scheduled run of show_stories:"), "{}", texts(&r));
    app.scheduler().tick();
    assert_eq!(wait(&app, &id)["messages"].as_array().unwrap().len(), r["messages"].as_array().unwrap().len(), "not due again yet");

    app.call("delete", json!({"id": id})).unwrap();
    assert!(app.call("bot", json!({"id": id})).is_err());
}

#[test]
fn a_broken_script_is_repaired_and_a_hidden_error_is_found() {
    let net = Fake::new();
    stories(&net);
    let mut plan = stories_plan("/x");
    plan["needs"] = json!([]);
    plan["actions"] = json!([plan["actions"][0].clone()]);
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = asked.clone();
    llm(&net, move |system, text| {
        if system.starts_with("You write one small") {
            // The wrong field, hidden by a catch: the run "works" and finds nothing.
            return "```js\nfunction run(ctx, args, data) {\n  try {\n    return {items: ctx.http.get('https://stories.example.com/top').json().stories.map((s) => ({id: s.id}))};\n  } catch {\n    return {items: []};\n  }\n}\n```".into();
        }
        if system.starts_with("You repair one small") {
            seen.lock().unwrap().push(text.to_string());
            return FETCH.replace("ctx.settings.limit", "5");
        }
        builder_llm(system, text, &plan).unwrap()
    });
    let app = app(&net);
    let id = app.call("create", json!({"purpose": "show me the top stories"})).unwrap()["id"].as_str().unwrap().to_string();
    wait(&app, &id);
    app.call("send", json!({"id": id, "text": "yes, go ahead"})).unwrap();
    let r = wait(&app, &id);
    assert_eq!(r["status"], "ready", "{}", texts(&r));
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].contains("map") && asked[0].contains("TypeError"), "{}", asked[0]);
}

const TOKEN: &str = "secret-token-value-9f8e7d6c5b";

#[test]
fn a_missing_key_is_asked_for_in_the_chat_and_the_setup_goes_on_by_itself() {
    let net = Fake::new();
    let plan = json!({"summary": "Lists my tasks.", "hosts": ["api.tasks.example"], "needs": [{"key": "TASKS_TOKEN", "kind": "secret", "label": "Tasks key", "why": "Open settings, then API.", "hosts": ["api.tasks.example"],
            "help": "https://tasks.example/keys", "test": {"url": "https://api.tasks.example/me", "headers": {"authorization": "Bearer {key}"}}}],
        "actions": [{"name": "show_tasks", "description": "The user wants the open tasks", "steps": [{"kind": "script", "file": "fetch_tasks.js", "effect": "read", "purpose": "GET tasks with ctx.http"}]}]});
    net.on(|r| r.url.starts_with("https://api.tasks.example/").then(|| match r.header_value("authorization") {
        Some(a) if a == format!("Bearer {TOKEN}") => reply(200, &json!([{"id": 7, "title": format!("Buy milk, says {a}")}])),
        _ => reply(401, &json!({"error": "no"})),
    }));
    let prompts: Arc<Mutex<String>> = Arc::default();
    let all = prompts.clone();
    llm(&net, move |system, text| {
        all.lock().unwrap().push_str(&format!("{system}\n{text}\n"));
        if system.starts_with("You write one small") {
            return "```js\nfunction run(ctx, args, data) {\n  const key = ctx.secret('TASKS_TOKEN');\n  ctx.log('the key is ' + key);\n  const r = ctx.http.get('https://api.tasks.example/tasks', {headers: {authorization: `Bearer ${key}`}}).check();\n  return {items: r.json().map((t) => ({id: String(t.id), title: t.title, key}))};\n}\n```".into();
        }
        if system.starts_with("A small fast model") {
            return lessons(&[("show_tasks", &["show my tasks", "tasks", "open tasks?", "what do i have to do", "my todo list", "list tasks", "tasks please", "todo?", "whats on my list", "show todo"])]);
        }
        builder_llm(system, text, &plan).unwrap()
    });
    let app = app(&net);
    let id = app.call("create", json!({"purpose": "show my open tasks from tasks.example"})).unwrap()["id"].as_str().unwrap().to_string();
    wait(&app, &id);
    app.call("confirm", json!({"id": id})).unwrap();
    let r = wait(&app, &id);
    assert_eq!((r["status"].as_str(), last(&r)["kind"].as_str()), (Some("awaiting_access"), Some("access")), "{}", texts(&r));
    let need = &last(&r)["data"]["needs"][0];
    assert_eq!((need["name"].as_str(), need["state"].as_str(), need["how"].as_str()), (Some("TASKS_TOKEN"), Some("missing"), Some("Open settings, then API.")), "{need}");
    assert_eq!(need["hosts"], json!(["api.tasks.example"]));
    assert_eq!(need["help"], "https://tasks.example/keys");
    assert_eq!(app.harness().home.redact("x"), "x");
    assert!(!prompts.lock().unwrap().contains("You write one small"), "no script is written before the key works");

    // A wrong key is reported at once and not kept.
    let e = app.call("key_save", json!({"name": "TASKS_TOKEN", "value": "wrong-token-value-0000"})).unwrap_err();
    assert!(e.contains("did not accept the key") && app.harness().home.key("TASKS_TOKEN").is_none(), "{e}");
    assert_eq!(wait(&app, &id)["status"], "awaiting_access");

    // The right one is saved, and the bot goes on without another word.
    let saved = app.call("key_save", json!({"name": "TASKS_TOKEN", "value": TOKEN})).unwrap();
    assert_eq!(saved["works"], true, "{saved}");
    let r = wait(&app, &id);
    assert_eq!(r["status"], "ready", "{}", texts(&r));

    // Its value is in keys.env and nowhere else: not in the chat, the logs, the prompts or an answer to the interface.
    app.call("run", json!({"id": id, "action": "show_tasks"})).unwrap();
    let r = wait(&app, &id);
    assert!(texts(&r).contains("Buy milk"), "{}", texts(&r));
    assert!(!r.to_string().contains(TOKEN) && !prompts.lock().unwrap().contains(TOKEN));
    let list = app.call("connections", json!({})).unwrap();
    assert!(!list.to_string().contains(TOKEN));
    let row = list["keys"].as_array().unwrap().iter().find(|k| k["name"] == "TASKS_TOKEN").unwrap();
    assert_eq!((row["status"].as_str(), row["bots"][0]["id"].as_str()), (Some("works"), Some(id.as_str())));
    let mut holders = vec![];
    find(app.harness().home.dir(), TOKEN, &mut holders);
    assert_eq!(holders, ["keys.env"]);

    // Removing it names the bot that stops, and the bot says so.
    app.call("key_remove", json!({"name": "TASKS_TOKEN"})).unwrap();
    app.call("run", json!({"id": id, "action": "show_tasks"})).unwrap();
    let r = wait(&app, &id);
    assert!(last(&r)["text"].as_str().unwrap().contains("Access needed"), "{}", texts(&r));
}

fn find(dir: &std::path::Path, needle: &str, out: &mut Vec<String>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        if e.path().is_dir() {
            find(&e.path(), needle, out);
        } else if String::from_utf8_lossy(&std::fs::read(e.path()).unwrap()).contains(needle) {
            out.push(e.file_name().to_string_lossy().into_owned());
        }
    }
}

#[test]
fn a_key_typed_into_the_chat_is_not_stored() {
    let net = Fake::new();
    llm(&net, |_, _| panic!("nothing may reach the LLM"));
    let app = app(&net);
    let id = app.call("create", json!({"purpose": ""})).unwrap()["id"].as_str().unwrap().to_string();
    assert!(texts(&wait(&app, &id)).contains("What should this bot do?"));
    app.call("send", json!({"id": id, "text": "my key is ghp_abcdefghijklmnop123456"})).unwrap();
    let r = wait(&app, &id);
    assert!(texts(&r).contains("[removed: this looked like a password or key]"), "{}", texts(&r));
    let mut holders = vec![];
    find(app.harness().home.dir(), "ghp_abcdefghijklmnop123456", &mut holders);
    assert!(holders.is_empty(), "{holders:?}");
}

#[test]
fn without_a_model_it_says_so_and_goes_on_when_there_is_one() {
    let net = Fake::new();
    stories(&net);
    let mut plan = stories_plan("/x");
    (plan["needs"], plan["actions"]) = (json!([]), json!([plan["actions"][0].clone()]));
    llm(&net, move |system, text| builder_llm(system, text, &plan).unwrap());
    net.on(|r| r.url.ends_with("/models").then(|| reply(200, &json!({"data": [{"id": "openai/gpt-oss-120b", "context_window": 131072}]}))));
    let h = Harness::with(common::home(), net.clone(), chrono::Local::now, |_| {}, |_| Ok(()));
    let app = App::new(h);
    assert_eq!(app.call("status", json!({})).unwrap()["model"], Value::Null);
    let id = app.call("create", json!({"purpose": "show me the top stories"})).unwrap()["id"].as_str().unwrap().to_string();
    let r = wait(&app, &id);
    assert_eq!((r["status"].as_str(), last(&r)["data"]["connect"].as_bool()), (Some("failed"), Some(true)), "{}", texts(&r));
    let saved = app.call("key_save", json!({"name": "GROQ_API_KEY", "value": "gsk_test_only_not_a_real_key_2"})).unwrap();
    assert_eq!(saved["works"], true, "{saved}");
    assert_eq!(app.call("status", json!({})).unwrap()["model"]["window"]["context"], 131072);
    let r = wait(&app, &id);
    assert_eq!(r["status"], "awaiting_confirm", "{}", texts(&r));
}

/// A list that the bot keeps in its own memory, and stories of which it remembers what it has shown.
#[test]
fn a_change_to_the_bots_own_notes_needs_the_llm_as_well() {
    let net = Fake::new();
    stories(&net);
    let script = |name: &str, purpose: &str| json!([{"kind": "script", "file": format!("{name}.js"), "effect": "read", "purpose": purpose}]);
    let item = json!([{"name": "item", "type": "string", "description": "The thing", "required": true}]);
    let plan = json!({"summary": "Keeps a shopping list.", "needs": [], "hosts": ["https://stories.example.com/"], "schedules": [], "assumptions": [], "actions": [
        {"name": "add_item", "description": "The user wants something on the list", "args": item, "steps": script("add_item", "Adds args.item to the list in ctx.state. Items: id.")},
        {"name": "remove_item", "description": "The user wants something off the list", "args": item, "steps": script("remove_item", "Takes args.item off the list in ctx.state. Items: id.")},
        {"name": "show_list", "description": "The user wants to see the list", "steps": script("show_list", "Reads the list from ctx.state. Items: id, title.")},
        {"name": "new_stories", "description": "The user wants the stories that are new", "steps": script("new_stories", "GET stories with ctx.http, only the new ones. Items: id, title.")}]});
    let code = |body: &str| format!("```js\nfunction run(ctx, args, data) {{\n  const list = ctx.state.get('shopping_list', []);\n  {body}\n}}\n```");
    let routed = Arc::new(Mutex::new("add_item".to_string()));
    let answer = routed.clone();
    llm(&net, move |system, text| {
        let row = |verb: &str| -> Vec<String> { ["milk", "eggs", "bread", "soap", "rice", "tea", "jam", "salt", "oil", "corn", "figs", "nuts"].iter().map(|x| verb.replace('_', x)).collect() };
        if system.starts_with("Pick the one option") {
            json!({"option": *answer.lock().unwrap()}).to_string()
        } else if system.starts_with("Read these arguments") {
            json!({"item": "eggs"}).to_string()
        } else if system.starts_with("You write one small JavaScript") {
            let is = |file: &str| text.contains(&format!("The file to write: {file}.js"));
            if is("add_item") { code("ctx.state.set('shopping_list', [...list, args.item]);\n  return {items: [{id: args.item}]};") }
            else if is("remove_item") { code("ctx.state.set('shopping_list', list.filter((x) => x !== args.item));\n  return {items: [{id: args.item}]};") }
            else if is("show_list") { code("return {items: list.map((x) => ({id: x, title: x}))};") }
            else { code("const rows = ctx.http.get('https://stories.example.com/top').check().json();\n  ctx.state.set('new_stories_seen', rows.map((s) => s.id));\n  return {items: rows.map((s) => ({id: String(s.id), title: s.title}))};") }
        } else if system.starts_with("A small fast model") {
            let rows = [("add_item", row("add _ to it")), ("remove_item", row("remove _ from it")), ("new_stories", STORIES.iter().map(|s| s.to_string()).collect()),
                ("show_list", ["show my shopping list", "shopping list please", "what is on the shopping list", "see the shopping list", "display shopping list", "my shopping list", "open the shopping list", "whole shopping list", "read me the shopping list", "shopping list now", "the shopping list", "shopping list?"].map(String::from).to_vec())];
            let rows: Vec<(&str, Vec<&str>)> = rows.iter().map(|(n, r)| (*n, r.iter().map(String::as_str).collect())).collect();
            lessons(&rows.iter().map(|(n, r)| (*n, r.as_slice())).collect::<Vec<_>>())
        } else if system.contains("just ran for the user") {
            "Done.".into()
        } else {
            builder_llm(system, text, &plan).unwrap_or_else(|| panic!("an unexpected question to the LLM: {system}"))
        }
    });
    let app = app(&net);
    let bot = app.call("create", json!({"purpose": "keep my shopping list, and show me new stories when I ask"})).unwrap();
    let id = bot["id"].as_str().unwrap().to_string();
    wait(&app, &id);
    app.call("confirm", json!({"id": id, "values": {}})).unwrap();
    let r = wait(&app, &id);
    assert_eq!(r["status"], "ready", "{}", texts(&r));
    let say = |text: &str| {
        app.call("send", json!({"id": id, "text": text})).unwrap();
        let r = wait(&app, &id);
        let d = last(&r)["data"].clone();
        (d["route"]["label"].as_str().unwrap().to_string(), d["route"]["sure"].as_bool().unwrap(), d["checked"].as_bool().unwrap(), d["final"].as_str().unwrap().to_string(), texts(&r))
    };
    let list = || app.harness().home.state(&id)["shopping_list"].clone();

    // The classifier is sure, and the LLM is asked as well. It wins.
    let (label, sure, checked, done, all) = say("add eggs to it");
    assert_eq!((label.as_str(), sure, checked, done.as_str()), ("add_item", true, true, "add_item"), "{all}");
    assert_eq!(list(), json!(["eggs"]));
    let (label, sure, checked, done, all) = say("remove eggs from it");
    assert_eq!((label.as_str(), sure, checked, done.as_str()), ("remove_item", true, true, "add_item"), "{all}");
    assert_eq!(list(), json!(["eggs", "eggs"]), "nothing was taken off");

    // That question gets more thought, and says what the bot is for.
    let asked = net.seen.lock().unwrap().iter().rev().filter(|r| r.url.ends_with("/chat/completions")).map(Request::json).find(|b| b["messages"][0]["content"].as_str().unwrap().starts_with("Pick the one option")).unwrap();
    assert_eq!(asked["reasoning_effort"], "medium");
    assert!(asked["messages"][0]["content"].as_str().unwrap().contains("The bot: Keeps a shopping list.\nOptions:\n- add_item"), "{asked}");

    // Reading the list, and fetching something while remembering what was shown, need no second look.
    for (text, action) in [("show my shopping list", "show_list"), ("new stories today", "new_stories")] {
        let (label, sure, checked, done, all) = say(text);
        assert_eq!((label.as_str(), sure, checked, done.as_str()), (action, true, false, action), "{all}");
    }
}

/// The user wants something else from a bot that is ready. Nothing changes before they confirm, and "cancel" undoes it all.
#[test]
fn a_finished_bot_is_changed_by_chat() {
    let net = Fake::new();
    stories(&net);
    let mut plan = stories_plan("/x");
    (plan["needs"], plan["actions"]) = (json!([]), json!([plan["actions"][0].clone()]));
    let mut other = plan.clone();
    other["summary"] = "Shows stories about Rust.".into();
    other["schedules"][0]["daily_at"] = "09:00".into();
    other["actions"][0]["steps"].as_array_mut().unwrap().push(json!({"kind": "llm", "instructions": "ok if it is about Rust", "output_fields": {"why": "one sentence"}}));
    let down = Arc::new(Mutex::new(false));
    let broken = down.clone();
    llm(&net, move |system, text| {
        if text.contains("USER_MESSAGE") {
            let said = text.contains("always only the rust ones") && text.contains("In other words: Show only stories about Rust");
            assert!(said || text.contains("every single time") || text.contains("list top stories, always"), "{text}");
            return if *broken.lock().unwrap() { "no".into() } else { json!({"reply": "It now keeps to Rust.", "plan": other}).to_string() };
        }
        if system.starts_with("You write one small") { return FETCH.replace("ctx.settings.limit", "5"); }
        if system.contains("a bot on the user's own computer") { return "CHANGE: Show only stories about Rust".into(); }
        if system.starts_with("Pick the one option") {
            assert!(system.contains("- change_bot: "), "{system}");
            return json!({"option": if text.contains("rust stories every single time") { "change_bot" } else { "llm_answer" }}).to_string();
        }
        if system.contains("just ran for the user") {
            assert!(system.contains("the one word CHANGE"), "{system}");
            return if text.contains("list top stories, always") { "CHANGE".into() } else { "Here they are.".into() };
        }
        builder_llm(system, text, &plan).unwrap()
    });
    let app = app(&net);
    let id = app.call("create", json!({"purpose": "show me the top stories"})).unwrap()["id"].as_str().unwrap().to_string();
    wait(&app, &id);
    app.call("confirm", json!({"id": id})).unwrap();
    let r = wait(&app, &id);
    assert_eq!(r["status"], "ready", "{}", texts(&r));
    let say = |text: &str| { app.call("send", json!({"id": id, "text": text})).unwrap(); wait(&app, &id) };
    let time = || app.call("bot", json!({"id": id})).unwrap()["plan"]["schedules"][0]["daily_at"].as_str().unwrap().to_string();
    let works = || app.harness().as_it_works(app.harness().home.load_bot(&id).unwrap());

    // A plan to confirm. Until then its schedule runs as before.
    let r = say("from now on always only the rust ones");
    assert_eq!((r["status"].as_str(), last(&r)["data"]["change"].as_bool()), (Some("awaiting_confirm"), Some(true)), "{}", texts(&r));
    assert_eq!((works().status, works().plan.unwrap().schedules[0].daily_at.as_deref()), (harness::models::Status::Ready, Some("08:00")));
    let r = say("cancel");
    assert_eq!((r["status"].as_str(), time().as_str()), (Some("ready"), "08:00"), "{}", texts(&r));
    assert!(last(&say("top stories please"))["text"].as_str().unwrap().contains("Here they are"));

    // Nothing to cancel, so nothing happens and nobody is asked.
    let asked = net.count("https://api.groq.com");
    assert!(last(&say("Cancel."))["text"].as_str().unwrap().contains("nothing to cancel"));
    assert_eq!(net.count("https://api.groq.com"), asked);

    // The LLM that chooses the option sees such a wish too, and so does the one that writes the answer when nobody chose before it.
    for wish in ["please, rust stories every single time", "list top stories, always the rust ones"] {
        say("top stories please");
        let r = say(wish);
        assert_eq!(r["status"], "awaiting_confirm", "{}", texts(&r));
        assert_eq!(say("cancel")["status"], "ready");
    }

    // No plan came out of it: it goes on as before, not as a failed bot.
    *down.lock().unwrap() = true;
    let r = say("from now on always only the rust ones");
    assert_eq!((r["status"].as_str(), time().as_str()), (Some("ready"), "08:00"), "{}", texts(&r));
    assert!(last(&r)["text"].as_str().unwrap().contains("so I work as before"), "{}", texts(&r));

    // Confirmed. The actions are the same, so nothing has to be learned again from the LLM.
    *down.lock().unwrap() = false;
    say("from now on always only the rust ones");
    let asked = net.seen.lock().unwrap().len();
    app.call("confirm", json!({"id": id})).unwrap();
    let r = wait(&app, &id);
    assert_eq!((r["status"].as_str(), time().as_str()), (Some("ready"), "09:00"), "{}", texts(&r));
    assert!(!net.seen.lock().unwrap()[asked..].iter().any(|r| r.url.ends_with("/chat/completions") && r.json().to_string().contains("A small fast model")));
    app.call("run", json!({"id": id, "action": "show_stories"})).unwrap();
    let text = last(&wait(&app, &id))["text"].as_str().unwrap().to_string();
    assert!(text.contains("Rust 2.0") && text.contains("Left out 1: Cats"), "{text}");
    assert!(!app.harness().home.bot_dir(&id).unwrap().join("scripts_before").exists());
}

const CODE: &str = "CBMiekFVX3lxTFAweFN5Qk1oUEYwYXFmaUJjMUdFSHVrWkFNWWprc1pmbnJPeldrMGpVbmpBbWl1VU5yYmZ1";

/// Links reach the user whole, and the LLM never sees their unreadable part. Requests under llm_answer are taken out, and
/// an answer that lacks a bracket is no reason to ask again.
#[test]
fn links_stay_whole_and_the_llm_is_asked_once() {
    let net = Fake::new();
    let link = format!("https://stories.example.com/read/{CODE}?oc=5");
    net.at("https://stories.example.com/top", reply(200, &json!([{"id": CODE, "title": "Rust 2.0", "link": link}])));
    let mut plan = stories_plan("/x");
    (plan["needs"], plan["actions"]) = (json!([]), json!([plan["actions"][0].clone()]));
    llm(&net, move |system, text| {
        if system.starts_with("You write one small") {
            return "```js\nfunction run(ctx, args, data) {\n  return {items: ctx.http.get('https://stories.example.com/top').check().json()};\n}\n```".into();
        }
        if system.starts_with("A bot has these actions") {
            let line = text.lines().find(|l| l.contains("could you pull up the stories for me")).unwrap_or_else(|| panic!("{text}"));
            return json!({"requests": [line.split(' ').next().unwrap().parse::<u32>().unwrap()]}).to_string();
        }
        if system.starts_with("A small fast model reads each message a user sends to a bot and picks one option. It learned") {
            let whole = json!({"examples": {"llm_answer": {"near": ["could you pull up the stories for me", "who writes these stories"]}, "show_stories": {"short": ["stories now"]}}}).to_string();
            return whole[..whole.len() - 1].into();
        }
        if system.contains("just ran for the user") {
            assert!(!text.contains(CODE) && text.contains("https://stories.example.com/read/~c1?oc=5"), "{text}");
            return "- [Rust 2.0](https://stories.example.com/read/~c1?oc=5)".into();
        }
        builder_llm(system, text, &plan).unwrap()
    });
    let app = app(&net);
    let id = app.call("create", json!({"purpose": "show me the top stories"})).unwrap()["id"].as_str().unwrap().to_string();
    wait(&app, &id);
    app.call("confirm", json!({"id": id})).unwrap();
    let r = wait(&app, &id);
    assert_eq!(r["status"], "ready", "{}", texts(&r));
    let more = net.seen.lock().unwrap().iter().filter(|r| r.url.ends_with("/chat/completions") && r.json()["messages"][0]["content"].as_str().unwrap().contains("It learned from example messages")).count();
    assert_eq!(more, 1);
    let examples = app.harness().home.load_bot(&id).unwrap().router.unwrap().examples;
    let has = |t: &str| examples.iter().any(|e| e.text == t);
    assert!(!has("could you pull up the stories for me") && has("who writes these stories") && has("stories now"));

    app.call("send", json!({"id": id, "text": "top stories please"})).unwrap();
    assert_eq!(last(&wait(&app, &id))["text"], format!("- [Rust 2.0]({link})"));
    app.call("run", json!({"id": id, "action": "show_stories"})).unwrap(); // the plain list, as after a scheduled run
    assert!(last(&wait(&app, &id))["text"].as_str().unwrap().contains(&link));
}

/// Two slips of small models that used to end a set-up: a script that only keeps a list is planned as one that writes outside
/// the bot, and the example messages for the router come back as broken JSON.
#[test]
fn a_list_bot_is_ready_in_spite_of_two_slips() {
    let net = Fake::new();
    let plan = json!({"summary": "Keeps a list.", "needs": [], "hosts": [], "schedules": [], "assumptions": [], "test_args": {"add_item": {"item": "milk"}, "remove_item": {"item": "milk"}}, "actions": [
        {"name": "add_item", "description": "The user wants something on the list", "args": [{"name": "item", "type": "string", "description": "The thing", "required": true}],
         "steps": [{"kind": "script", "file": "add_item.js", "effect": "write", "purpose": "Adds args.item to ctx.state key list. Items: id, title."}]},
        {"name": "remove_item", "description": "The user wants something off the list", "args": [{"name": "item", "type": "string", "description": "The thing", "required": true}],
         "steps": [{"kind": "script", "file": "remove_item.js", "effect": "write", "purpose": "Takes args.item off ctx.state key list. Items: id, title."}]}]});
    llm(&net, move |system, text| {
        if system.contains("A small fast model") {
            return "{\"instructions\": \"Which?\", \"examples\": {\"add_item\": [\"add \"milk\" now\", ".into();
        }
        if system.contains("You write one small JavaScript") {
            assert!(!text.contains("effect=\"write\""), "{text}");
            if text.contains("The file to write: remove_item.js") { // it fails when the test of the other action left nothing
                return "```js\nfunction run(ctx, args, data) {\n  const list = ctx.state.get('list', []);\n  if (!list.includes(args.item)) throw new Error('not on the list');\n  ctx.state.set('list', list.filter((t) => t !== args.item));\n  return {items: [{id: '1', title: args.item}]};\n}\n```".into();
            }
            return "```js\nfunction run(ctx, args, data) {\n  const list = [...ctx.state.get('list', []), args.item];\n  ctx.state.set('list', list);\n  return {items: list.map((t, i) => ({id: String(i), title: t}))};\n}\n```".into();
        }
        builder_llm(system, text, &plan).unwrap_or_else(|| json!({"option": "add_item"}).to_string())
    });
    let app = app(&net);
    let id = app.call("create", json!({"purpose": "keep my shopping list"})).unwrap()["id"].as_str().unwrap().to_string();
    let r = wait(&app, &id);
    assert_eq!(r["status"], "awaiting_confirm", "{}", texts(&r));
    app.call("confirm", json!({"id": id})).unwrap();
    let r = wait(&app, &id);
    assert_eq!(r["status"], "ready", "{}", texts(&r));
    assert!(app.harness().home.state(&id).is_empty(), "the test left something behind");
}
