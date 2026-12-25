//! Decides which action a message needs. Three voices, in this order:
//!
//! 1. A classifier that was trained on the bot's example messages. It reads the letters of the message, and the scores of
//!    Jev or Laya when one of them is set up. It acts alone only when it was right often enough on held-out examples.
//! 2. The LLM, for everything else (engine.rs).

use std::sync::Arc;
use std::time::Instant;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::app::Harness;
use crate::letters;
use crate::models::{RouteDecision, RouterSpec, LLM_ANSWER};

/// Raise it when the features or the classifier change: old files are then refused.
const VERSION: u32 = 1;
/// An option with fewer examples is never chosen without the LLM.
const MIN_EXAMPLES: usize = 8;

/// How much the scores of Jev or Laya may count next to the letters. Which one is best depends on the engine and on the
/// bot, so the training tries them on examples it held out.
const SHARES: &[f64] = &[0.05, 0.15, 0.4, 0.75];

/// What one classifier learned. `scored`: it also reads the scores of Jev or Laya.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Head {
    scored: bool,
    /// One of SHARES.
    share: f64,
    /// (letters.DIM + options when scored) rows of one number per option.
    #[serde(with = "packed")]
    weights: Vec<f32>,
    bias: Vec<f64>,
    scale: f64,
    /// None: it never acts alone.
    threshold: Option<f64>,
    mean: Vec<f64>,
    spread: Vec<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trained {
    key: String,
    /// Decider::id() at training time, or "".
    engine: String,
    labels: Vec<String>,
    weak: Vec<String>,
    /// Letters only, and with scores when an engine was there.
    heads: Vec<Head>,
}

mod packed {
    use super::*;
    use serde::{Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &[f32], s: S) -> Result<S::Ok, S::Error> {
        let bytes: Vec<u8> = v.iter().flat_map(|f| f.to_le_bytes()).collect();
        s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(bytes))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<f32>, D::Error> {
        let bytes = base64::engine::general_purpose::STANDARD.decode(String::deserialize(d)?).map_err(serde::de::Error::custom)?;
        Ok(bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
    }
}

type Sparse = Vec<(usize, f64)>;

/// Probabilities as scores that a linear classifier can use: "twice as likely" is the same step everywhere.
fn logs(p: &[f64]) -> Vec<f64> {
    let l: Vec<f64> = p.iter().map(|p| (p + 1e-4).ln()).collect();
    let mean = l.iter().sum::<f64>() / l.len().max(1) as f64;
    l.iter().map(|v| v - mean).collect()
}

/// One row per text, with length 1.
fn features(text: &str, scores: Option<&[f64]>, share: f64, mean: &[f64], spread: &[f64]) -> Sparse {
    let mut row = letters::of(text);
    if let Some(p) = scores {
        let s: Vec<f64> = logs(p).iter().zip(mean).zip(spread).map(|((v, m), s)| (v - m) / s).collect();
        let length = s.iter().map(|v| v * v).sum::<f64>().sqrt() + 1e-9;
        row.iter_mut().for_each(|(_, v)| *v *= (1.0 - share).sqrt());
        row.extend(s.iter().enumerate().map(|(i, v)| (letters::DIM + i, v / length * share.sqrt())));
    }
    row
}

fn likeness(a: &Sparse, b: &Sparse) -> f64 {
    let (mut i, mut j, mut sum) = (0, 0, 0.0);
    while i < a.len() && j < b.len() {
        match a[i].0.cmp(&b[j].0) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                sum += a[i].1 * b[j].1;
                (i, j) = (i + 1, j + 1);
            }
        }
    }
    sum
}

fn best(p: &[f64]) -> usize {
    (0..p.len()).max_by(|a, b| p[*a].total_cmp(&p[*b])).unwrap_or(0)
}

/// How a classifier did on examples that it had not seen.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    pub accuracy: f64,
    pub alone: f64,
    pub alone_right: Option<f64>,
}

impl Head {
    fn probabilities(&self, text: &str, scores: Option<&[f64]>) -> Vec<f64> {
        let k = self.bias.len();
        let mut out = self.bias.clone();
        for (i, v) in features(text, scores, self.share, &self.mean, &self.spread) {
            for (c, o) in out.iter_mut().enumerate() {
                *o += v * f64::from(self.weights.get(i * k + c).copied().unwrap_or(0.0));
            }
        }
        letters::softmax(&out, self.scale)
    }

