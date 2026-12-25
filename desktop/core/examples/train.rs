use harness::letters::{cross_validate, solve, Likeness};
fn main() {
    let (n, k) = (690, 6);
    let x: Vec<Vec<(usize, f64)>> = (0..n).map(|i| harness::letters::of(&format!("message {} number {} about {}", i % k, i * 7919 % 1000, i * 31 % 97))).collect();
    let y: Vec<usize> = (0..n).map(|i| i % k).collect();
    let t = std::time::Instant::now();
    let g = Likeness::new(n, |i, j| { let (a, b) = (&x[i], &x[j]); let (mut p, mut q, mut s) = (0, 0, 0.0); while p < a.len() && q < b.len() { if a[p].0 == b[q].0 { s += a[p].1 * b[q].1; p += 1; q += 1 } else if a[p].0 < b[q].0 { p += 1 } else { q += 1 } } s });
    println!("likeness {:?}", t.elapsed());
    let w = vec![1.0; n];
    let t = std::time::Instant::now(); solve(&g, &y, k, &w); println!("one solve {:?}", t.elapsed());
    let t = std::time::Instant::now(); cross_validate(&g, &y, k, &w, &(0..n).collect::<Vec<_>>()); println!("cross validation {:?}", t.elapsed());
}
