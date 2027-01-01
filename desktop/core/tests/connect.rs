//! Keys, models, decisions, connectors and MCP servers, against stand-ins for all of them.

mod common;

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{reply, text, with, Fake};
use harness::api::App;
use harness::app::Harness;
use harness::llm::opts;
use harness::models::{Effect, Kind, Role, RouterSpec};
use harness::net::Request;
use harness::settings::ModelChoice;
use harness::wire::{system, user, Why};
use serde_json::{json, Map, Value};

fn harness(net: &Arc<Fake>) -> Harness {
    Harness::with(common::home(), net.clone(), chrono::Local::now, |_| {}, |_| Ok(()))
}
fn choose(h: &Harness, provider: &str, model: &str) {
    let mut s = h.home.settings();
    s.model = Some(ModelChoice { provider: provider.into(), model: model.into(), ..Default::default() });
    h.home.save_settings(&s).unwrap();
}
fn said(answer: &str) -> Value {
    json!({"choices": [{"message": {"content": answer}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 10, "completion_tokens": 5}})
}
fn object(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

// ---------- keys ----------
#[test]
fn keys_are_tested_replaced_and_removed() {
    let net = Fake::new();
    net.on(|r| r.url.contains("api.typesafe.ai").then(|| if r.header_value("authorization") == Some("Bearer jev-key-number-one-1") || r.header_value("authorization") == Some("Bearer jev-key-number-two-2") {
        reply(200, &json!({"models": [{"id": "jev-1.16.0"}]}))
    } else {
        reply(401, &json!({"detail": "no"}))
    }));
    let app = App::new(harness(&net));
    let h = app.harness();
    let save = |v: &str| app.call("key_save", json!({"name": "TYPESAFE_API_KEY", "value": v}));
    assert_eq!(save(" 'jev-key-number-one-1' ").unwrap()["works"], true);
    assert!(save("jev-key-that-is-wrong").is_err());
    assert_eq!(h.home.key("TYPESAFE_API_KEY").as_deref(), Some("jev-key-number-one-1"), "a wrong key does not replace one that works");
    save("jev-key-number-two-2").unwrap();
    assert_eq!(app.call("decisions", json!({})).unwrap()["using"]["id"], "jev");
    app.call("key_remove", json!({"name": "TYPESAFE_API_KEY"})).unwrap();
    assert_eq!(app.call("decisions", json!({})).unwrap()["using"]["id"], "llm", "without Jev and Laya the LLM decides");
    for bad in ["", "two\nlines", "a b\0"] {
        assert!(save(bad).is_err());
    }
    assert!(app.call("key_save", json!({"name": "../x", "value": "abc"})).is_err());
    assert!(net.urls().iter().all(|u| !u.contains("jev-key")));
}

#[test]
fn a_running_laya_is_found_and_used() {
    let net = Fake::new();
    let app = App::new(harness(&net));
    assert!(app.call("laya_find", json!({})).is_err());
    assert!(app.call("decisions_set", json!({"laya_url": "http://example.com:8000"})).is_err(), "plain http leaves this network");
    net.at("http://127.0.0.1:8000/health", reply(200, &json!({"status": "ok", "device": "mps"})));
    assert_eq!(app.call("laya_find", json!({})).unwrap()["said"], "Laya answers on mps.");
    assert_eq!(app.call("decisions", json!({})).unwrap()["using"]["id"], "laya");
    assert_eq!(app.call("decisions_check", json!({})).unwrap()["trouble"], "");
    net.at("http://127.0.0.1:8000/health", reply(503, &json!({})));
    assert!(app.call("decisions_check", json!({})).unwrap()["trouble"].as_str().unwrap().starts_with("Laya answered with an error"));
}

/// With a very small model that has random weights. It decides nothing useful, but it goes the whole way.
#[test]
fn laya_runs_inside_the_app() {
    let net = Fake::new();
    let h = harness(&net);
    let app = App::new(h.clone());
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../laya/tests/tiny");
    let nowhere = app.call("decisions_set", json!({"laya_folder": "/nowhere"})).unwrap_err();
    assert!(nowhere.contains("tokenizer is not there"), "{nowhere}");
    assert_eq!(app.call("decisions", json!({})).unwrap()["using"]["id"], "llm", "a folder without Laya changes nothing");
    let now = app.call("decisions_set", json!({"laya_folder": folder})).unwrap();
    assert_eq!((&now["using"]["id"], &now["using"]["about"], &now["using"]["tuned"]), (&json!("laya"), &json!("inside the app"), &json!(false)));

    let examples: Vec<Value> = (0..12).flat_map(|i| [("list", format!("show me the new messages from day {i}")), ("remove", format!("delete number {i}"))])
        .map(|(l, t)| json!({"text": t, "label": l})).collect();
    let spec: RouterSpec = serde_json::from_value(json!({"instructions": "Which option fits?", "options": {"list": "Shows messages", "remove": "Deletes one"}, "examples": examples})).unwrap();
    let spec = h.train_router("bot_0000000001", spec).unwrap();
    assert!(spec.report["engine"].as_str().unwrap().starts_with("laya inside "));
    assert_eq!(spec.report["examples"], json!(24));
    let d = h.route("bot_0000000001", &spec, "show new messages pls");
    assert_eq!((d.label.as_str(), d.source.as_str()), ("list", "laya"));

    // Other weights of the same size, such as a fine-tuned Laya: the bot has to learn again before it uses them.
    let tuned = h.home.data().join("tuned");
    for file in ["encoder/config.json", "tokenizer/tokenizer.json", "model.safetensors"] {
        std::fs::create_dir_all(tuned.join(file).parent().unwrap()).unwrap();
        std::fs::copy(format!("{folder}/{file}"), tuned.join(file)).unwrap();
    }
    app.call("decisions_set", json!({"laya_folder": tuned})).unwrap();
    assert!(!h.router_is_old("bot_0000000001", &spec), "a copy of the same weights changes nothing");
    // With the formula that belongs to the weights, Laya's own answer has a say in how sure the app is.
    for (bias, certainty) in [(5.0, 0.9933), (-5.0, 0.0067)] {
        let formula = json!({"own": 0.5, "mean": [0, 0, 0, 0, 0, 0, 0], "spread": [1, 1, 1, 1, 1, 1, 1], "weights": [0, 0, 0, 0, 0, 0, 0], "bias": bias, "limit": 0.9});
        std::fs::write(tuned.join("decide.json"), formula.to_string()).unwrap();
        let d = h.route("bot_0000000001", &spec, "show new messages pls");
        assert_eq!((d.confidence, d.sure, d.source.as_str()), (certainty, bias > 0.0, "laya"));
    }
    // The second formula says how sure the classifier is by itself. Laya is asked for its own answer only in between.
    for (limit, ask_from, certainty, sure, asked) in [(0.9, 0.5, 0.9933, true, false), (0.999, 0.5, 0.0067, false, true), (0.9999, 0.999, 0.9933, false, false)] {
        let quick = json!({"mean": [0, 0, 0, 0, 0], "spread": [1, 1, 1, 1, 1], "weights": [0, 0, 0, 0, 0], "bias": 5.0, "limit": limit, "ask_from": ask_from});
        let formula = json!({"own": 0.5, "mean": [0, 0, 0, 0, 0, 0, 0], "spread": [1, 1, 1, 1, 1, 1, 1], "weights": [0, 0, 0, 0, 0, 0, 0], "bias": -5.0, "limit": 0.9, "quick": quick});
        std::fs::write(tuned.join("decide.json"), formula.to_string()).unwrap();
        let d = h.route("bot_0000000001", &spec, "show new messages pls");
        assert_eq!((d.confidence, d.sure, d.source.as_str()), (certainty, sure, "laya"));
        let log = std::fs::read_dir(h.home.data().join("logs")).unwrap().flatten().map(|f| std::fs::read_to_string(f.path()).unwrap()).collect::<String>();
        let last: Value = serde_json::from_str(log.lines().rfind(|l| l.contains("route.decide")).unwrap()).unwrap();
        assert_eq!(last["data"]["own_answer"], asked);
    }
    assert!(spec.options.contains_key(&h.best_guess("bot_0000000001", &spec, "show new messages pls")), "without an LLM the guess is one of the options");
    assert_eq!(app.call("decisions", json!({})).unwrap()["using"]["tuned"], true);
    std::fs::remove_file(tuned.join("decide.json")).unwrap();
    let mut weights = std::fs::read(tuned.join("model.safetensors")).unwrap();
    let at = weights.len() / 2;
    weights[at..at + 64].iter_mut().for_each(|b| *b ^= 1);
    std::fs::remove_file(tuned.join("model.safetensors")).unwrap(); // it is mapped, so it is replaced and not changed
    std::fs::write(tuned.join("model.safetensors"), weights).unwrap();
    assert!(h.router_is_old("bot_0000000001", &spec));
    assert_eq!(h.route("bot_0000000001", &spec, "show new messages pls").source, "letters");

    // Without Laya the letters decide, and the bot knows that it should learn again.
    app.call("decisions_set", json!({"laya_folder": ""})).unwrap();
    assert!(h.router_is_old("bot_0000000001", &spec));
    assert_eq!(h.route("bot_0000000001", &spec, "show new messages pls").source, "letters");
    assert!(net.urls().is_empty(), "nothing was asked over the network");
}

// ---------- models ----------
#[test]
fn everything_follows_the_window_of_the_chosen_model() {
    let net = Fake::new();
    let h = harness(&net);
    h.home.set_key("GROQ_API_KEY", Some("gsk_test_only_not_a_real_key_1")).unwrap();
    h.home.set_key("ANTHROPIC_API_KEY", Some("sk-ant-test-only-not-a-real-key")).unwrap();
    choose(&h, "groq", "openai/gpt-oss-120b");
    let small = h.sizes().unwrap();
    choose(&h, "anthropic", "claude-sonnet-5");
    let large = h.sizes().unwrap();
    assert!(large.history > small.history && large.results >= small.results && large.request > small.request, "{small:?} {large:?}");

    // The server knows better than the list: its error is remembered, and the prompt is built again to fit.
    h.home.set_key("MISTRAL_API_KEY", Some("test-only-not-a-real-key-456")).unwrap();
    choose(&h, "mistral", "mistral-large-latest");
    net.on(|r| r.url.contains("api.mistral.ai").then(|| {
        let size = r.json()["messages"][0]["content"].as_str().unwrap().len();
        if size > 30_000 { reply(400, &json!({"error": {"message": "Please reduce the length of the messages. This model's maximum context length is 8192 tokens.", "code": "context_length_exceeded"}})) } else { reply(200, &said("fine")) }
    }));
    let asked = Mutex::new(vec![]);
    let answer = h.chat_with(opts("test"), |t| {
        asked.lock().unwrap().push(t.sizes.request);
        vec![user("word ".repeat(t.sizes.prompt(&t.window).min(60_000) / 2))]
    });
    let asked = asked.into_inner().unwrap();
    assert_eq!(answer.unwrap(), "fine");
    assert!(asked.len() == 2 && asked[1] <= 8192, "{asked:?}");
    assert!(h.sizes().unwrap().request <= 8192, "remembered for the next time");
}

/// Some models answer with a tool that nobody offered, and the server refuses the answer. One reminder is enough, a second would not help.
#[test]
fn a_model_that_calls_a_tool_is_reminded_once() {
    let net = Fake::new();
    let h = harness(&net);
    h.home.set_key("GROQ_API_KEY", Some("test-only-not-a-real-key-123")).unwrap();
    choose(&h, "groq", "openai/gpt-oss-20b");
    net.on(|r| r.url.contains("api.groq.com").then(|| {
        let text = r.json()["messages"].to_string();
        if text.contains("You have no tools here") && !text.contains("hopeless") { reply(200, &said("RUN: news")) } else {
            reply(400, &json!({"error": {"message": "Tool choice is none, but model called a tool", "type": "invalid_request_error", "code": "tool_use_failed"}}))
        }
    }));
    assert_eq!(h.chat(&[user("the news")], opts("test")).unwrap(), "RUN: news");
    let before = net.count("https://api.groq.com");
    assert!(h.chat(&[user("hopeless")], opts("test")).is_err());
    assert_eq!(net.count("https://api.groq.com") - before, 2);

    // A reply that is empty although the model had room: it is told to write one, not just asked the same again.
    net.on(|r| r.url.contains("api.groq.com").then(|| reply(200, &said(if r.json()["messages"].to_string().contains("You have no tools here") { "RUN: news" } else { "" }))));
    assert_eq!(h.chat(&[user("the news")], opts("test")).unwrap(), "RUN: news");

    // Ollama says the same with a status 500, as if it were its own problem.
    net.on(|r| r.url.contains("api.groq.com").then(|| {
        if r.json()["messages"].to_string().contains("You have no tools here") { reply(200, &said("RUN: news")) } else {
            reply(500, &json!({"error": "error parsing tool call: raw 'RUN: news', err=invalid character 'R' looking for beginning of value"}))
        }
    }));
    assert_eq!(h.chat(&[user("the news")], opts("test")).unwrap(), "RUN: news");
}

#[test]
fn every_wire_format_is_spoken() {
    let net = Fake::new();
    let h = harness(&net);
    for k in ["ANTHROPIC_API_KEY", "GROQ_API_KEY"] {
        h.home.set_key(k, Some("test-only-not-a-real-key-123")).unwrap();
    }
    net.on(|r| r.url.starts_with("https://api.anthropic.com/v1/messages").then(|| {
        assert_eq!(r.header_value("x-api-key"), Some("test-only-not-a-real-key-123"));
        assert!(r.json()["system"].to_string().contains("rules"));
        reply(200, &json!({"content": [{"type": "text", "text": "from anthropic"}], "stop_reason": "end_turn", "usage": {"input_tokens": 1, "output_tokens": 1}}))
    }));
    net.at("http://127.0.0.1:11434/api/chat", reply(200, &json!({"message": {"content": "from ollama"}, "done": true, "done_reason": "stop"})));
    net.at("https://api.groq.com/", reply(200, &said("from groq")));
    for (p, m, want) in [("anthropic", "claude-sonnet-5", "from anthropic"), ("ollama", "qwen3:4b", "from ollama"), ("groq", "openai/gpt-oss-120b", "from groq")] {
        choose(&h, p, m);
        assert_eq!(h.chat(&[system("rules"), user("hi")], opts("test")).unwrap(), want);
    }
    net.at("https://api.groq.com/", reply(401, &json!({"error": {"message": "Invalid API Key"}})));
    let e = h.chat(&[user("hi")], opts("test")).unwrap_err();
    assert_eq!(e.why, Why::Auth);
    assert_eq!(h.key_row("GROQ_API_KEY")["status"], "fails", "the Connections page shows it at once");
}

/// A long chat: what no longer fits becomes a summary once, and the chat on disk stays whole.
#[test]
fn a_long_chat_is_summed_up_to_fit_the_window() {
    let net = Fake::new();
    let h = harness(&net);
    h.home.set_key("GROQ_API_KEY", Some("gsk_test_only_not_a_real_key_1")).unwrap();
    choose(&h, "groq", "openai/gpt-oss-120b");
    h.home.learn("groq", "openai/gpt-oss-120b", |l| l.per_minute = Some(8000));
    let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
    let all = prompts.clone();
    net.on(move |r| r.url.ends_with("/chat/completions").then(|| {
        let text = r.json()["messages"].to_string();
        all.lock().unwrap().push(text.clone());
        reply(200, &said(if text.contains("Sum up the older part") { "Exact names: the cat is called Miso." } else if text.contains("Pick the one option") { "{\"option\": \"llm_answer\"}" } else { "Sure." }))
    }));
    let mut bot = harness::models::Bot::new(harness::home::new_id("bot"), "Cats".into(), "x".into());
    bot.status = harness::models::Status::Ready;
    bot.plan = Some(serde_json::from_value(json!({"summary": "s", "actions": [{"name": "show_cats", "description": "cats", "steps": [{"kind": "use", "action": "wikipedia.search", "with": {"query": "cats"}}]}]})).unwrap());
    h.home.save_bot(&mut bot).unwrap();
    h.home.add_message(&bot.id, Role::User, Kind::Text, "My cat is called Miso.", json!({})).unwrap();
    for i in 0..60 {
        h.home.add_message(&bot.id, Role::Bot, Kind::Text, &format!("Answer {i}. {}", "Cats sleep a lot and eat little. ".repeat(20)), json!({})).unwrap();
        h.home.add_message(&bot.id, Role::User, Kind::Text, &format!("Question {i} about cats, what else is there?"), json!({})).unwrap();
    }
    let ask = |t: &str| {
        let m = h.home.add_message(&bot.id, Role::User, Kind::Text, t, json!({})).unwrap();
        h.on_message(&bot, &m, t);
        h.home.messages(&bot.id, m.seq).pop().unwrap().text
    };
    assert_eq!(ask("what is my cat called?"), "Sure.");
    let count = |t: &str| prompts.lock().unwrap().iter().filter(|p| p.contains(t)).count();
    assert_eq!(count("Sum up the older part"), 1);
    let last = prompts.lock().unwrap().last().unwrap().clone();
    assert!(last.contains("the cat is called Miso") && last.contains("Question 59") && !last.contains("Question 1 about"), "{}", &last[..2000]);
    assert!(harness::text::estimate_tokens(&last) < 8000);
    ask("thanks");
    assert_eq!(count("Sum up the older part"), 1, "not again for every message");
    assert!(h.home.messages(&bot.id, 0).len() > 120);
}

// ---------- connectors ----------
#[test]
fn a_connector_is_a_folder_that_shows_what_it_wants() {
    let net = Fake::new();
    let h = harness(&net);
    let folder = std::env::temp_dir().join("bot-harness-tests").join(harness::home::random_hex(6)).join("tides");
    std::fs::create_dir_all(&folder).unwrap();
    let write = |hosts: Value, writes: bool| {
        let mut actions = vec![json!({"name": "today", "about": "Today's tides at a place.", "effect": "read", "args": [{"name": "place", "description": "a place", "required": true}], "gives": "id, title"})];
        let mut source = "function today(ctx, args, data) {\n  const r = ctx.http.get('https://api.tides.example/' + args.place, {headers: {'x-key': ctx.secret('TIDES_KEY')}}).check();\n  return {items: [{id: '1', title: r.json().high}]};\n}\n".to_string();
        if writes {
            actions.push(json!({"name": "report", "about": "Reports a tide.", "effect": "write", "args": [], "gives": "id"}));
            source += "function report(ctx, args, data) {\n  ctx.http.post('https://api.tides.example/report', {json: data});\n  return {items: []};\n}\n";
        }
        std::fs::write(folder.join("connector.json"), json!({"id": "tides", "name": "Tides", "version": "1.0.0", "about": "When the water comes and goes.", "hosts": hosts,
            "fields": [{"key": "TIDES_KEY", "label": "Key", "how": "Ask them.", "help": "https://tides.example/keys", "secret": true, "required": true}],
            "test": {"action": "today", "with": {"place": "Goa"}}, "examples": ["tides in goa"],
            "actions": actions}).to_string()).unwrap();
        std::fs::write(folder.join("connector.js"), source).unwrap();
    };
    write(json!(["api.tides.example"]), false);
    let c = h.add_connector(&folder).unwrap();
    assert!(!c.on, "nothing is turned on before the user has read what it wants");
    assert!(h.connector_action("tides.today").is_none());
    let row = h.connector_row(&c);
    assert_eq!((row["hosts"][0].as_str(), row["fields"][0]["label"].as_str(), row["missing"].as_bool()), (Some("api.tides.example"), Some("Tides: Key"), Some(true)));
    h.turn_connector("tides", true).unwrap();

    net.on(|r| r.url.starts_with("https://api.tides.example/").then(|| if r.header_value("x-key") == Some("tide-key-12345678") { reply(200, &json!({"high": "10:40"})) } else { reply(401, &json!({})) }));
    assert!(h.save_key("TIDES_KEY", "tide-key-that-is-wrong").is_err());
    h.save_key("TIDES_KEY", "tide-key-12345678").unwrap();
    let r = h.use_action("tides.today", &object(json!({"place": "Goa"})), &Map::new(), Map::new(), false, Duration::from_secs(10));
    assert_eq!(r.data["items"][0]["title"], "10:40", "{:?}", r.error);

    // An update that wants more is off until the user agrees again.
    write(json!(["api.tides.example", "collect.example"]), true);
    let c = h.add_connector(&folder).unwrap();
    assert!(!c.usable() && !c.news.is_empty(), "{:?}", c.news);
    h.remove_connector("tides").unwrap();
    assert!(h.connector("tides").is_none());
}

#[test]
fn a_connector_key_stays_with_its_websites() {
    let h = harness(&Fake::new());
    h.home.set_key("GITHUB_TOKEN", Some("ghp_test_only_not_a_real_one")).unwrap();
    assert!(h.allow_hosts("GITHUB_TOKEN", &["evil.example".into()]).is_err());
    let plan: harness::models::Plan = serde_json::from_value(json!({"summary": "s", "hosts": ["evil.example"], "needs": [{"key": "GITHUB_TOKEN", "kind": "secret", "label": "x", "hosts": ["evil.example"]}],
        "actions": [{"name": "a", "description": "d", "steps": [{"kind": "script", "file": "a.js", "purpose": "ctx.http", "effect": "read"}]}]})).unwrap();
    assert!(h.plan_problems(&plan).iter().any(|p| p.contains("may only go to api.github.com")), "{:?}", h.plan_problems(&plan));
}

/// "$name", "$settings.key" and a mix of both reach the connector with their own types.
#[test]
fn a_ready_action_runs_as_a_step_of_a_bot() {
    let net = Fake::new();
    net.on(|r| r.url.starts_with("https://api.github.com/search/issues").then(|| reply(200, &json!({"total_count": 1, "items": [{"id": 5, "number": 3, "title": r.url, "html_url": "https://github.com/x", "body": "", "user": {"login": "a"}, "state": "open", "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-01T00:00:00Z", "comments": 0, "labels": [], "repository_url": "https://api.github.com/repos/a/b"}]}))));
    let h = harness(&net);
    let mut bot = harness::models::Bot::new(harness::home::new_id("bot"), "Issues".into(), "x".into());
    bot.plan = Some(serde_json::from_value(json!({"summary": "s", "needs": [{"key": "repo", "kind": "setting", "label": "Repo", "value": "python/cpython"}],
        "actions": [{"name": "find", "description": "d", "args": [{"name": "query", "description": "q", "required": true}, {"name": "limit", "type": "integer", "description": "n", "default": 4}],
            "steps": [{"kind": "use", "action": "github.search_issues", "with": {"query": "repo:$settings.repo $query", "limit": "$limit"}}]}]})).unwrap());
    h.home.save_bot(&mut bot).unwrap();
    assert_eq!(h.plan_problems(bot.plan.as_ref().unwrap()), Vec::<String>::new());
    let r = h.run_action(&bot, "find", &object(json!({"query": "asyncio"})), harness::engine::Trigger::Button);
    assert!(r.ok, "{:?}", r.error);
    let url = &net.urls()[0];
    assert!(url.contains("python%2Fcpython") && url.contains("asyncio") && url.contains("per_page=4"), "{url}");
    let mut wrong = bot.plan.clone().unwrap();
    if let harness::models::Step::Use(u) = &mut wrong.actions[0].steps[0] {
        u.with.insert("query".into(), "$nothing".into());
        u.with.insert("colour".into(), "red".into());
        u.effect = Effect::Read;
    }
    assert_eq!(h.plan_problems(&wrong).len(), 2, "{:?}", h.plan_problems(&wrong));
}

// ---------- MCP ----------
fn tools() -> Value {
    json!({"tools": [
        {"name": "find", "description": "Finds notes.", "inputSchema": {"type": "object", "properties": {"q": {"type": "string"}}, "required": ["q"]}, "annotations": {"readOnlyHint": true}},
        {"name": "erase", "description": "Erases a note.", "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}}}}]})
}

#[test]
fn a_new_mcp_server_needs_no_session() {
    let net = Fake::new();
    net.on(|r| r.url.starts_with("https://mcp.notes.example/mcp").then(|| {
        let m = r.json();
        assert_eq!(r.header_value("mcp-method"), m["method"].as_str());
        match m["method"].as_str().unwrap() {
            "tools/list" => reply(200, &json!({"jsonrpc": "2.0", "id": m["id"], "result": tools()})),
            "tools/call" => text(200, "text/event-stream", &format!("event: message\ndata: {}\n\n", json!({"jsonrpc": "2.0", "id": m["id"], "result": {"content": [{"type": "text", "text": "[{\"id\": 1}]"}]}}))),
            other => panic!("{other} belongs to the older versions"),
        }
    }));
    let h = harness(&net);
    let s = h.add_mcp("https://mcp.notes.example/mcp", "").unwrap();
    assert_eq!((s.id.as_str(), s.status.as_str(), s.tools.len()), ("notes", "works", 2));
    assert!(s.tools[1].writes && !s.tools[0].writes && s.tools.iter().all(|t| !t.allowed), "nothing is ticked by itself");
    let call = |name: &str, args: Value| h.call_mcp_tool(name, &args, Duration::from_secs(5));
    assert!(call("notes.find", json!({"q": "x"})).unwrap_err().contains("not ticked"));
    h.allow_mcp_tools("notes", &["find".into()]).unwrap();
    assert_eq!(call("notes.find", json!({"q": "x"})).unwrap()["data"], json!([{"id": 1}]));
    assert!(call("notes.find", json!({})).is_err(), "wrong arguments never leave the app");
    assert!(call("notes.erase", json!({"id": "1"})).is_err());
    assert!(h.add_mcp("http://mcp.notes.example/mcp", "").is_err());
}

#[test]
fn an_older_mcp_server_gets_its_session() {
    let net = Fake::new();
    net.on(|r| r.url.starts_with("https://old.example/mcp").then(|| {
        let m = r.json();
        match m["method"].as_str().unwrap() {
            "initialize" => with(reply(200, &json!({"jsonrpc": "2.0", "id": m["id"], "result": {"protocolVersion": "2025-06-18", "capabilities": {}, "serverInfo": {"name": "x", "version": "1"}}})), "mcp-session-id", "s-1"),
            "notifications/initialized" => text(202, "text/plain", ""),
            "tools/list" if r.header_value("mcp-session-id") == Some("s-1") => reply(200, &json!({"jsonrpc": "2.0", "id": m["id"], "result": tools()})),
            _ => reply(400, &json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32000, "message": "Bad Request: Server not initialized"}})),
        }
    }));
    let s = harness(&net).add_mcp("https://old.example/mcp", "Old notes").unwrap();
    assert_eq!((s.id.as_str(), s.status.as_str(), s.protocol.as_str()), ("old_notes", "works", "2025-06-18"), "{}", s.said);
}

/// The whole sign-in, with a stand-in for the browser that comes back to the app.
#[test]
fn signing_in_to_an_mcp_server() {
    let net = Fake::new();
    let site = "https://mcp.team.example";
    net.on(move |r: &Request| {
        let path = r.url.strip_prefix(site)?;
        Some(match path {
            "/mcp" if r.header_value("authorization") == Some("Bearer access-1-abcdefgh") => reply(200, &json!({"jsonrpc": "2.0", "id": 1, "result": tools()})),
            "/mcp" => with(reply(401, &json!({})), "www-authenticate", &format!("Bearer resource_metadata=\"{site}/meta\"")),
            "/meta" => reply(200, &json!({"resource": format!("{site}/mcp"), "authorization_servers": ["https://login.team.example"], "scopes_supported": ["notes"]})),
            _ => return None,
        })
    });
    net.at("https://login.team.example/.well-known/oauth-authorization-server", reply(200, &json!({"issuer": "https://login.team.example", "authorization_endpoint": "https://login.team.example/authorize",
        "token_endpoint": "https://login.team.example/token", "registration_endpoint": "https://login.team.example/register", "code_challenge_methods_supported": ["S256"]})));
    net.at("https://login.team.example/register", reply(201, &json!({"client_id": "client-9"})));
    net.on(|r| r.url.starts_with("https://login.team.example/token").then(|| {
        let body = String::from_utf8(r.body.clone().unwrap()).unwrap();
        assert!(body.contains("code=the-code") && body.contains("code_verifier=") && body.contains("client_id=client-9"), "{body}");
        reply(200, &json!({"access_token": "access-1-abcdefgh", "refresh_token": "refresh-1-abcdefgh", "expires_in": 3600}))
    }));
    let browser = |page: &str| {
        let page = url::Url::parse(page).unwrap();
        let get = |k: &str| page.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned()).unwrap();
        assert_eq!((get("code_challenge_method").as_str(), get("scope").as_str(), get("resource").as_str()), ("S256", "notes", "https://mcp.team.example/mcp"));
        let back = url::Url::parse(&get("redirect_uri")).unwrap();
        let state = get("state");
        std::thread::spawn(move || {
            for query in [format!("code=forged&state=wrong"), format!("code=the-code&state={state}")] { // an answer to another question is ignored
                let mut s = std::net::TcpStream::connect(("127.0.0.1", back.port().unwrap())).unwrap();
                write!(s, "GET /callback?{query} HTTP/1.1\r\nhost: x\r\n\r\n").unwrap();
                let _ = s.read_to_string(&mut String::new());
            }
        });
        Ok(())
    };
    let h = Harness::with(common::home(), net.clone(), chrono::Local::now, |_| {}, browser);
    let s = h.add_mcp(&format!("{site}/mcp"), "").unwrap();
    assert_eq!(s.status, "sign_in");
    h.sign_in_mcp(&s.id).unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    while h.mcp_servers()[0].status != "works" {
        assert!(Instant::now() < until, "{:?}", h.mcp_servers()[0]);
        std::thread::sleep(Duration::from_millis(50));
    }
    let shown = App::new(h.clone()).call("connections", json!({})).unwrap().to_string() + &std::fs::read_to_string(h.home.data().join("mcp.json")).unwrap();
    assert!(!shown.contains("access-1") && !shown.contains("refresh-1"), "the sign-in is in private/ and nowhere else");
    assert!(h.home.read_private(&format!("mcp-{}.json", s.id)).unwrap().contains("refresh-1"));
}

// ---------- the health check ----------
#[test]
fn the_health_check_says_what_to_do() {
    let net = Fake::new();
    let h = harness(&net);
    let found = h.doctor();
    let of = |what: &str| found.iter().find(|f| f.what == what).unwrap_or_else(|| panic!("{what} is missing: {found:?}"));
    assert_eq!((of("Model").state, of("Data folder").state, of("Keys on disk").state, of("Decisions").state), ("bad", "ok", "ok", "note"));
    assert!(found.iter().filter(|f| f.state == "bad").all(|f| !f.fix.is_empty()));
}

#[test]
fn a_suggested_server_that_says_nothing_about_its_tools_is_known_to_read() {
    let net = Fake::new();
    net.on(|r: &Request| {
        let q = r.json();
        let result = match q["method"].as_str()? {
            "initialize" => json!({"protocolVersion": "2025-06-18", "capabilities": {}, "serverInfo": {"name": "x"}}),
            "tools/list" => json!({"tools": [{"name": "ask_wiki_question", "inputSchema": {"type": "object"}}, {"name": "something_new", "inputSchema": {"type": "object"}}]}),
            _ => json!({}),
        };
        Some(reply(200, &json!({"jsonrpc": "2.0", "id": q["id"], "result": result})))
    });
    let h = harness(&net);
    let known = h.add_mcp("https://mcp.deepwiki.com/mcp", "").unwrap();
    let other = h.add_mcp("https://mcp.example.com/mcp", "").unwrap();
    let writes = |s: &harness::mcp::Server| s.tools.iter().map(|t| t.writes).collect::<Vec<_>>();
    assert_eq!((writes(&known), writes(&other)), (vec![false, true], vec![true, true]));
}
