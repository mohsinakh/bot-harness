//! The part of a decision that needs no server: letter groups of the message, and a small classifier on top of them that
//! learns from the bot's example messages. Scores of Jev or Laya go into the same classifier as extra features.

use std::collections::BTreeMap;

pub const DIM: usize = 2048;
/// How closely the classifier follows the examples.
const STRENGTH: f64 = 100.0;
const FOLDS: usize = 5;
const REPEATS: usize = 3;
/// Accuracy wanted on held-out examples above the threshold; real messages are harder.
const TARGET: f64 = 0.97;
/// The threshold is never lower: examples are cleaner than real typing, so they flatter it.
const FLOOR: f64 = 0.95;
/// Held-out examples needed above the threshold, or there is no threshold.
const MIN_CONFIDENT: usize = 10;

/// Hashed letter groups and words, as (index, value) with length 1. Catches typos and names that a model blurs together.
pub fn of(text: &str) -> Vec<(usize, f64)> {
    let words: Vec<String> = text.to_lowercase().split(|c| !crate::text::is_word(c)).filter(|w| !w.is_empty())
        .map(|w| w.chars().map(|c| if c.is_numeric() { '0' } else { c }).collect()).collect();
    let line: Vec<char> = format!(" {} ", words.join(" ")).chars().collect();
    let mut counts: BTreeMap<usize, f64> = BTreeMap::new();
    let mut add = |gram: &str, n: f64| *counts.entry(crc32fast::hash(gram.as_bytes()) as usize % DIM).or_default() += n;
    for n in 2..=4 {
        line.windows(n).for_each(|w| add(&w.iter().collect::<String>(), 1.0));
    }
    words.iter().for_each(|w| add(&format!("w:{w}"), 2.0));
    let mut out: Vec<(usize, f64)> = counts.into_iter().map(|(i, n)| (i, (1.0 + n).ln())).collect();
    let length = out.iter().map(|(_, v)| v * v).sum::<f64>().sqrt() + 1e-9;
    out.iter_mut().for_each(|(_, v)| *v /= length);
    out
}

pub fn softmax(scores: &[f64], scale: f64) -> Vec<f64> {
    let top = scores.iter().fold(f64::MIN, |a, b| a.max(*b));
    let e: Vec<f64> = scores.iter().map(|s| ((s - top) * scale).exp()).collect();
    let sum: f64 = e.iter().sum();
    e.iter().map(|v| v / sum).collect()
}

/// A classifier in terms of its examples: the score of an option is the sum of alpha times the likeness to each example.
#[derive(Clone, Debug, Default)]
pub struct Solution {
    /// Per example, per option.
    pub alpha: Vec<Vec<f64>>,
    pub bias: Vec<f64>,
}

impl Solution {
    pub fn scores(&self, likeness: &[f64]) -> Vec<f64> {
        let mut out = self.bias.clone();
        for (a, l) in self.alpha.iter().zip(likeness) {
            out.iter_mut().zip(a).for_each(|(o, a)| *o += a * l);
        }
        out
    }
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Multinomial logistic regression with every option weighing the same. Solved over examples, not features, because
/// there are about 150 examples and thousands of features. Newton-like steps (L-BFGS) with a line search.
pub fn solve(gram: &[Vec<f64>], y: &[usize], k: usize) -> Solution {
    let n = y.len();
    let mut count = vec![0usize; k];
    y.iter().for_each(|c| count[*c] += 1);
    let weight: Vec<f64> = y.iter().map(|c| n as f64 / (k * count[*c].max(1)) as f64 * STRENGTH).collect();
    // x = alpha (n rows of k) followed by the bias
    let value = |x: &[f64]| -> (f64, Vec<f64>) {
        let (mut loss, mut grad) = (0.0, vec![0.0; n * k + k]);
        let mut errors = vec![0.0; n * k];
        for i in 0..n {
            let mut ga = vec![0.0; k];
            for (j, g) in gram[i].iter().enumerate() {
                for c in 0..k {
                    ga[c] += g * x[j * k + c];
                }
            }
            loss += 0.5 * dot(&ga, &x[i * k..(i + 1) * k]);
            let scores: Vec<f64> = (0..k).map(|c| ga[c] + x[n * k + c]).collect();
            let p = softmax(&scores, 1.0);
            loss -= weight[i] * p[y[i]].max(1e-300).ln();
            for c in 0..k {
                let e = weight[i] * (p[c] - f64::from(u8::from(c == y[i])));
                errors[i * k + c] = e + x[i * k + c]; // the gradient is gram times this
                grad[n * k + c] += e;
            }
        }
        for i in 0..n {
            for (j, g) in gram[i].iter().enumerate() {
                for c in 0..k {
                    grad[i * k + c] += g * errors[j * k + c];
                }
            }
        }
        (loss, grad)
    };
    let mut x = vec![0.0; n * k + k];
    let (mut f, mut g) = value(&x);
    let mut memory: Vec<(Vec<f64>, Vec<f64>, f64)> = Vec::new();
    for _ in 0..200 {
        let mut d = g.clone();
        let mut a = Vec::new();
        for (s, v, rho) in memory.iter().rev() {
            let w = rho * dot(s, &d);
            d.iter_mut().zip(v).for_each(|(d, v)| *d -= w * v);
            a.push(w);
        }
        let size = memory.last().map_or_else(|| 1.0 / g.iter().map(|v| v.abs()).sum::<f64>().max(1.0), |(s, v, _)| dot(s, v) / dot(v, v));
        d.iter_mut().for_each(|d| *d *= size);
        for ((s, v, rho), w) in memory.iter().zip(a.iter().rev()) {
            let b = rho * dot(v, &d);
            d.iter_mut().zip(s).for_each(|(d, s)| *d += (w - b) * s);
        }
        let slope = -dot(&g, &d);
        if slope > -1e-9 {
            break;
        }
        // Halve the step until it helps enough. The problem is convex, so this always ends.
        let mut step = 1.0;
        let (next, nf, ng) = loop {
            let next: Vec<f64> = x.iter().zip(&d).map(|(x, d)| x - step * d).collect();
            let (nf, ng) = value(&next);
            if nf <= f + 1e-4 * step * slope || step < 1e-10 {
                break (next, nf, ng);
            }
            step *= 0.5;
        };
        let s: Vec<f64> = next.iter().zip(&x).map(|(a, b)| a - b).collect();
        let v: Vec<f64> = ng.iter().zip(&g).map(|(a, b)| a - b).collect();
        let sv = dot(&s, &v);
        let done = f - nf <= 1e-7 * f.abs().max(1.0);
        (x, f, g) = (next, nf, ng);
        if done {
            break;
        }
        if sv > 1e-12 {
            memory.push((s, v, 1.0 / sv));
            if memory.len() > 20 {
                memory.remove(0);
            }
        }
    }
    Solution { alpha: x[..n * k].chunks(k).map(<[f64]>::to_vec).collect(), bias: x[n * k..].to_vec() }
}

/// Mixes numbers the same way every time, so a second training on the same examples gives the same bot.
struct Dice(u64);
impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n.max(1) as u64) as usize
    }
}

