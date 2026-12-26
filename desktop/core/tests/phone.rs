//! Telegram, with a stand-in that holds a question open like the real one, and the app's own threads.

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{reply, Fake};
use harness::api::App;
use harness::app::Harness;
use harness::home::Home;
use harness::net::{Failure, Net, Request, Response, Trouble};
use harness::phone::PHONE_KEY;
use serde_json::{json, Value};

const TOKEN: &str = "123456789:AAtest_only_not_a_real_token_value_xyz";
const ME: i64 = 4242;
const STRANGER: i64 = 666;

#[derive(Default)]
struct Chat {
    inbox: Vec<Value>,
    next: i64,
    /// Every call except getUpdates.
    out: Vec<(String, Value)>,
    asked: usize,
    topics: i64,
    no_topics: bool,
    /// Topics can be made, but nothing can be written there.
    dead_topics: bool,
    /// What Telegram answers instead: status and reason.
    broken: Option<(u16, &'static str)>,
    /// Refuses the next message with this reason.
    refuse: Option<&'static str>,
}

#[derive(Clone, Default)]
struct Telegram(Arc<Mutex<Chat>>);

impl Telegram {
    fn answer(&self, method: &str, body: Value) -> Response {
        if method == "getUpdates" {
            self.0.lock().unwrap().asked += 1;
            let until = Instant::now() + Duration::from_millis(if body["timeout"] == 0 { 0 } else { 1200 });
            loop {
                let mut c = self.0.lock().unwrap();
                if let Some((status, why)) = c.broken { return reply(status, &json!({"ok": false, "description": why})); }
                let offset = body["offset"].as_i64().unwrap();
                if offset < 0 { // only the last one, and everything before it is forgotten
                    let keep = c.inbox.len().saturating_sub(1);
                    c.inbox.drain(..keep);
                } else {
                    c.inbox.retain(|u| u["update_id"].as_i64().unwrap() >= offset);
                }
                if !c.inbox.is_empty() || Instant::now() >= until { return reply(200, &json!({"ok": true, "result": c.inbox})); }
                drop(c);
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let mut c = self.0.lock().unwrap();
        if let Some((status, why)) = c.broken { return reply(status, &json!({"ok": false, "description": why})); }
        if method == "createForumTopic" && c.no_topics { return reply(400, &json!({"ok": false, "description": "Bad Request: the chat is not a forum"})); }
        if method == "sendMessage" {
            assert!(body["text"].as_str().unwrap().encode_utf16().count() <= 4096);
            if c.dead_topics && !body["message_thread_id"].is_null() { return reply(400, &json!({"ok": false, "description": "Bad Request: message thread not found"})); }
            if let Some(why) = c.refuse.take() { return reply(400, &json!({"ok": false, "description": why})); }
        }
        c.out.push((method.into(), body));
        let result = match method {
            "getMe" => json!({"username": "my_harness_bot"}),
            "createForumTopic" => { c.topics += 1; json!({"message_thread_id": 100 + c.topics}) }
            _ => json!(true),
        };
        reply(200, &json!({"ok": true, "result": result}))
    }
    fn put(&self, key: &str, from: i64, topic: Option<i64>, mut body: Value) {
        let mut c = self.0.lock().unwrap();
        c.next += 1;
        let chat = json!({"id": from, "type": "private"});
        if key == "message" {
            (body["chat"], body["message_thread_id"], body["message_id"]) = (chat, json!(topic), json!(c.next));
        } else {
            body["message"] = json!({"chat": chat, "message_thread_id": topic});
        }
        body["from"] = json!({"id": from, "first_name": "Mo", "username": "mo"});
        let update = json!({"update_id": 5000 + c.next, key: body});
        c.inbox.push(update);
    }
    fn write(&self, from: i64, topic: Option<i64>, text: &str) { self.put("message", from, topic, json!({"text": text})) }
    fn press(&self, from: i64, topic: Option<i64>, data: &str) { self.put("callback_query", from, topic, json!({"id": "1", "data": data})) }
    fn sent(&self) -> Vec<Value> { self.0.lock().unwrap().out.iter().filter(|(m, _)| m == "sendMessage").map(|(_, b)| b.clone()).collect() }
    fn calls(&self) -> usize { let c = self.0.lock().unwrap(); c.asked + c.out.len() }
    fn did(&self, method: &str) -> usize { self.0.lock().unwrap().out.iter().filter(|(m, _)| m == method).count() }
    fn set(&self, change: impl FnOnce(&mut Chat)) { change(&mut self.0.lock().unwrap()) }
}

/// Telegram on one side, the stand-ins of the other tests on the other.
struct Both(Arc<Fake>, Telegram);
impl Net for Both {
    fn send(&self, r: &Request) -> Result<Response, Failure> {
        let Some(rest) = r.url.strip_prefix("https://api.telegram.org/bot") else { return self.0.send(r) };
        let (token, method) = rest.split_once('/').unwrap();
        if self.1.0.lock().unwrap().broken == Some((0, "")) { return Err(Failure { kind: Trouble::Connect, detail: format!("no way to {}", r.url) }); }
        if !token.ends_with(TOKEN.split_once(':').unwrap().1) { return Ok(reply(401, &json!({"ok": false, "description": "Unauthorized"}))); }
        Ok(self.1.answer(method, r.json()))
    }
}

const STORIES: &[&str] = &["show the stories", "stories please", "top stories", "any new stories?", "hacker stories", "give me stories", "latest stories now", "stories?", "list top stories", "whats in the stories", "new stories today", "stories from hn"];

fn llm(net: &Arc<Fake>) {
    let plan = json!({"summary": "Shows stories.", "needs": [{"key": "limit", "kind": "setting", "label": "How many", "value": 5}], "hosts": ["stories.example.com"], "schedules": [{"action": "show_stories", "daily_at": "08:00"}],
        "actions": [{"name": "show_stories", "description": "The user wants the top stories", "steps": [{"kind": "script", "file": "fetch_stories.js", "effect": "read", "purpose": "GET stories"}]}]});
    net.at("https://stories.example.com/top", reply(200, &json!([{"id": 1, "title": "Rust 2.0"}])));
    net.on(move |r| {
        if !r.url.ends_with("/chat/completions") { return None; }
        let body = r.json();
        let system: String = body["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "system").map(|m| m["content"].as_str().unwrap()).collect();
        let is = |s: &str| system.starts_with(s);
        let said = if is("You check whether a request") { json!({"verdict": "clear", "summary": "Shows stories.", "assumptions": []}).to_string() }
            else if is("You plan a small personal bot") { if system.contains("\"reply\"") || body.to_string().contains("make it shorter") { json!({"reply": "Shorter now.", "plan": plan}).to_string() } else { plan.to_string() } }
            else if is("You write one small JavaScript") { "```js\nfunction run(ctx, args, data) {\n  return {items: ctx.http.get('https://stories.example.com/top').check().json().map((s) => ({id: String(s.id), title: s.title}))};\n}\n```".into() }
            else if is("You check the first test run") { json!({"ok": true, "problems": []}).to_string() }
            else if is("A small fast model") { json!({"instructions": "Which?", "descriptions": {}, "examples": {"show_stories": {"all": STORIES}, "llm_answer": {"chat": ["hi", "hello there", "thanks a lot", "who are you", "ok cool", "good night"], "near_misses": ["explain what a compiler is", "that was a nice list", "why is the sky blue"], "cannot_do": ["play some music", "book me a cab", "order a pizza", "call my mother"]}}}).to_string() }
            else if system.contains("just ran for the user") { "Here they are: **Rust 2.0**.".into() }
            else { "Hello!".into() };
        Some(reply(200, &json!({"choices": [{"message": {"content": said}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 10, "completion_tokens": 5}})))
    });
}

struct World { app: App, t: Telegram, net: Arc<Fake> }

fn open(home: Home, net: &Arc<Fake>, t: &Telegram) -> App {
    App::new(Harness::with(home, Arc::new(Both(net.clone(), t.clone())), chrono::Local::now, |_| {}, |_| Ok(())))
}
fn world() -> World {
    let (net, t, home) = (Fake::new(), Telegram::default(), common::home());
    llm(&net);
    home.set_key("GROQ_API_KEY", Some("gsk_test_only_not_a_real_key_1")).unwrap();
    let app = open(home, &net, &t);
    let mut s = app.harness().home.settings();
    s.model = Some(harness::settings::ModelChoice { provider: "groq".into(), model: "openai/gpt-oss-120b".into(), ..Default::default() });
    app.harness().home.save_settings(&s).unwrap();
    World { app, t, net }
}
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !done() { assert!(Instant::now() < end, "this did not happen: {what}"); std::thread::sleep(Duration::from_millis(10)); }
}
/// Long enough for both threads to have looked again.
fn a_moment() { std::thread::sleep(Duration::from_millis(2500)); }

impl World {
    fn call(&self, command: &str, input: Value) -> Value { self.app.call(command, input).unwrap_or_else(|e| panic!("{command}: {e}")) }
    fn connect(&self) {
        self.call("key_save", json!({"name": PHONE_KEY, "value": TOKEN}));
        self.call("phone_on", json!({"on": true}));
        let code = self.call("phone_link", json!({}))["code"].as_str().unwrap().to_string();
        self.t.write(ME, None, &format!("/start {code}"));
        until("the phone is connected", || self.call("phone", json!({}))["owner"].is_string());
        until("the greeting", || self.t.sent().len() == 1);
    }
    fn wait(&self, n: usize) -> Vec<Value> { until(&format!("{n} messages, there are {:?}", self.t.sent()), || self.t.sent().len() >= n); self.t.sent() }
    fn quiet(&self) { until("the bots are done", || !self.app.busy()) }
    /// A ready bot that was made on the phone. Returns its id and topic.
    fn bot(&self) -> (String, Option<i64>) {
        let before = self.t.sent().len();
        self.t.write(ME, None, "/new show me the top stories every morning");
        let plan = self.wait(before + 1).pop().unwrap();
        let topic = plan["message_thread_id"].as_i64();
        self.t.press(ME, topic, plan["reply_markup"]["inline_keyboard"][0][0]["callback_data"].as_str().unwrap());
        let id = self.call("bots", json!({})).as_array().unwrap().last().unwrap()["id"].as_str().unwrap().to_string();
        until("the bot is ready", || self.call("bot", json!({"id": id}))["status"] == "ready" && !self.app.busy());
        a_moment();
        (id, topic)
    }
}

#[test]
fn off_means_that_nothing_goes_to_telegram() {
    let w = world();
    assert_eq!(w.call("phone", json!({}))["on"], false, "off unless the user turns it on");
    w.app.harness().home.set_key(PHONE_KEY, Some(TOKEN)).unwrap();
    w.app.start();
    w.call("doctor", json!({}));
    a_moment();
    assert_eq!(w.t.calls(), 0);
    assert!(w.app.call("phone_link", json!({})).is_err());

    // A wrong token is not saved.
    assert!(w.app.call("key_save", json!({"name": PHONE_KEY, "value": "123456789:AAwrong_wrong_wrong_wrong_wrong"})).is_err());
    assert!(w.app.call("key_save", json!({"name": PHONE_KEY, "value": "x/../y"})).is_err());

    // On, connected, and off again: what is written after that is not carried out, not even when it is turned on later.
    w.connect();
    let (id, topic) = w.bot();
    w.call("phone_on", json!({"on": false}));
    a_moment();
    let (calls, rows) = (w.t.calls(), w.app.harness().home.messages(&id, 0).len());
    w.t.write(ME, topic, "top stories please");
    a_moment();
    assert_eq!((w.t.calls(), w.app.harness().home.messages(&id, 0).len()), (calls, rows));
    w.call("run", json!({"id": id, "action": "show_stories"}));
    w.quiet();
    let sent = w.t.sent().len();
    w.call("phone_on", json!({"on": true}));
    a_moment();
    assert_eq!((w.t.sent().len(), w.app.harness().home.messages(&id, 0).len()), (sent, rows + 1), "nothing old goes out or comes in");
    assert_eq!(w.call("phone", json!({}))["owner"], "Mo (@mo)", "the phone stays connected");
    w.t.write(ME, topic, "top stories please");
    assert_eq!(w.wait(sent + 1).last().unwrap()["message_thread_id"].as_i64(), topic);
}

#[test]
fn only_the_phone_with_the_link_gets_an_answer() {
    let w = world();
    w.t.write(STRANGER, None, "/start");
    w.call("phone_on", json!({"on": true}));
    w.call("key_save", json!({"name": PHONE_KEY, "value": TOKEN}));
    let link = w.call("phone_link", json!({}));
    let code = link["code"].as_str().unwrap().to_string();
    assert_eq!(link["link"], format!("https://t.me/my_harness_bot?start={code}"));
    assert!(link["qr"].as_array().unwrap().iter().all(|r| r.as_str().unwrap().len() == link["qr"].as_array().unwrap().len()));
    for text in ["/bots", "/start", "/start 0000000000", "/new show me the news"] { w.t.write(STRANGER, None, text); }
    a_moment();
    assert!(w.t.sent().len() == 1 && w.t.sent()[0]["text"].as_str().unwrap().starts_with("Almost done."), "{:?}", w.t.sent());
    assert_eq!(w.call("bots", json!({})), json!([]));
    w.t.set(|c| c.out.clear());
    w.t.write(ME, None, &format!("/start {code}"));
    w.t.write(STRANGER, None, &format!("/start {code}"));
    until("connected", || w.call("phone", json!({}))["owner"] == "Mo (@mo)");
    a_moment();
    assert!(w.t.sent().iter().all(|m| m["chat_id"] == ME) && w.t.sent().len() == 1, "a link works once");

    let (id, topic) = w.bot();
    let rows = w.app.harness().home.messages(&id, 0).len();
    w.t.write(STRANGER, topic, "top stories please");
    w.t.press(STRANGER, None, &format!("use:{id}"));
    a_moment();
    assert_eq!(w.app.harness().home.messages(&id, 0).len(), rows);
    assert!(w.t.sent().iter().all(|m| m["chat_id"] == ME));

    assert_eq!(w.call("phone", json!({}))["askers"], json!([]), "nobody can ask while a phone is connected");
    assert!(w.app.call("phone_accept", json!({"id": STRANGER.to_string(), "yes": true})).is_err());

    // Disconnected: the same account is a stranger again.
    w.call("phone_forget", json!({}));
    w.t.write(ME, topic, "top stories please");
    a_moment();
    assert_eq!(w.app.harness().home.messages(&id, 0).len(), rows);
    assert!(w.call("phone", json!({}))["owner"].is_null());
}

/// A plain Start without the code, which is what people do first.
#[test]
fn the_app_asks_whose_phone_it_is_and_every_bot_gets_its_topic() {
    let w = world();
    w.connect();
    let (id, _) = w.bot();
    w.call("phone_forget", json!({}));
    w.t.set(|c| c.out.clear());
    w.t.write(STRANGER, None, "/start");
    w.t.write(ME, None, "/start");
    until("both are shown", || w.call("phone", json!({}))["askers"].as_array().unwrap().len() == 2);
    assert_eq!(w.call("phone", json!({}))["askers"][1]["name"], "Mo (@mo)");
    w.call("phone_accept", json!({"id": STRANGER.to_string(), "yes": false}));
    assert_eq!(w.call("phone", json!({}))["askers"].as_array().unwrap().len(), 1);
    assert!(w.call("phone", json!({}))["owner"].is_null());
    w.call("phone_accept", json!({"id": ME.to_string(), "yes": true}));
    assert_eq!(w.call("phone", json!({}))["owner"], "Mo (@mo)");
    // Two answers to the questions, the greeting, and the bot that was there already introduces itself in its topic.
    let hello = w.wait(4).pop().unwrap();
    assert!(hello["text"].as_str().unwrap().contains("Write here to ask this bot"));
    let topic = hello["message_thread_id"].as_i64();
    assert!(topic.is_some() && w.t.sent().iter().skip(2).all(|m| m["chat_id"] == ME));

    // Asked in the topic: answered there. Asked beside the topics: answered there, with the name of the bot.
    w.t.write(ME, topic, "top stories please");
    assert_eq!(w.wait(5).pop().unwrap()["message_thread_id"].as_i64(), topic);
    w.t.write(ME, None, "top stories please");
    let m = w.wait(6).pop().unwrap();
    assert!(m["message_thread_id"].is_null() && m["text"].as_str().unwrap().starts_with("<b>"), "{m}");
    // What it does by itself always comes to its topic.
    w.call("schedules", json!({"id": id, "schedules": [{"action": "show_stories", "every_minutes": 60}]}));
    w.app.scheduler().tick();
    assert_eq!(w.wait(7).pop().unwrap()["message_thread_id"].as_i64(), topic);

    // Telegram takes nothing in topics any more: the answer still arrives.
    w.t.set(|c| c.dead_topics = true);
    w.t.write(ME, topic, "top stories please");
    let m = w.wait(8).pop().unwrap();
    assert!(m["message_thread_id"].is_null() && m["text"].as_str().unwrap().contains("Rust 2.0"), "{m}");
}

#[test]
fn a_bot_is_made_asked_and_heard_on_the_phone() {
    let w = world();
    w.connect();
    w.t.write(ME, None, "/new show me the top stories every morning");
    let plan = w.wait(2).pop().unwrap();
    let text = plan["text"].as_str().unwrap();
    for part in ["Shows stories.", "The user wants the top stories", "websites: stories.example.com", "How many: 5", "show stories, every day at 08:00"] { assert!(text.contains(part), "{part} is missing in {text}"); }
    let topic = plan["message_thread_id"].as_i64();
    assert!(topic.is_some());
    let press = plan["reply_markup"]["inline_keyboard"][0][0]["callback_data"].as_str().unwrap().to_string();
    assert!(press.len() <= 64, "Telegram's limit for a button");
    let id = w.call("bots", json!({}))[0]["id"].as_str().unwrap().to_string();

    // The plan is changed. The button under the old one must not confirm the new one.
    w.t.write(ME, topic, "make it shorter please");
    let newer = w.wait(4).pop().unwrap()["reply_markup"]["inline_keyboard"][0][0]["callback_data"].as_str().unwrap().to_string();
    assert_ne!(newer, press);
    w.t.press(ME, topic, &press);
    assert!(w.wait(5).pop().unwrap()["text"].as_str().unwrap().contains("has changed"));
    assert_eq!(w.call("bot", json!({"id": id}))["status"], "awaiting_confirm");
    w.t.press(ME, topic, &newer);
    until("ready", || w.call("bot", json!({"id": id}))["status"] == "ready" && !w.app.busy());
    a_moment();
    let n = w.t.sent().len();
    if std::env::var_os("SHOW").is_some() { w.t.sent().iter().for_each(|m| println!("{}\n---", m["text"].as_str().unwrap())); }

    w.t.write(ME, topic, "top stories please");
    let m = w.wait(n + 1).pop().unwrap();
    assert_eq!((m["text"].as_str(), m["parse_mode"].as_str(), m["message_thread_id"].as_i64()), (Some("Here they are: <b>Rust 2.0</b>."), Some("HTML"), topic));
    let rows = w.app.harness().home.messages(&id, 0);
    assert_eq!(rows[rows.len() - 2].data["from"], "phone", "the window can say where it came from");

    // What is asked in the window is answered there, and stays on this computer.
    w.call("send", json!({"id": id, "text": "top stories please"}));
    w.quiet();
    a_moment();
    assert_eq!(w.t.sent().len(), n + 1);

    // Both at the same time: one answer each.
    for from in ["window", "phone", "window"] { w.call("send", json!({"id": id, "text": "top stories please", "from": from})); }
    w.quiet();
    a_moment();
    assert_eq!(w.t.sent().len(), n + 2);
    let n = n + 1;

    // A scheduled run comes to the phone by itself. While Telegram is away it waits. It comes once, also after a restart.
    w.t.set(|c| c.broken = Some((0, "")));
    w.call("schedules", json!({"id": id, "schedules": [{"action": "show_stories", "every_minutes": 60}]}));
    w.app.scheduler().tick();
    w.quiet();
    until("the page says so", || w.call("phone", json!({}))["trouble"].as_str().unwrap().contains("cannot be reached"));
    assert_eq!(w.t.sent().len(), n + 1);
    w.t.set(|c| c.broken = None);
    assert!(w.wait(n + 2).pop().unwrap()["text"].as_str().unwrap().starts_with("Scheduled run of show_stories:"));
    until("the trouble is over", || w.call("phone", json!({}))["trouble"] == "");
    open(w.app.harness().home.clone(), &w.net, &w.t).start();
    a_moment();
    assert_eq!(w.t.sent().len(), n + 2);
}

#[test]
fn keys_stay_out_of_telegram_and_out_of_the_data() {
    let w = world();
    w.connect();
    let (id, topic) = w.bot();
    let n = w.t.sent().len();
    w.t.write(ME, topic, "my api key: sk-abcdefghij1234567890XYZ");
    assert!(w.wait(n + 1).pop().unwrap()["text"].as_str().unwrap().contains("looks like a password or key"));
    assert_eq!(w.t.did("deleteMessage"), 1);
    w.t.set(|c| c.broken = Some((0, "")));
    a_moment();
    w.app.harness().home.add_message(&id, harness::models::Role::Bot, harness::models::Kind::Text, &format!("the token is {TOKEN}"), json!({})).unwrap();
    fn walk(d: &std::path::Path, found: &mut Vec<String>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            if e.path().is_dir() { walk(&e.path(), found) } else if std::fs::read_to_string(e.path()).is_ok_and(|x| x.contains(TOKEN) || x.contains("sk-abcdefghij")) { found.push(e.path().display().to_string()) }
        }
    }
    let mut found = vec![];
    walk(&w.app.harness().home.data(), &mut found);
    assert!(found.is_empty(), "{found:?}");
    assert!(!w.call("phone", json!({})).to_string().contains(TOKEN) && !w.call("connections", json!({})).to_string().contains(TOKEN));
}

#[test]
fn another_token_starts_over_and_no_token_stops_it() {
    let w = world();
    w.connect();
    let same = TOKEN.replace("AAtest", "BBtest_AAtest");
    w.call("key_save", json!({"name": PHONE_KEY, "value": same.replace("BBtest_", "")}));
    assert!(w.call("phone", json!({}))["owner"].is_string(), "a new token of the same bot changes nothing");
    w.call("key_save", json!({"name": PHONE_KEY, "value": TOKEN.replace("123456789", "987654321")}));
    assert!(w.call("phone", json!({}))["owner"].is_null(), "another bot is connected anew");
    w.call("key_remove", json!({"name": PHONE_KEY}));
    a_moment();
    let calls = w.t.calls();
    a_moment();
    assert_eq!(w.t.calls(), calls);
}

#[test]
fn a_chat_without_topics_names_the_bot_and_asks_which_one() {
    let w = world();
    w.t.set(|c| c.no_topics = true);
    w.connect();
    let (first, topic) = w.bot();
    assert!(topic.is_none());
    assert!(w.t.sent().last().unwrap()["text"].as_str().unwrap().starts_with("<b>"));
    let (second, _) = w.bot();
    let n = w.t.sent().len();
    w.t.write(ME, None, "/bots");
    let list = w.wait(n + 1).pop().unwrap();
    assert_eq!(list["reply_markup"]["inline_keyboard"].as_array().unwrap().len(), 2);
    w.t.press(ME, None, &format!("use:{first}"));
    w.wait(n + 2);
    let (a, b) = (w.app.harness().home.messages(&first, 0).len(), w.app.harness().home.messages(&second, 0).len());
    w.t.write(ME, None, "top stories please");
    w.wait(n + 3);
    assert_eq!((w.app.harness().home.messages(&first, 0).len(), w.app.harness().home.messages(&second, 0).len()), (a + 2, b));

    // Telegram dislikes the formatting: the same words go out plain.
    w.t.set(|c| c.refuse = Some("Bad Request: can't parse entities"));
    w.t.write(ME, None, "top stories please");
    let m = w.wait(n + 4).pop().unwrap();
    assert!(m["parse_mode"].is_null() && m["text"].as_str().unwrap().contains("**Rust 2.0**"), "{m}");
}

#[test]
fn a_deleted_topic_is_made_again_and_troubles_are_said() {
    let w = world();
    w.connect();
    let (_, topic) = w.bot();
    let n = w.t.sent().len();
    w.t.set(|c| c.refuse = Some("Bad Request: message thread not found"));
    w.t.write(ME, topic, "top stories please");
    let new = w.wait(n + 1).pop().unwrap()["message_thread_id"].as_i64();
    assert!(new.is_some() && new != topic);
    for (broken, says) in [((409, "Conflict: terminated by other getUpdates request"), "Another program"), ((401, "Unauthorized"), "Paste a new one")] {
        w.t.set(|c| c.broken = Some(broken));
        w.call("phone_on", json!({"on": true}));
        until(says, || w.call("phone", json!({}))["trouble"].as_str().unwrap().contains(says));
    }
}
