//! How good, how fast and how costly is the harness with a certain LLM? The same messages every time, with known answers.
//!
//!   cargo run --release --example score -- <new folder> <folder for recorded pages> <folder with Laya's weights, or ""> <provider> <model> <part> [how many]
//!
//! part: `chat` (messages to three hand-written bots: is the right action chosen?), `look` (questions that need the web) or
//! `build` (bots from one sentence). Web pages and searches are recorded once and replayed after that, so a change of the
//! harness is compared on the same pages. The LLM itself is never replayed. Writes <new folder>/<part>.json.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD, Engine};
use harness::{api::App, app::Harness, home::Home, models::{Bot, Plan, RouteExample, RouterSpec, Status}, net::{Failure, Internet, Net, Request, Response}, settings::{EngineKind, ModelChoice}};
use serde_json::{json, Value};

/// Keeps every answer of the web, so that the next run sees the same.
struct Recorder {
    real: Internet,
    folder: PathBuf,
}

impl Net for Recorder {
    fn send(&self, r: &Request) -> Result<Response, Failure> {
        if r.url.starts_with("http://127.0.0.1") {
            return self.real.send(r);
        }
        let mut hash = crc32fast::Hasher::new();
        for part in [r.method.as_bytes(), r.url.as_bytes(), r.body.as_deref().unwrap_or_default()] {
            hash.update(part);
        }
        let size = r.url.len() + r.body.as_ref().map_or(0, Vec::len);
        let file = self.folder.join(format!("{:08x}-{size}.json", hash.finalize()));
        if let Some(v) = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
            return Ok(Response { status: v["status"].as_u64().unwrap() as u16, headers: serde_json::from_value(v["headers"].clone()).unwrap(), body: STANDARD.decode(v["body"].as_str().unwrap()).unwrap() });
        }
        let answer = self.real.send(r)?;
        if answer.status < 500 && answer.status != 429 {
            let _ = std::fs::write(&file, json!({"url": r.url, "status": answer.status, "headers": answer.headers, "body": STANDARD.encode(&answer.body)}).to_string());
        }
        Ok(answer)
    }
}

/// Question, what the answer must contain (every group, one of its words).
const QUESTIONS: &[(&str, &[&[&str]])] = &[
    ("what is the newest stable version of the rust compiler?", &[&["1.101"]]),
    ("how much taller is the burj khalifa than merdeka 118, in metres?", &[&["149", "150"]]),
    ("which is bigger by area, goa or sikkim, and by how many square km?", &[&["sikkim"], &["3,394", "3394", "3,39", "3 394"]]),
    ("until when does python 3.13 get security fixes?", &[&["2029"]]),
    ("https://v2.tauri.app/start/prerequisites/ what is the exact apt package for webkit on debian?", &[&["libwebkit2gtk-4.1-dev"]]),
    ("what bleu score did the transformer paper attention is all you need report for english to german?", &[&["28.4"]]),
    ("under which license is ollama released?", &[&["mit"]]),
    ("what is the melting point of gallium in celsius and in fahrenheit?", &[&["29.7", "29.8"], &["85.5", "85.6"]]),
    ("who wrote the novel the god of small things and which prize did it win?", &[&["roy"], &["booker"]]),
    ("how many moons does saturn have by the latest count?", &[&["274", "285", "29"]]),
    ("what is the boiling point of ethanol, and is it lower than that of methanol?", &[&["78"], &["higher", "not lower", "64", "no"]]),
    ("how long is the konkan railway and when was it finished?", &[&["73", "74", "75", "76"], &["1998"]]),
];

const WISHES: &[(&str, &str)] = &[
    ("hacker news", "every morning at 8 show me the 5 top hacker news stories about AI with one sentence on each from the article"),
    ("shopping", "keep my shopping list: i want to add things, take things off and see the list"),
    ("days left", "when i give you a date tell me how many days are left until then and which weekday it is"),
];

