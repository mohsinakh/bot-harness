//! Compares with what Laya's Python side makes of the same texts, with the real weights.
//!
//!   ../.venv/bin/python tools/record_laya.py <file>                         records, takes about a minute
//!   cargo run --release -p laya --example compare -- <Laya folder> <file>

use std::path::PathBuf;
use std::time::Instant;

use serde::Deserialize;

#[derive(Deserialize)]
struct Row {
    text: String,
    ids: Vec<u32>,
    /// The means after layers 8, 11 and 14. Only for some of the texts.
    layers: Option<Vec<f32>>,
}

fn main() {
    let [folder, file] = std::env::args().skip(1).map(PathBuf::from).collect::<Vec<_>>().try_into().expect("two paths");
    let rows: Vec<Row> = serde_json::from_slice(&std::fs::read(file).expect("the recorded file")).expect("its form");
    let cache = std::env::temp_dir().join("laya-compare.bin");
    let tokens = laya::Tokens::open(&folder.join("tokenizer/tokenizer.json"), &cache).unwrap();
    let odd: Vec<&Row> = rows.iter().filter(|r| tokens.ids(&r.text) != r.ids).collect();
    println!("{} of {} texts become the same tokens", rows.len() - odd.len(), rows.len());
    odd.iter().take(5).for_each(|r| println!("  {:?}\n    Python {:?}\n    Rust   {:?}", r.text, r.ids, tokens.ids(&r.text)));

    let laya = laya::Laya::open(&folder, &cache).unwrap();
    let known: Vec<(&str, &Vec<f32>)> = rows.iter().filter_map(|r| Some((r.text.as_str(), r.layers.as_ref()?))).collect();
    let texts: Vec<&str> = known.iter().map(|k| k.0).collect();
    let layers = [8, 11, 14];
    let off = |found: &[Vec<f32>]| {
        let mut all: Vec<f32> = found.iter().zip(&known).flat_map(|(f, (_, w))| {
            f.chunks(laya.size()).zip(w.chunks(laya.size())).map(|(f, w)| {
                let length = |v: &mut dyn Iterator<Item = f32>| v.map(|v| v * v).sum::<f32>().sqrt();
                length(&mut f.iter().zip(w).map(|(a, b)| a - b)) / length(&mut w.iter().copied()).max(1e-9)
            }).collect::<Vec<_>>()
        }).collect();
        all.sort_by(f32::total_cmp);
        format!("difference {:.1e} in the middle, {:.1e} at most", all[all.len() / 2], all[all.len() - 1])
    };
    let t = Instant::now();
    let together = laya.read(&texts, &layers);
    println!("{} texts together: {}, {:.1} ms each", texts.len(), off(&together), t.elapsed().as_secs_f64() * 1e3 / texts.len() as f64);
    let t = Instant::now();
    let alone: Vec<Vec<f32>> = texts.iter().map(|t| laya.read(&[t], &layers).remove(0)).collect();
    println!("{} texts one by one: {}, {:.1} ms each", texts.len(), off(&alone), t.elapsed().as_secs_f64() * 1e3 / texts.len() as f64);
}
