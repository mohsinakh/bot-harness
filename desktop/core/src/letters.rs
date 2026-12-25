//! The part of a decision that needs no server: letter groups of the message, and a small classifier on top of them that
//! learns from the bot's example messages. Scores of Jev or Laya go into the same classifier as extra features.

use std::collections::BTreeMap;

use crate::copies::Dice;

pub const DIM: usize = 2048;
/// How closely the classifier follows the examples.
const STRENGTH: f64 = 100.0;
const FOLDS: usize = 5;
const REPEATS: usize = 3;
/// Accuracy wanted on held-out examples above the threshold; real messages are harder.
const TARGET: f64 = 0.97;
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

/// How alike each two examples are, all rows one after the other.
#[derive(Clone, Debug)]
pub struct Likeness {
    pub n: usize,
    pub rows: Vec<f64>,
}

impl Likeness {
    pub fn new(n: usize, of: impl Fn(usize, usize) -> f64) -> Likeness {
        let mut rows = vec![0.0; n * n];
        for i in 0..n {
            for j in 0..=i {
                let v = of(i, j);
                (rows[i * n + j], rows[j * n + i]) = (v, v);
            }
        }
        Likeness { n, rows }
    }
    pub fn row(&self, i: usize) -> &[f64] {
        &self.rows[i * self.n..][..self.n]
    }
    fn only(&self, keep: &[usize]) -> Likeness {
        Likeness { n: keep.len(), rows: keep.iter().flat_map(|i| { let row = self.row(*i); keep.iter().map(|j| row[*j]) }).collect() }
    }
}

/// A classifier in terms of its examples: the score of an option is the sum of alpha times the likeness to each example.
#[derive(Clone, Debug, Default)]
pub struct Solution {
    /// Per option, per example.
    pub alpha: Vec<Vec<f64>>,
    pub bias: Vec<f64>,
}

impl Solution {
    pub fn scores(&self, likeness: &[f64]) -> Vec<f64> {
        self.bias.iter().zip(&self.alpha).map(|(b, a)| b + dot(a, likeness)).collect()
    }
}