fn finish(app: &App, id: &Value) -> Value {
    loop {
        let r = app.call("messages", json!({"id": id})).unwrap();
        if r["busy"] == false { return r }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Every LLM call in the logs: what for, tokens, time.
fn calls(h: &Harness) -> BTreeMap<String, [f64; 5]> {
    let mut out: BTreeMap<String, [f64; 5]> = BTreeMap::new();
    for f in std::fs::read_dir(h.home.data().join("logs")).into_iter().flatten().flatten() {
        for l in std::fs::read_to_string(f.path()).unwrap_or_default().lines() {
            let Ok(e) = serde_json::from_str::<Value>(l) else { continue };
            if e["kind"] == "llm.call" {
                let d = &e["data"];
                let row = out.entry(d["purpose"].as_str().unwrap_or("?").into()).or_default();
                for (i, n) in [1.0, d["tokens_in"].as_f64().unwrap_or(0.0), d["tokens_cached"].as_f64().unwrap_or(0.0), d["tokens_out"].as_f64().unwrap_or(0.0), d["ms"].as_f64().unwrap_or(0.0)].into_iter().enumerate() {
                    row[i] += n;
                }
            }
        }
    }
    out
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [folder, pages, laya, provider, model, part, rest @ ..] = a.as_slice() else { panic!("see the top of this file") };
    let most: usize = rest.first().and_then(|n| n.parse().ok()).unwrap_or(usize::MAX);
    std::fs::create_dir_all(pages).unwrap();
    let net = Recorder { real: Internet::default(), folder: pages.into() };
    // The same day for everyone, so that "today" finds the recorded pages. It goes on from there.
    let started = Instant::now();
    let day = chrono::DateTime::parse_from_rfc3339("2027-01-01T09:00:00Z").unwrap().with_timezone(&chrono::Local);
    let h = Harness::with(Home::at(folder), Arc::new(net), move || day + started.elapsed(), std::thread::sleep, |_| Ok(()));
    let mut s = h.home.settings();
    s.model = Some(ModelChoice { provider: provider.clone(), model: model.clone(), context: std::env::var("CONTEXT").ok().and_then(|n| n.parse().ok()), per_minute: None });
    s.engine.kind = if laya.is_empty() { EngineKind::Llm } else { EngineKind::Laya };
    s.engine.laya_folder = laya.clone();
    h.home.save_settings(&s).unwrap();
    h.ask_window(s.model.as_ref().unwrap()); // like the app does when a model is chosen
    let app = App::new(h.clone());
    let mut rows: Vec<Value> = vec![];
    let ask = |id: &str, text: &str| -> Value {
        let t = Instant::now();
        app.call("send", json!({"id": id, "text": text})).unwrap();
        let m = finish(&app, &json!(id))["messages"].as_array().unwrap().last().unwrap().clone();
        json!({"text": text, "answer": m["text"], "final": m["data"]["final"], "label": m["data"]["label"], "action": m["data"]["action"], "by": m["data"]["decided_by"], "s": t.elapsed().as_secs_f64(), "llm": m["data"]["llm"], "looked": m["data"]["looked"], "kind": m["kind"]})
    };
    match part.as_str() {
        "chat" => for (n, name) in ["gmail", "github", "expenses"].iter().enumerate() {
            let file = format!("{}/../../tests/router_eval/bots/{name}.json", env!("CARGO_MANIFEST_DIR"));
            let d: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
            let pick = |part: &str| -> Vec<(String, String)> { d[part].as_object().into_iter().flatten().flat_map(|(l, t)| t.as_array().into_iter().flatten().map(|t| (t.as_str().unwrap().to_string(), l.clone())).collect::<Vec<_>>()).collect() };
            let mut bot = Bot::new(format!("bot_{n:010x}"), (*name).into(), d["role"].as_str().unwrap_or("").into());
            let options = d["options"].as_object().unwrap().clone();
            let names: Vec<&String> = options.keys().filter(|k| *k != "llm_answer").collect();
            bot.plan = Some(serde_json::from_value::<Plan>(json!({"summary": d["role"].as_str().map_or(format!("A bot for {name}."), String::from),
                "actions": names.iter().map(|k| json!({"name": k, "description": options[*k], "args": [], "steps": [{"kind": "script", "file": format!("{k}.js"), "purpose": options[*k]}]})).collect::<Vec<_>>()})).unwrap());
            bot.status = Status::Ready;
            h.home.save_bot(&mut bot).unwrap();
            let folder = h.home.scripts_dir(&bot.id).unwrap();
            for k in &names {
                // What changes something for the user keeps a note, like a real bot of this kind does.
                let changes = ["add_", "delete_"].iter().any(|p| k.starts_with(p));
                let code = if changes { format!("function run(ctx, args, data) {{ ctx.state.set(\"last\", \"{k}\"); return {{items: [{{id: \"1\", title: \"Done: {k}\"}}]}}; }}") }
                    else { format!("function run(ctx, args, data) {{ return {{items: [1, 2, 3].map(i => ({{id: String(i), title: \"{k} result \" + i, text: \"Entry \" + i + \" of {k}.\"}}))}}; }}") };
                std::fs::write(folder.join(format!("{k}.js")), code).unwrap();
            }
            let examples = ["train", "train_casual", "train_scope"].iter().flat_map(|p| pick(p)).map(|(text, label)| RouteExample { text, label }).collect();
            bot.router = Some(h.train_router(&bot.id, RouterSpec { instructions: "Which option should handle the user's message?".into(), options, examples, report: Default::default() }).unwrap());
            h.home.save_bot(&mut bot).unwrap();
            let all = pick("final");
            let step = (all.len() / most.min(all.len())).max(1);
            for (text, label) in all.into_iter().step_by(step) {
                let mut r = ask(&bot.id, &text);
                let got = r["action"].as_str().filter(|a| !a.is_empty() && *a != "look_up").unwrap_or("llm_answer").to_string();
                r["wanted"] = label.clone().into();
                r["right"] = (got == label).into();
                rows.push(r);
            }
        },
        "look" => {
            let mut bot = Bot::new("bot_0123456789".into(), "Morning news".into(), "news and weather".into());
            bot.plan = Some(serde_json::from_value::<Plan>(json!({"summary": "Shows the news on a topic and the weather.", "actions": [
                {"name": "news_on", "description": "The user wants the news headlines on a topic", "args": [{"name": "topic", "type": "string", "description": "the topic", "required": true}],
                 "steps": [{"kind": "use", "action": "news.search", "with": {"query": "$topic", "days": 2, "limit": 8}}]},
                {"name": "forecast", "description": "The user wants the weather forecast", "args": [{"name": "place", "type": "string", "description": "the place", "default": "Pune"}],
                 "steps": [{"kind": "use", "action": "weather.forecast", "with": {"place": "$place"}}]}]})).unwrap());
            bot.status = Status::Ready;
            for (n, (q, parts)) in QUESTIONS.iter().take(most).enumerate() {
                bot.id = format!("bot_{n:010x}"); // each question in a chat of its own
                h.home.save_bot(&mut bot).unwrap();
                let mut r = ask(&bot.id, q);
                let answer = r["answer"].as_str().unwrap_or("").to_lowercase();
                r["right"] = parts.iter().all(|any| any.iter().any(|w| answer.contains(w))).into();
                rows.push(r);
            }
        }
        "build" => for (name, wish) in WISHES.iter().take(most) {
            let t = Instant::now();
            let before: f64 = calls(&h).values().map(|r| r[0]).sum();
            let id = app.call("create", json!({"purpose": wish, "name": name})).unwrap()["id"].clone();
            let mut confirmed = 0;
            let status = loop {
                let r = finish(&app, &id);
                match r["status"].as_str().unwrap_or("") {
                    "awaiting_confirm" if confirmed < 3 => { confirmed += 1; app.call("confirm", json!({"id": id})).unwrap(); }
                    "scoping" if confirmed < 3 => { confirmed += 1; app.call("send", json!({"id": id, "text": "do what you think is best"})).unwrap(); }
                    s => break s.to_string(),
                }
            };
            let said: Vec<Value> = finish(&app, &id)["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "bot" && m["kind"] != "progress").map(|m| m["text"].clone()).collect();
            let used: f64 = calls(&h).values().map(|r| r[0]).sum::<f64>() - before;
            rows.push(json!({"text": wish, "right": status == "ready", "status": status, "s": t.elapsed().as_secs_f64(), "llm": {"calls": used}, "said": said, "plan": app.call("bot", json!({"id": id})).unwrap()["plan"]}));
        },
        _ => panic!("part: chat, look or build"),
    }
    let sum = |key: &str| -> f64 { rows.iter().filter_map(|r| r["llm"][key].as_f64()).sum() };
    let n = rows.len() as f64;
    let mut times: Vec<f64> = rows.iter().filter_map(|r| r["s"].as_f64()).collect();
    times.sort_by(f64::total_cmp);
    for r in &rows {
        println!("{} {:>6.1}s {} {} | {} -> {} {}", if r["right"] == true { "ok   " } else { "WRONG" }, r["s"].as_f64().unwrap_or(0.0), r["llm"]["calls"], r["llm"]["prompt_tokens"], r["text"].as_str().unwrap_or(""), r["action"], r["by"]);
    }
    println!("\n{part}: {} of {n} right; per message {:.2} calls, {:.0} tokens in, {:.0} out; median {:.1} s, mean {:.1} s", rows.iter().filter(|r| r["right"] == true).count(),
        sum("calls") / n, sum("prompt_tokens") / n, sum("completion_tokens") / n, times[times.len() / 2], times.iter().sum::<f64>() / n);
    let calls = calls(&h);
    println!("{:<20}{:>6}{:>9}{:>9}{:>8}{:>9}", "purpose", "calls", "in each", "cached %", "out", "s each");
    for (p, [n, i, c, o, ms]) in &calls {
        println!("{p:<20}{n:>6}{:>9.0}{:>9.0}{:>8.0}{:>9.1}", i / n, 100.0 * c / i.max(1.0), o / n, ms / n / 1000.0);
    }
    std::fs::write(PathBuf::from(folder).join(format!("{part}.json")), serde_json::to_string_pretty(&json!({"rows": rows, "calls": calls})).unwrap()).unwrap();
}
