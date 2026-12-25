//! How often does the decision pick the right action? Uses the hand-written bots of ../tests/router_eval.
//!
//!   cargo run --release --example measure -- test|final|... [engine] [bots]
//!
//! engine: the folder with Laya's weights, the address of a Laya server, or "jev" with TYPESAFE_API_KEY set.
//! `final` is for the last look only: tune with `test` and with the bot news_dev.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use harness::app::Harness;
use harness::decide::Decider;
use harness::home::Home;
use harness::models::{RouteExample, RouterSpec};
use harness::net::Internet;
use harness::router::{self, Reading};
use harness::text::squeeze;
use serde_json::Value;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let part = args.first().map_or("test", String::as_str);
    let decider = args.get(1).filter(|a| !a.is_empty()).map(|a| match a.as_str() {
        "jev" => Decider::Jev { key: std::env::var("TYPESAFE_API_KEY").expect("TYPESAFE_API_KEY"), model: "jev-1.16.0".into() },
        url if url.starts_with("http") => Decider::Laya { url: url.into(), key: None },
        folder => Decider::Own { folder: folder.into() },
    });
    let bots = args.get(2).map_or("gmail,github,expenses", String::as_str);
    let h = Harness::new(Home::at(std::env::temp_dir().join("harness-measure")), Arc::new(Internet::default()));
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/router_eval/bots");
    println!("{:<22}{:>9}{:>9}{:>9}{:>12}{:>10}", "bot and method", "messages", "right", "alone", "alone right", "learned");
    let mut total: BTreeMap<&str, ([usize; 4], f64)> = BTreeMap::new();
    let mut mistakes = Vec::new();
    for bot in bots.split(',') {
        let d: Value = serde_json::from_str(&std::fs::read_to_string(format!("{folder}/{bot}.json")).unwrap()).unwrap();
        let rows = |part: &str| -> Vec<(String, String)> {
            d[part].as_object().into_iter().flatten().flat_map(|(l, t)| t.as_array().unwrap().iter().map(|t| (t.as_str().unwrap().to_string(), l.clone())).collect::<Vec<_>>()).collect()
        };
        let examples: Vec<RouteExample> = ["train", "train_casual", "train_scope"].iter().flat_map(|p| rows(p)).map(|(text, label)| RouteExample { text, label }).collect();
        let plain = |t: &str| squeeze(t.to_lowercase().trim_matches([' ', '.', '!', '?']));
        let tests: Vec<(String, String)> = rows(part).into_iter().filter(|(t, _)| !examples.iter().any(|e| plain(&e.text) == plain(t))).collect();
        let spec = RouterSpec { instructions: "Which option should handle the user's message?".into(), options: d["options"].as_object().unwrap().clone(), examples, report: Default::default() };
        for method in ["letters", "engine"] {
            let decider = decider.as_ref().filter(|_| method == "engine");
            if method == "engine" && decider.is_none() {
                continue;
            }
            let started = Instant::now();
            let read = |texts: &[String]| decider.map(|d| h.readings(d, &spec, texts).unwrap());
            let training = read(&router::examples(&spec, decider.is_some_and(Decider::reads_layers)));
            let texts: Vec<String> = tests.iter().map(|(t, _)| t.clone()).collect();
            let found: Option<Vec<Reading>> = read(&texts);
            let asked: Vec<(String, Option<Reading>)> = texts.iter().enumerate().map(|(i, t)| (t.clone(), found.as_ref().map(|f| f[i].clone()))).collect();
            let picks = router::measure(&spec, "x", training.as_deref(), &asked);
            let seconds = started.elapsed().as_secs_f64();
            let right: Vec<bool> = picks.iter().zip(&tests).map(|(p, t)| p.label == t.1).collect();
            let count = |f: &dyn Fn(usize) -> bool| (0..tests.len()).filter(|i| f(*i)).count();
            let n = [tests.len(), count(&|i| right[i]), count(&|i| picks[i].sure), count(&|i| picks[i].sure && right[i])];
            line(&format!("{bot} {method}"), n, seconds);
            let sum = total.entry(method).or_default();
            sum.0.iter_mut().zip(n).for_each(|(a, b)| *a += b);
            sum.1 += seconds;
            mistakes.extend((0..tests.len()).filter(|i| picks[*i].sure && !right[*i])
                .map(|i| format!("  {bot} {method}: {:?} needs {}, got {} at {:.2}", tests[i].0, tests[i].1, picks[i].label, picks[i].confidence)));
        }
    }
    total.iter().for_each(|(m, (n, s))| line(&format!("ALL {m}"), *n, *s));
    println!("\nWrong and alone:\n{}", mistakes.join("\n"));
}

fn line(name: &str, [n, right, alone, alone_right]: [usize; 4], seconds: f64) {
    let share = |a: usize, b: usize| if b == 0 { "-".into() } else { format!("{:.1}%", a as f64 / b as f64 * 100.0) };
    println!("{name:<22}{n:>9}{:>9}{:>9}{:>12}{seconds:>8.1} s", share(right, n), share(alone, n), share(alone_right, alone));
}