/// Eight running sums, which the compiler can do several at once.
fn dot(a: &[f64], b: &[f64]) -> f64 {
    let mut sums = [0.0; 8];
    let ((a, a_rest), (b, b_rest)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    for (a, b) in a.iter().zip(b) {
        for i in 0..8 {
            sums[i] += a[i] * b[i];
        }
    }
    sums.iter().sum::<f64>() + a_rest.iter().zip(b_rest).map(|(x, y)| x * y).sum::<f64>()
}

/// Multinomial logistic regression with every option weighing the same. Solved over examples, not features, because
/// there are a few hundred examples and thousands of features. `weight`: how much each example counts.
///
/// Newton-like steps (L-BFGS). A point is alpha (option after option), likeness x alpha, and the bias. Lengths and angles
/// are measured with the likeness in between, which takes far fewer steps, and trying a step length costs nothing.
pub fn solve(gram: &Likeness, y: &[usize], k: usize, weight: &[f64]) -> Solution {
    let n = y.len();
    let mut count = vec![0.0; k];
    y.iter().zip(weight).for_each(|(c, w)| count[*c] += w);
    let all: f64 = weight.iter().sum();
    let weight: Vec<f64> = y.iter().zip(weight).map(|(c, w)| w * all / (k as f64 * count[*c].max(1e-9)) * STRENGTH).collect();
    let nk = n * k;
    let inner = |u: &[f64], v: &[f64]| dot(&u[nk..2 * nk], &v[..nk]) + dot(&u[2 * nk..], &v[2 * nk..]);
    // The loss, and what the errors pull at: weight x (probability - truth).
    let look = |x: &[f64], pull: &mut [f64]| -> f64 {
        let mut loss = 0.5 * dot(&x[..nk], &x[nk..2 * nk]);
        let mut scores = vec![0.0; k];
        for i in 0..n {
            (0..k).for_each(|c| scores[c] = x[nk + c * n + i] + x[2 * nk + c]);
            let p = softmax(&scores, 1.0);
            loss -= weight[i] * p[y[i]].max(1e-300).ln();
            (0..k).for_each(|c| pull[c * n + i] = weight[i] * (p[c] - f64::from(u8::from(c == y[i]))));
        }
        loss
    };
    let gradient = |x: &[f64], pull: &[f64]| -> Vec<f64> {
        let mut g = vec![0.0; 2 * nk + k];
        for c in 0..k {
            let pull = &pull[c * n..][..n];
            for i in 0..n {
                g[c * n + i] = pull[i] + x[c * n + i];
                g[nk + c * n + i] = dot(gram.row(i), pull) + x[nk + c * n + i];
            }
            g[2 * nk + c] = pull.iter().sum();
        }
        g
    };
    let mut x = vec![0.0; 2 * nk + k];
    let mut pull = vec![0.0; nk];
    let mut f = look(&x, &mut pull);
    let mut g = gradient(&x, &pull);
    let mut memory: Vec<(Vec<f64>, Vec<f64>, f64)> = Vec::new();
    for _ in 0..200 {
        let mut d = g.clone();
        let mut a = Vec::new();
        for (s, v, rho) in memory.iter().rev() {
            let w = rho * inner(s, &d);
            d.iter_mut().zip(v).for_each(|(d, v)| *d -= w * v);
            a.push(w);
        }
        let size = memory.last().map_or_else(|| 1.0 / inner(&g, &g).sqrt().max(1.0), |(s, v, _)| inner(s, v) / inner(v, v));
        d.iter_mut().for_each(|d| *d *= size);
        for ((s, v, rho), w) in memory.iter().zip(a.iter().rev()) {
            let b = rho * inner(v, &d);
            d.iter_mut().zip(s).for_each(|(d, s)| *d += (w - b) * s);
        }
        let slope = -inner(&g, &d);
        if slope > -1e-9 {
            break;
        }
        // Halve the step until it helps enough. The problem is convex, so this always ends.
        let mut step = 1.0;
        let (next, nf) = loop {
            let next: Vec<f64> = x.iter().zip(&d).map(|(x, d)| x - step * d).collect();
            let nf = look(&next, &mut pull);
            if nf <= f + 1e-4 * step * slope || step < 1e-10 {
                break (next, nf);
            }
            step *= 0.5;
        };
        let ng = gradient(&next, &pull);
        let s: Vec<f64> = next.iter().zip(&x).map(|(a, b)| a - b).collect();
        let v: Vec<f64> = ng.iter().zip(&g).map(|(a, b)| a - b).collect();
        let sv = inner(&s, &v);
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
    Solution { alpha: (0..k).map(|c| x[c * n..][..n].to_vec()).collect(), bias: x[2 * nk..].to_vec() }
}

/// A few times over, for every example its scores from a classifier that saw neither it nor another copy of it.
/// `of`: which example each row is a copy of; the examples come first and are copies of themselves.
pub fn cross_validate(gram: &Likeness, y: &[usize], k: usize, weight: &[f64], of: &[usize]) -> Vec<(usize, Vec<f64>)> {
    std::thread::scope(|s| {
        let rounds: Vec<_> = (0..REPEATS).map(|r| s.spawn(move || one_round(gram, y, k, weight, of, r as u64 + 1))).collect();
        rounds.into_iter().flat_map(|r| r.join().expect("arithmetic does not fail")).collect()
    })
}

/// (row, scores)
fn one_round(gram: &Likeness, y: &[usize], k: usize, weight: &[f64], of: &[usize], seed: u64) -> Vec<(usize, Vec<f64>)> {
    let mut dice = Dice(seed);
    let mut fold = vec![0; y.len()];
    for c in 0..k {
        let mut members: Vec<usize> = (0..y.len()).filter(|i| y[*i] == c && of[*i] == *i).collect();
        for i in (1..members.len()).rev() {
            members.swap(i, dice.below(i + 1));
        }
        let shift = dice.below(FOLDS);
        members.iter().enumerate().for_each(|(n, i)| fold[*i] = (n + shift) % FOLDS);
    }
    for i in 0..y.len() {
        fold[i] = fold[of[i]];
    }
    let mut out = Vec::new();
    for f in 0..FOLDS {
        let train: Vec<usize> = (0..y.len()).filter(|i| fold[*i] != f).collect();
        if train.is_empty() || train.len() == y.len() {
            continue;
        }
        let pick = |v: &[f64]| -> Vec<f64> { train.iter().map(|j| v[*j]).collect() };
        let labels: Vec<usize> = train.iter().map(|i| y[*i]).collect();
        let solution = solve(&gram.only(&train), &labels, k, &pick(weight));
        out.extend((0..y.len()).filter(|i| fold[*i] == f).map(|i| (i, solution.scores(&pick(gram.row(i))))));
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
/// It is never below `floor`: examples are cleaner than real typing, so they flatter it.
pub fn threshold(mut rows: Vec<(f64, bool)>, floor: f64) -> Option<f64> {
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut right = 0;
    let mut found = None;
    for (i, (confidence, ok)) in rows.iter().enumerate() {
        right += usize::from(*ok);
        if right as f64 / (i + 1) as f64 >= TARGET && i + 1 >= MIN_CONFIDENT * REPEATS {
            found = Some(*confidence);
        }
    }
    found.map(|c: f64| (c.max(floor) * 1e4).round() / 1e4)
}