    fn fit(texts: &[&str], y: &[usize], k: usize, weak: &[usize], scores: Option<&[Vec<f64>]>) -> (Head, Outcome) {
        let n = texts.len() as f64;
        let rows: Vec<Vec<f64>> = scores.into_iter().flatten().map(|p| logs(p)).collect();
        let over = |f: &dyn Fn(usize) -> f64| -> Vec<f64> { (0..if rows.is_empty() { 0 } else { k }).map(f).collect() };
        let mean = over(&|c| rows.iter().map(|r| r[c]).sum::<f64>() / n);
        let spread = over(&|c| (rows.iter().map(|r| (r[c] - mean[c]).powi(2)).sum::<f64>() / n).sqrt() + 1e-6);
        let tries = SHARES.iter().take(if scores.is_some() { SHARES.len() } else { 1 }).map(|share| {
            let x: Vec<Sparse> = texts.iter().enumerate().map(|(i, t)| features(t, scores.map(|s| s[i].as_slice()), *share, &mean, &spread)).collect();
            let gram: Vec<Vec<f64>> = x.iter().map(|a| x.iter().map(|b| likeness(a, b)).collect()).collect();
            let held_out = letters::cross_validate(&gram, y, k);
            let scale = letters::fit_scale(&held_out);
            (letters::surprise(&held_out, scale), *share, x, gram, held_out, scale)
        });
        let (_, share, x, gram, held_out, scale) = tries.min_by(|a, b| a.0.total_cmp(&b.0)).expect("there is a first share");
        let judged: Vec<(usize, f64, bool)> = held_out.iter().map(|(y, s)| {
            let p = letters::softmax(s, scale);
            let b = best(&p);
            (b, p[b], b == *y)
        }).collect();
        let threshold = letters::threshold(judged.iter().filter(|(b, ..)| !weak.contains(b)).map(|(_, c, ok)| (*c, *ok)).collect());
        let alone: Vec<bool> = judged.iter().filter(|(b, c, _)| !weak.contains(b) && threshold.is_some_and(|t| *c >= t)).map(|j| j.2).collect();
        let rate = |flags: &[bool]| (flags.iter().filter(|f| **f).count() as f64 / flags.len().max(1) as f64 * 1e3).round() / 1e3;
        let outcome = Outcome {
            accuracy: rate(&judged.iter().map(|j| j.2).collect::<Vec<_>>()),
            alone: (alone.len() as f64 / judged.len().max(1) as f64 * 1e3).round() / 1e3,
            alone_right: (!alone.is_empty()).then(|| rate(&alone)),
        };

        let solution = letters::solve(&gram, y, k);
        let mut weights = vec![0.0f64; (letters::DIM + if rows.is_empty() { 0 } else { k }) * k];
        for (row, a) in x.iter().zip(&solution.alpha) {
            for (i, v) in row {
                a.iter().enumerate().for_each(|(c, a)| weights[i * k + c] += v * a);
            }
        }
        (Head { scored: scores.is_some(), share, weights: weights.iter().map(|w| *w as f32).collect(), bias: solution.bias, scale, threshold, mean, spread }, outcome)
    }
}

fn key(spec: &RouterSpec) -> String {
    let mut options: Vec<(&String, &Value)> = spec.options.iter().collect();
    options.sort_by(|a, b| a.0.cmp(b.0));
    Sha256::digest(json!([VERSION, options]).to_string()).iter().map(|b| format!("{b:02x}")).collect()
}

/// (text, label) without repeats.
fn unique(spec: &RouterSpec) -> Vec<(&str, usize)> {
    let labels = spec.labels();
    let mut seen = std::collections::HashSet::new();
    spec.examples.iter().filter_map(|e| Some((e.text.trim(), labels.iter().position(|l| *l == e.label)?)))
        .filter(|(t, _)| !t.is_empty() && seen.insert(crate::text::squeeze(&t.to_lowercase()))).collect()
}

/// Learns from the examples. `scores`: what the engine said about each of them, in the order of `unique`.
fn learn(spec: &RouterSpec, engine: &str, scores: Option<&[Vec<f64>]>) -> Option<(Trained, Vec<Outcome>)> {
    let (examples, labels) = (unique(spec), spec.labels());
    let (texts, y): (Vec<&str>, Vec<usize>) = examples.into_iter().unzip();
    let count = |c: usize| y.iter().filter(|v| **v == c).count();
    if (0..labels.len()).filter(|c| count(*c) > 0).count() < 2 {
        return None;
    }
    let weak: Vec<usize> = (0..labels.len()).filter(|c| count(*c) < MIN_EXAMPLES).collect();
    let mut fits = vec![Head::fit(&texts, &y, labels.len(), &weak, None)];
    if scores.is_some() {
        fits.push(Head::fit(&texts, &y, labels.len(), &weak, scores));
    }
    let (heads, outcomes) = fits.into_iter().unzip();
    let weak = weak.iter().map(|c| labels[*c].clone()).collect();
    Some((Trained { key: key(spec), engine: engine.into(), labels, weak, heads }, outcomes))
}

impl Trained {
    /// The decision from the best classifier there is data for.
    fn decide(&self, text: &str, scores: Option<&[f64]>) -> RouteDecision {
        let head = self.heads.iter().rev().find(|h| !h.scored || scores.is_some()).expect("letters are always there");
        let p = head.probabilities(text, scores.filter(|_| head.scored));
        let b = best(&p);
        let sure = head.threshold.is_some_and(|t| p[b] >= t) && !self.weak.contains(&self.labels[b]);
        RouteDecision {
            label: self.labels[b].clone(),
            confidence: (p[b] * 1e4).round() / 1e4,
            sure,
            source: if head.scored { self.engine.split(' ').next().unwrap_or("").into() } else { "letters".into() },
            probabilities: self.labels.iter().zip(&p).map(|(l, v)| (l.clone(), json!((v * 1e4).round() / 1e4))).collect(),
            ms: 0.0,
        }
    }
}

