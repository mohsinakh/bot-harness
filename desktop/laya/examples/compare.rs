//! Compares with recorded answers of the Python version, and measures the time.
//!   cargo run --release -p laya --example compare -- <Laya folder> <lab folder>
use std::path::PathBuf;
use std::time::Instant;

fn main() {
    let a: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();
    let t = Instant::now();
    let tokens = laya::Tokens::open(&a[0].join("tokenizer/tokenizer.json"), &a[1].join("tokens.bin")).unwrap();
    println!("tokenizer open {:?}", t.elapsed());
    let cases: Vec<(String, Vec<u32>)> = serde_json::from_slice(&std::fs::read(a[1].join("tokens.json")).unwrap()).unwrap();
    let wrong: Vec<_> = cases.iter().filter(|(c, ids)| tokens.ids(c) != *ids).collect();
    println!("tokens: {} of {} differ", wrong.len(), cases.len());
    wrong.iter().take(8).for_each(|(c, ids)| println!("  {c:?}\n    want {ids:?}\n    got  {:?}", tokens.ids(c)));
    let t = Instant::now();
    let e = laya::Encoder::open(&a[0]).unwrap();
    println!("weights open {:?}", t.elapsed());
    let gold: Vec<Vec<u32>> = serde_json::from_slice(&std::fs::read(a[1].join("goldids.json")).unwrap()).unwrap();
    let bytes = std::fs::read(a[1].join("gold.bin")).unwrap();
    let all: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let mut at = 0;
    for ids in &gold {
        let n = ids.len() * e.size();
        let mut worst = Vec::new();
        laya::Crew::with(4, |crew| e.run(crew, std::slice::from_ref(ids), 21, |layer, x| {
            let want = &all[at + layer * n..][..n];
            let off = x.iter().zip(want).map(|(a, b)| (a - b).powi(2)).sum::<f32>().sqrt() / want.iter().map(|b| b * b).sum::<f32>().sqrt();
            worst.push(off);
        }));
        at += 23 * n;
        println!("{:3} tokens: relative error after layer 1 {:.1e}, 8 {:.1e}, 14 {:.1e}, 21 {:.1e}", ids.len(), worst[0], worst[7], worst[13], worst[20]);
    }
    let many: Vec<Vec<u32>> = vec![gold[1].clone(); 16];
    for (ids, layers, size) in [(&gold[1..2], 14, 1), (&gold[1..2], 14, 2), (&gold[1..2], 14, 3), (&gold[1..2], 14, 4), (&gold[1..2], 18, 4), (&gold[4..5], 14, 4), (&many, 14, 4), (&many, 14, 1)] {
        let mut ms: Vec<f64> = (0..60).map(|_| { let t = Instant::now(); laya::Crew::with(size, |crew| e.read(crew, ids, &[layers])); t.elapsed().as_secs_f64() * 1e3 }).collect();
        ms.sort_by(f64::total_cmp);
        println!("{} x {} tokens, {layers} layers, {size} threads: median {:.2} ms, best {:.2}, worst {:.2}", ids.len(), ids[0].len(), ms[30], ms[0], ms[59]);
    }
}
