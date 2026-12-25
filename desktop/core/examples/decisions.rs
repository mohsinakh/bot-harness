//! Sends the messages of bots through the app's own decision and writes down every single one.
//!
//!   cargo run --release --example decisions -- <folder with Laya's weights, or ""> <bots.json> <out.jsonl>
//!
//! bots.json: [{"id", "options": {name: description}, "examples": [{"text", "label"}], "messages": [{"text", "label"}]}]
//! It learns each bot from its examples like the app does (Harness::train_router) and then asks Harness::route.

use std::io::Write;
use std::sync::Arc;

use harness::app::Harness;
use harness::home::Home;
use harness::models::{RouteExample, RouterSpec};
use harness::net::Internet;
use harness::settings::EngineKind;
use serde_json::{json, Value};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = std::env::temp_dir().join(format!("harness-decisions-{}", std::process::id()));
    let h = Harness::new(Home::at(&dir), Arc::new(Internet::default()));
    let mut settings = h.home.settings();
    settings.engine.laya_folder = args[0].clone();
    settings.engine.laya_url = String::new();
    settings.engine.kind = if args[0].is_empty() { EngineKind::Llm } else { EngineKind::Laya };
    h.home.save_settings(&settings).unwrap();
    let bots: Value = serde_json::from_str(&std::fs::read_to_string(&args[1]).unwrap()).unwrap();
    let mut out = std::io::BufWriter::new(std::fs::File::create(&args[2]).unwrap());
    for (n, bot) in bots.as_array().unwrap().iter().enumerate() {
        let id = format!("bot_{n:010x}");
        let examples: Vec<RouteExample> = serde_json::from_value(bot["examples"].clone()).unwrap();
        let spec = RouterSpec { instructions: "Which option should handle the user's message?".into(), options: bot["options"].as_object().unwrap().clone(), examples, report: Default::default() };
        std::fs::create_dir_all(h.home.bot_dir(&id).unwrap()).unwrap();
        let spec = h.train_router(&id, spec).unwrap();
        for m in bot["messages"].as_array().unwrap() {
            let d = h.route(&id, &spec, m["text"].as_str().unwrap());
            writeln!(out, "{}", json!({"bot": bot["id"], "text": m["text"], "label": m["label"], "picked": d.label, "confidence": d.confidence, "alone": d.sure, "source": d.source, "probabilities": d.probabilities, "ms": d.ms, "threshold": spec.report["threshold"]})).unwrap();
        }
        println!("{} learned: {}", bot["id"], json!(spec.report));
    }
    let _ = std::fs::remove_dir_all(dir);
}