/// For every example, a few times over: its label and scores from a classifier that did not see it.
pub fn cross_validate(gram: &[Vec<f64>], y: &[usize], k: usize) -> Vec<(usize, Vec<f64>)> {
    std::thread::scope(|s| {
        let rounds: Vec<_> = (0..REPEATS).map(|r| s.spawn(move || one_round(gram, y, k, r as u64 + 1))).collect();
        rounds.into_iter().flat_map(|r| r.join().expect("arithmetic does not fail")).collect()
    })
}

fn one_round(gram: &[Vec<f64>], y: &[usize], k: usize, seed: u64) -> Vec<(usize, Vec<f64>)> {
    let mut dice = Dice(seed);
    let mut fold = vec![0; y.len()];
    for c in 0..k {
        let mut members: Vec<usize> = (0..y.len()).filter(|i| y[*i] == c).collect();
        for i in (1..members.len()).rev() {
            members.swap(i, dice.below(i + 1));
        }
        let shift = dice.below(FOLDS);
        members.iter().enumerate().for_each(|(n, i)| fold[*i] = (n + shift) % FOLDS);
    }
    let mut out = Vec::new();
    for f in 0..FOLDS {
        let train: Vec<usize> = (0..y.len()).filter(|i| fold[*i] != f).collect();
        let part = |i: usize| -> Vec<f64> { train.iter().map(|j| gram[i][*j]).collect() };
        let rows: Vec<Vec<f64>> = train.iter().map(|i| part(*i)).collect();
        let labels: Vec<usize> = train.iter().map(|i| y[*i]).collect();
        if labels.is_empty() || labels.len() == y.len() {
            continue;
        }
        let solution = solve(&rows, &labels, k);
        out.extend((0..y.len()).filter(|i| fold[*i] == f).map(|i| (y[i], solution.scores(&part(i)))));
    }
    out
}

/// How surprised the classifier is by the true labels of examples it did not see. Lower is better.
pub fn surprise(held_out: &[(usize, Vec<f64>)], scale: f64) -> f64 {
    held_out.iter().map(|(y, scores)| -(softmax(scores, scale)[*y] + 1e-9).ln()).sum::<f64>() / held_out.len().max(1) as f64
}

/// Temperature scaling: makes a confidence of 0.9 mean about 90% right on held-out examples.
pub fn fit_scale(held_out: &[(usize, Vec<f64>)]) -> f64 {
    let all = (0..60).map(|i| 0.05 * 400f64.powf(f64::from(i) / 59.0));
    all.min_by(|a, b| surprise(held_out, *a).total_cmp(&surprise(held_out, *b))).unwrap_or(1.0)
}

/// The lowest confidence above which held-out examples are right often enough. Rows are (confidence, was it right).
pub fn threshold(mut rows: Vec<(f64, bool)>) -> Option<f64> {
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut right = 0;
    let mut found = None;
    for (i, (confidence, ok)) in rows.iter().enumerate() {
        right += usize::from(*ok);
        if right as f64 / (i + 1) as f64 >= TARGET && i + 1 >= MIN_CONFIDENT * REPEATS {
            found = Some(*confidence);
        }
    }
    found.map(|c: f64| (c.max(FLOOR) * 1e4).round() / 1e4)
}
