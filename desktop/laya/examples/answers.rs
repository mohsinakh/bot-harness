//! Laya's own answers for the messages of bots, without examples.   answers <Laya folder> <bots.json> <out.json>
use std::path::Path;
use std::time::Instant;

use serde_json::{json, Map, Value};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let laya = laya::Laya::open(Path::new(&args[0]), &std::env::temp_dir().join("laya-answers.bin")).unwrap();
    let bots: Value = serde_json::from_slice(&std::fs::read(&args[1]).unwrap()).unwrap();
    let mut out = Map::new();
    let mut ms = Vec::new();
    for bot in bots.as_array().unwrap() {
        let options: Vec<(String, String)> = bot["options"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().into())).collect();
        let question = laya.question("Which option should handle the user's message?", &options, 256);
        for m in bot["messages"].as_array().unwrap() {
            let text = m["text"].as_str().unwrap();
            let started = Instant::now();
            let p = laya.answer(&question, &[text]).expect("weights with a head").remove(0);
            ms.push(started.elapsed().as_secs_f64() * 1e3);
            let p: Map<String, Value> = options.iter().zip(p).map(|((k, _), p)| (k.clone(), json!(p))).collect();
            out.insert(format!("{}|{text}", bot["id"].as_str().unwrap()), p.into());
        }
    }
    ms.sort_by(f64::total_cmp);
    println!("{} messages, median {:.1} ms, 9 of 10 below {:.1} ms", ms.len(), ms[ms.len() / 2], ms[ms.len() * 9 / 10]);
    std::fs::write(&args[2], serde_json::to_vec(&out).unwrap()).unwrap();
}
