//! Reads many short texts, as the training of a bot does.
use std::time::Instant;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let l = laya::Laya::open(a[1].as_ref(), a[2].as_ref()).unwrap();
    let texts: Vec<String> = (0..600).map(|i| format!("show me the {i} new messages from today")).collect();
    let t = Instant::now();
    l.read(&texts, &[8, 11, 14]);
    println!("600 texts in {:.2} s", t.elapsed().as_secs_f64());
}