impl Harness {
    /// Trains the bot's decision and fills in the report. Without Jev or Laya it still learns from the letters.
    pub fn train_router(&self, bot_id: &str, mut spec: RouterSpec) -> Result<RouterSpec, String> {
        let started = Instant::now();
        let texts: Vec<String> = unique(&spec).iter().map(|(t, _)| t.to_string()).collect();
        let decider = self.decider();
        let mut warnings: Vec<String> = Vec::new();
        let scores = decider.as_ref().and_then(|d| self.option_scores(d, &spec, &texts).map_err(|e| {
            warnings.push(format!("{e} Until it answers, the bot decides without {}, and the LLM decides whenever that is not clear.", d.name()));
        }).ok());
        let engine = decider.as_ref().filter(|_| scores.is_some()).map(|d| d.id()).unwrap_or_default();
        let learned = learn(&spec, &engine, scores.as_deref());
        let mut report = json!({"engine": engine, "examples": texts.len()});
        let path = self.home.bot_dir(bot_id)?.join("router.json");
        match &learned {
            Some((trained, outcomes)) => {
                for l in &trained.weak {
                    warnings.push(format!("Too few examples for {l:?} (at least {MIN_EXAMPLES} are needed): messages for it always go to the LLM."));
                }
                let (o, head) = (outcomes.last().cloned().unwrap_or_default(), trained.heads.last());
                report["accuracy"] = json!(o.accuracy);
                report["alone"] = json!(o.alone);
                report["alone_right"] = json!(o.alone_right);
                report["threshold"] = json!(head.and_then(|h| h.threshold));
                if head.is_some_and(|h| h.threshold.is_none()) {
                    warnings.push("The examples are too few or too alike to know when the decision is right, so every message goes to the LLM.".into());
                }
                self.home.write_json(&path, trained).map_err(|e| e.to_string())?;
                self.routers.lock().unwrap().insert(bot_id.into(), Arc::new(trained.clone()));
            }
            None => {
                warnings.push("Too few examples to learn from, so the LLM decides for every message.".into());
                let _ = std::fs::remove_file(&path);
                self.routers.lock().unwrap().remove(bot_id);
            }
        }
        report["warnings"] = json!(warnings);
        report["seconds"] = json!((started.elapsed().as_secs_f64() * 10.0).round() / 10.0);
        self.home.log("route.train", json!({"bot_id": bot_id, "options": spec.labels(), "report": report}));
        spec.report = report.as_object().cloned().unwrap_or_default();
        Ok(spec)
    }

    fn trained(&self, bot_id: &str, spec: &RouterSpec) -> Option<Arc<Trained>> {
        let known = self.routers.lock().unwrap().get(bot_id).cloned();
        let trained = known.or_else(|| {
            let t: Arc<Trained> = Arc::new(self.home.read_json(&self.home.bot_dir(bot_id).ok()?.join("router.json"))?);
            self.routers.lock().unwrap().insert(bot_id.into(), t.clone());
            Some(t)
        })?;
        (trained.key == key(spec) && !trained.heads.is_empty()).then_some(trained)
    }

    /// True when Jev or Laya was set up, changed or removed since this bot learned.
    pub fn router_is_old(&self, bot_id: &str, spec: &RouterSpec) -> bool {
        self.trained(bot_id, spec).is_none_or(|t| t.engine != self.decider().map(|d| d.id()).unwrap_or_default())
    }

    pub fn route(&self, bot_id: &str, spec: &RouterSpec, text: &str) -> RouteDecision {
        let started = Instant::now();
        let trained = self.trained(bot_id, spec);
        let mut decision = match &trained {
            Some(t) if !text.trim().is_empty() => {
                let scores = self.decider().filter(|d| d.id() == t.engine)
                    .and_then(|d| self.option_scores(&d, spec, &[text.trim().to_string()]).ok()).and_then(|s| s.into_iter().next());
                t.decide(text, scores.as_deref())
            }
            _ => RouteDecision { label: LLM_ANSWER.into(), confidence: 0.0, sure: false, source: "none".into(), probabilities: Map::new(), ms: 0.0 },
        };
        decision.ms = (started.elapsed().as_secs_f64() * 1e4).round() / 10.0;
        self.home.log("route.decide", json!({"bot_id": bot_id, "text": crate::text::first(text, 500), "decision": decision}));
        decision
    }
}

/// For examples/measure.rs: learns, then decides for each text.
pub fn measure(spec: &RouterSpec, engine: &str, scores: Option<&[Vec<f64>]>, texts: &[(String, Option<Vec<f64>>)]) -> Vec<RouteDecision> {
    let (trained, _) = learn(spec, engine, scores).expect("enough examples");
    texts.iter().map(|(t, s)| trained.decide(t, s.as_deref())).collect()
}

/// The texts that `scores` must cover, in order.
pub fn examples(spec: &RouterSpec) -> Vec<String> {
    unique(spec).iter().map(|(t, _)| t.to_string()).collect()
}
