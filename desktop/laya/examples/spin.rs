//! One message at a time with a pause in between, as in a chat.
//!   cargo run --release -p laya --example spin -- <Laya folder> <cache file> [seconds between]
use std::time::{Duration, Instant};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let t = Instant::now();
    let l = laya::Laya::open(a[1].as_ref(), a[2].as_ref()).unwrap();
    let open = t.elapsed();
    let texts = ["hi", "show me the new messages from today please", "naye bugs aaye kya", "did i get any emails while i was in the meeting", "oops wrong amount remove it"];
    let pause = a.get(3).map_or(1.0, |s| s.parse().unwrap());
    let mut ms: Vec<f64> = (0..15).map(|i| {
        std::thread::sleep(Duration::from_secs_f64(pause));
        let t = Instant::now();
        l.read(&texts[i % 5..][..1], &[8, 11, 14]);
        t.elapsed().as_secs_f64() * 1e3
    }).collect();
    let first = ms[0];
    ms.sort_by(f64::total_cmp);
    println!("open {open:.1?}, first message {first:.1} ms, median {:.1}, best {:.1}, worst {:.1}", ms[7], ms[0], ms[14]);
}
