//! Start, memory and time per message with Laya loaded. tools/bench_python.py does the same with the Python harness.
//!
//!   cargo run --release --example bench -- <folder with Laya's weights>

use std::sync::Arc;
use std::time::{Duration, Instant};

use harness::app::Harness;
use harness::home::Home;
use harness::models::{RouteExample, RouterSpec};
use harness::net::Internet;
use harness::settings::Settings;
use serde_json::Value;

fn memory() -> String {
    let run = |c: &str, a: &[&str]| std::process::Command::new(c).args(a).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let id = std::process::id().to_string();
    let own = run("footprint", &["-p", &id]);
    let own = own.lines().find_map(|l| l.split_once("Footprint:")).map_or("?", |l| l.1.trim()).split(" (").next().unwrap_or("?").to_string();
    format!("own memory {own}, with file pages {:.0} MB", run("ps", &["-o", "rss=", "-p", &id]).trim().parse::<f64>().unwrap_or(0.0) / 1024.0)
}

fn middle(ms: &mut [f64]) -> String {
    ms.sort_by(f64::total_cmp);
    format!("median {:.1} ms, 9 of 10 below {:.1} ms", ms[ms.len() / 2], ms[ms.len() * 9 / 10])
}

fn main() {
    let started = Instant::now();
    let home = std::env::temp_dir().join(format!("harness-bench-{}", std::process::id()));
    let h = Harness::new(Home::at(&home), Arc::new(Internet::default()));
    let mut s = Settings::default();
    s.engine.laya_folder = std::env::args().nth(1).expect("the folder with Laya's weights");
    h.home.save_settings(&s).unwrap();
    h.check_decider();
    assert_eq!(*h.decider_trouble.lock().unwrap(), "");
    println!("ready after {:.2} s, {}", started.elapsed().as_secs_f64(), memory());
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/router_eval/bots");
    let (mut learned, mut all) = (Vec::new(), Vec::new());
    for (n, bot) in ["gmail", "github", "expenses"].iter().enumerate() {
        let d: Value = serde_json::from_str(&std::fs::read_to_string(format!("{folder}/{bot}.json")).unwrap()).unwrap();
        let rows = |part: &str| d[part].as_object().into_iter().flatten().flat_map(|(l, t)| t.as_array().into_iter().flatten().map(|t| RouteExample { text: t.as_str().unwrap().into(), label: l.clone() })).collect::<Vec<_>>();
        let examples = ["train", "train_casual", "train_scope"].iter().flat_map(|p| rows(p)).collect();
        let spec = RouterSpec { instructions: "Which option should handle the user's message?".into(), options: d["options"].as_object().unwrap().clone(), examples, report: Default::default() };
        let (id, t) = (format!("bot_{n:010x}"), Instant::now());
        let spec = h.train_router(&id, spec).unwrap();
        learned.push(format!("{:.1} s", t.elapsed().as_secs_f64()));
        all.extend(rows("final").into_iter().map(|e| (id.clone(), spec.clone(), e.text)));
    }
    println!("a bot learns in {}", learned.join(", "));
    std::thread::sleep(Duration::from_secs(3));
    let mut chat: Vec<f64> = all.iter().step_by(6).map(|(id, spec, t)| { std::thread::sleep(Duration::from_secs(1)); h.route(id, spec, t).ms }).collect();
    println!("{} messages, one a second: {}", chat.len(), middle(&mut chat));
    let mut row: Vec<f64> = all.iter().map(|(id, spec, t)| h.route(id, spec, t).ms).collect();
    println!("{} messages without a pause: {}", row.len(), middle(&mut row));
    std::thread::sleep(Duration::from_secs(3));
    println!("idle: {}", memory());
    let _ = std::fs::remove_dir_all(home);
}
