//! Asks a bot questions that no action of it covers, with the real internet and the LLM that is set in the folder.
//! cargo run --example try_look -- <folder> <provider> <model> "question" "question" ...

use std::time::{Duration, Instant};

use harness::{api::App, app::Harness, home::Home, models::{Bot, Plan, Status}, net::Internet, settings::ModelChoice};
use serde_json::{json, Value};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [folder, provider, model, questions @ ..] = a.as_slice() else { panic!("folder, provider, model, questions") };
    let h = Harness::with(Home::at(folder), std::sync::Arc::new(Internet::default()), chrono::Local::now, std::thread::sleep, |_| Ok(()));
    let number = |name: &str| std::env::var(name).ok().and_then(|n| n.parse().ok());
    let mut s = h.home.settings();
    s.model = Some(ModelChoice { provider: provider.clone(), model: model.clone(), context: number("CONTEXT"), per_minute: number("PER_MINUTE") });
    s.custom = std::env::var("SERVER").ok().map(|url| harness::settings::CustomServer { name: "Test".into(), url, style: harness::wire::Style::OpenAi });
    h.home.save_settings(&s).unwrap();
    let mut bot = Bot::new("bot_0123456789".into(), "Morning news".into(), "news and weather".into());
    bot.plan = Some(serde_json::from_value::<Plan>(json!({"summary": "Shows the news on a topic and the weather.", "actions": [
        {"name": "news_on", "description": "The user wants the news headlines on a topic", "args": [{"name": "topic", "type": "string", "description": "the topic", "required": true}],
         "steps": [{"kind": "use", "action": "news.search", "with": {"query": "$topic", "days": 2, "limit": 8}}]},
        {"name": "forecast", "description": "The user wants the weather forecast", "args": [{"name": "place", "type": "string", "description": "the place", "default": "Pune"}],
         "steps": [{"kind": "use", "action": "weather.forecast", "with": {"place": "$place"}}]}]})).unwrap());
    bot.status = Status::Ready;
    h.home.save_bot(&mut bot).unwrap();
    let app = App::new(h);
    for q in questions {
        let started = Instant::now();
        println!("\n################ {q}");
        app.call("send", json!({"id": bot.id, "text": q})).unwrap();
        let r = loop {
            let r = app.call("messages", json!({"id": bot.id})).unwrap();
            if r["busy"] == false { break r }
            std::thread::sleep(Duration::from_millis(100));
        };
        let m = r["messages"].as_array().unwrap().last().unwrap();
        println!("{}\n---- {:.1} s, {} by {}, LLM {}", m["text"].as_str().unwrap(), started.elapsed().as_secs_f64(), m["data"]["final"], m["data"]["decided_by"], m["data"]["llm"]);
        for l in m["data"]["looked"].as_array().into_iter().flatten() {
            println!("   {} {} {} {}", l["what"].as_str().unwrap_or(""), if l["ok"] == Value::Bool(true) { "ok" } else { "FAILED" }, l["text"], l["url"].as_str().or(l["why"].as_str()).unwrap_or(""));
        }
    }
}
