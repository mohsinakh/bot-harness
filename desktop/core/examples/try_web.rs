//! Tries the connector "web" against the real internet, without an LLM.
//! cargo run --example try_web -- <folder> search "words" [days] | read <address> [find] | feed <address> | items "words"

use std::time::{Duration, Instant};

use harness::app::Harness;
use harness::home::Home;
use harness::net::Internet;
use serde_json::{json, Map, Value};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [folder, what, on, more @ ..] = a.as_slice() else { panic!("folder, what, on") };
    let h = Harness::with(Home::at(folder), std::sync::Arc::new(Internet::default()), chrono::Local::now, std::thread::sleep, |_| Ok(()));
    let run = |action: &str, with: Value, data: Map<String, Value>| {
        let started = Instant::now();
        let r = h.use_action(action, with.as_object().unwrap(), &data, Map::new(), false, Duration::from_secs(60));
        println!("\n== {action} {with}: {} ms, ok {} {}\n   {}", started.elapsed().as_millis(), r.ok, r.error.clone().unwrap_or_default(), r.logs.join("\n   "));
        for i in r.data.get("items").and_then(Value::as_array).into_iter().flatten() {
            let text = i["text"].as_str().or(i["summary"].as_str()).unwrap_or("");
            println!("- {} [{}] {} ({} characters, {} links)\n    {}", i["title"], i["published"], i["link"], text.chars().count(), i["links"].as_array().map_or(0, Vec::len), text.chars().take(if what == "read" { 1500 } else { 200 }).collect::<String>().replace('\n', "\n    "));
        }
        r.data
    };
    match what.as_str() {
        "search" => { run("web.search", json!({"query": on, "days": more.first().and_then(|d| d.parse::<u64>().ok())}), Map::new()); }
        "read" => { run("web.read", json!({"url": on, "find": more.first()}), Map::new()); }
        "feed" => { run("web.feed", json!({"url": on}), Map::new()); }
        _ => {
            let found = run("news.search", json!({"query": on, "limit": 8}), Map::new());
            run("web.read_items", json!({}), found);
        }
    }
}
