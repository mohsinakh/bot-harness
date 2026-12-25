//! How often does the decision pick the right action? Uses the hand-written bots of ../tests/router_eval.
//!
//!   cargo run --release --example measure -- test|final [address of laya-serve, or "jev" with TYPESAFE_API_KEY set] [cache file]

use std::collections::BTreeMap;
use std::sync::Arc;

use harness::app::Harness;
use harness::decide::Decider;
use harness::home::Home;
use harness::models::{RouteExample, RouterSpec};
use harness::net::Internet;
use harness::router;
use harness::text::squeeze;
use serde_json::Value;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let part = args.first().map_or("test", String::as_str);
    let decider = args.get(1).map(|a| match a.as_str() {
        "jev" => Decider::Jev { key: std::env::var("TYPESAFE_API_KEY").expect("TYPESAFE_API_KEY"), model: "jev-1.16.0".into() },
        url => Decider::Laya { url: url.into(), key: None },
    });
    let cache = args.get(2);
    let mut known: BTreeMap<String, Vec<f64>> = cache.and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let h = Harness::new(Home::at(std::env::temp_dir().join("harness-measure")), Arc::new(Internet::default()));
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/router_eval/bots");
    println!("{:<22}{:>9}{:>9}{:>9}{:>12}", "bot and method", "messages", "right", "alone", "alone right");
    let mut total: BTreeMap<String, [usize; 4]> = BTreeMap::new();
    for bot in ["gmail", "github", "expenses"] {
        let d: Value = serde_json::from_str(&std::fs::read_to_string(format!("{folder}/{bot}.json")).unwrap()).unwrap();
        let rows = |part: &str| -> Vec<(String, String)> {
            d[part].as_object().into_iter().flatten().flat_map(|(l, t)| t.as_array().unwrap().iter().map(|t| (t.as_str().unwrap().to_string(), l.clone())).collect::<Vec<_>>()).collect()
        };
        let examples: Vec<RouteExample> = ["train", "train_casual", "train_scope"].iter().flat_map(|p| rows(p)).map(|(text, label)| RouteExample { text, label }).collect();
        let plain = |t: &str| squeeze(t.to_lowercase().trim_matches([' ', '.', '!', '?']));
        let tests: Vec<(String, String)> = rows(part).into_iter().filter(|(t, _)| !examples.iter().any(|e| plain(&e.text) == plain(t))).collect();
        let spec = RouterSpec { instructions: "Which option should handle the user's message?".into(), options: d["options"].as_object().unwrap().clone(), examples, report: Default::default() };
        let mut ask = |texts: &[String]| -> Option<Vec<Vec<f64>>> {
            let decider = decider.as_ref()?;
            let missing: Vec<String> = texts.iter().filter(|t| !known.contains_key(&format!("{bot}|{t}"))).cloned().collect();
            if !missing.is_empty() {
                let found = h.option_scores(decider, &spec, &missing).unwrap();
                missing.iter().zip(found).for_each(|(t, p)| { known.insert(format!("{bot}|{t}"), p); });
            }
            Some(texts.iter().map(|t| known[&format!("{bot}|{t}")].clone()).collect())
        };
        let training = ask(&router::examples(&spec));
        let texts: Vec<String> = tests.iter().map(|(t, _)| t.clone()).collect();
        let scores = ask(&texts);
        let labels = spec.labels();
        let mut show = |method: &str, picks: Vec<(String, bool)>| {
            let right = |p: &(String, bool), w: &str| p.0 == w;
            let n = [tests.len(), picks.iter().zip(&tests).filter(|(p, t)| right(p, &t.1)).count(), picks.iter().filter(|p| p.1).count(),
                picks.iter().zip(&tests).filter(|(p, t)| p.1 && right(p, &t.1)).count()];
            line(&format!("{bot} {method}"), n);
            let sum = total.entry(method.into()).or_default();
            sum.iter_mut().zip(n).for_each(|(a, b)| *a += b);
        };
        let run = |training: Option<&[Vec<f64>]>, scores: Option<&Vec<Vec<f64>>>| -> Vec<(String, bool)> {
            let rows: Vec<(String, Option<Vec<f64>>)> = texts.iter().enumerate().map(|(i, t)| (t.clone(), scores.map(|s| s[i].clone()))).collect();
            router::measure(&spec, "x", training, &rows).into_iter().map(|d| (d.label, d.sure)).collect()
        };
        show("letters", run(None, None));
        if let (Some(training), Some(scores)) = (&training, &scores) {
            show("alone", scores.iter().map(|p| (labels[(0..p.len()).max_by(|a, b| p[*a].total_cmp(&p[*b])).unwrap()].clone(), false)).collect());
            show("letters+scores", run(Some(training), Some(scores)));
        }
    }
    total.iter().for_each(|(m, n)| line(&format!("ALL {m}"), *n));
    if let Some(f) = cache {
        std::fs::write(f, serde_json::to_string(&known).unwrap()).unwrap();
    }
}

fn line(name: &str, [n, right, alone, alone_right]: [usize; 4]) {
    let share = |a: usize, b: usize| if b == 0 { "-".into() } else { format!("{:.1}%", a as f64 / b as f64 * 100.0) };
    println!("{name:<22}{n:>9}{:>9}{:>9}{:>12}", share(right, n), share(alone, n), share(alone_right, alone));
}
