//! Decides which action a message needs. Two voices, in this order:
//!
//! 1. A classifier that was trained on the bot's example messages. It reads the letters of the message, and what Laya's
//!    inner layers make of it, or the scores of Jev or of a Laya server. It acts alone only when it was right often
//!    enough on held-out examples. With Laya inside the app, Laya's own answer has a say as well when the classifier is
//!    neither sure nor lost by itself (certainty.rs).
//! 2. The LLM, for everything else (engine.rs).

use std::sync::Arc;
use std::time::Instant;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::app::Harness;
use crate::certainty::Certainty;
use crate::copies;
use crate::decide::{Decider, LAYERS};
use crate::letters::{self, Likeness};
use crate::models::{RouteDecision, RouterSpec, LLM_ANSWER};

/// Raise it when the features or the classifier change: old files are then refused.
const VERSION: u32 = 3;
/// An option with fewer examples is never chosen without the LLM.
const MIN_EXAMPLES: usize = 8;
/// How much a copy of an example counts. The example itself counts 1.
const COPY: f64 = 0.3;

/// How much the scores of Jev or Laya may count next to the letters. Which one is best depends on the engine and on the
/// bot, so the training tries them on examples it held out.
const SHARES: &[f64] = &[0.05, 0.15, 0.4, 0.75];

/// What a classifier reads next to the letters.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reads {
    Letters,
    /// The probability of each option, from Jev or a Laya server.
    Scores,
    /// What Laya's inner layers made of the message.
    Layers,
}

/// What an engine said about one text.
#[derive(Clone, Debug)]
pub enum Reading {
    Scores(Vec<f64>),
    Layers(Vec<f32>),
}

/// What one classifier learned.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Head {
    reads: Reads,
    /// How much of a row is not letters.
    share: f64,
    /// One row of numbers per feature: the letters, then what else it reads. One number per option in each.
    #[serde(with = "packed")]
    weights: Vec<f32>,
    bias: Vec<f64>,
    scale: f64,
    /// How often it was right on held-out examples.
    accuracy: f64,
    /// None: it never acts alone.
    threshold: Option<f64>,
    #[serde(with = "packed")]
    mean: Vec<f32>,
    #[serde(with = "packed")]
    spread: Vec<f32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trained {
    key: String,
    /// Decider::id() at training time, or "".
    engine: String,
    labels: Vec<String>,
    weak: Vec<String>,
    /// Letters only, and with more when an engine was there.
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

/// The features of one text, with length 1.
struct Row {
    letters: Vec<(usize, f64)>,
    other: Vec<f32>,
}

/// Probabilities as scores that a linear classifier can use: "twice as likely" is the same step everywhere.
fn logs(p: &[f64]) -> Vec<f32> {
    let l: Vec<f64> = p.iter().map(|p| (p + 1e-4).ln()).collect();
    let mean = l.iter().sum::<f64>() / l.len().max(1) as f64;
    l.iter().map(|v| (v - mean) as f32).collect()
}

impl Reading {
    fn numbers(&self) -> std::borrow::Cow<'_, [f32]> {
        match self {
            Reading::Scores(p) => logs(p).into(),
            Reading::Layers(l) => l.into(),
        }
    }
    fn kind(&self) -> Reads {
        if matches!(self, Reading::Scores(_)) { Reads::Scores } else { Reads::Layers }
    }
}

/// `other`: numbers in one or more parts of the same size. Each part is brought to one size and weighs the same.
fn features(text: &str, other: Option<(&[f32], usize)>, share: f64, mean: &[f32], spread: &[f32]) -> Row {
    let mut letters = letters::of(text);
    let Some((numbers, parts)) = other else { return Row { letters, other: Vec::new() } };
    letters.iter_mut().for_each(|(_, v)| *v *= (1.0 - share).sqrt());
    let mut other: Vec<f32> = numbers.iter().zip(mean).zip(spread).map(|((v, m), s)| (v - m) / s).collect();
    for part in other.chunks_mut(numbers.len() / parts) {
        let length = part.iter().map(|v| v * v).sum::<f32>().sqrt() + 1e-9;
        let size = (share / parts as f64).sqrt() as f32 / length;
        part.iter_mut().for_each(|v| *v *= size);
    }
    Row { letters, other }
}

fn likeness(a: &Row, b: &Row) -> f64 {
    let (x, y) = (&a.letters, &b.letters);
    let (mut i, mut j, mut sum) = (0, 0, 0.0);
    while i < x.len() && j < y.len() {
        match x[i].0.cmp(&y[j].0) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                sum += x[i].1 * y[j].1;
                (i, j) = (i + 1, j + 1);
            }
        }
    }
    let mut sums = [0.0f32; 16];
    for (x, y) in a.other.chunks(16).zip(b.other.chunks(16)) {
        x.iter().zip(y).zip(&mut sums).for_each(|((x, y), s)| *s += x * y);
    }
    sum + f64::from(sums.iter().sum::<f32>())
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

/// What a classifier learns from: the examples, then the copies of them.
struct Lesson<'a> {
    texts: Vec<&'a str>,
    y: Vec<usize>,
    /// Which example each text is a copy of. An example is a copy of itself.
    of: Vec<usize>,
    options: usize,
    /// Options with too few examples.
    weak: &'a [usize],
}

impl Head {
    fn parts(reads: Reads) -> usize {
        if reads == Reads::Layers { LAYERS.len() } else { 1 }
    }

    fn probabilities(&self, text: &str, reading: Option<&Reading>) -> Vec<f64> {
        let k = self.bias.len();
        let mut out = self.bias.clone();
        let mut add = |i: usize, v: f64| {
            if let Some(w) = self.weights.get(i * k..(i + 1) * k) {
                out.iter_mut().zip(w).for_each(|(o, w)| *o += v * f64::from(*w));
            }
        };
        let numbers = reading.map(Reading::numbers);
        let row = features(text, numbers.as_deref().map(|n| (n, Self::parts(self.reads))), self.share, &self.mean, &self.spread);
        row.letters.iter().for_each(|(i, v)| add(*i, *v));
        row.other.iter().enumerate().for_each(|(i, v)| add(letters::DIM + i, f64::from(*v)));
        letters::softmax(&out, self.scale)
    }

    fn fit(lesson: &Lesson, readings: Option<&[Reading]>) -> (Head, Outcome) {
        let (k, y) = (lesson.options, &lesson.y);
        let reads = readings.and_then(|r| r.first()).map_or(Reads::Letters, Reading::kind);
        let numbers: Vec<_> = readings.into_iter().flatten().map(Reading::numbers).collect();
        let size = numbers.first().map_or(0, |n| n.len());
        // The usual values come from the examples alone; the copies repeat them.
        let own: Vec<&[f32]> = numbers.iter().zip(&lesson.of).enumerate().filter(|(i, (_, of))| i == *of).map(|(_, (n, _))| &**n).collect();
        let n = own.len().max(1) as f32;
        let mean: Vec<f32> = (0..size).map(|c| own.iter().map(|r| r[c]).sum::<f32>() / n).collect();
        let spread: Vec<f32> = (0..size).map(|c| (own.iter().map(|r| (r[c] - mean[c]).powi(2)).sum::<f32>() / n).sqrt() + 1e-6).collect();
        let weight: Vec<f64> = lesson.of.iter().enumerate().map(|(i, of)| if i == *of { 1.0 } else { COPY }).collect();
        // Every layer weighs as much as the letters. For scores the best share is tried out.
        let layers = LAYERS.len() as f64;
        let shares: &[f64] = match reads {
            Reads::Letters => &[0.0],
            Reads::Scores => SHARES,
            Reads::Layers => &[layers / (layers + 1.0)],
        };
        let tries = shares.iter().map(|share| {
            let rows: Vec<Row> = lesson.texts.iter().enumerate()
                .map(|(i, t)| features(t, numbers.get(i).map(|n| (&**n, Self::parts(reads))), *share, &mean, &spread)).collect();
            let gram = Likeness::new(rows.len(), |i, j| likeness(&rows[i], &rows[j]));
            let held_out = letters::cross_validate(&gram, y, k, &weight, &lesson.of);
            let judged: Vec<(usize, Vec<f64>)> = held_out.iter().map(|(i, s)| (y[*i], s.clone())).collect();
            let scale = letters::fit_scale(&judged);
            (letters::surprise(&judged, scale), *share, rows, gram, held_out, scale)
        });
        let (_, share, rows, gram, held_out, scale) = tries.min_by(|a, b| a.0.total_cmp(&b.0)).expect("there is a first share");
        let judged: Vec<(usize, f64, bool)> = held_out.iter().filter(|(i, _)| lesson.of[*i] == *i).map(|(i, s)| {
            let p = letters::softmax(s, scale);
            let b = best(&p);
            (b, p[b], b == y[*i])
        }).collect();
        let floor = if reads == Reads::Layers { 0.9 } else { 0.95 };
        let threshold = letters::threshold(judged.iter().filter(|(b, ..)| !lesson.weak.contains(b)).map(|(_, c, ok)| (*c, *ok)).collect(), floor);
        let alone: Vec<bool> = judged.iter().filter(|(b, c, _)| !lesson.weak.contains(b) && threshold.is_some_and(|t| *c >= t)).map(|j| j.2).collect();
        let rate = |flags: &[bool]| (flags.iter().filter(|f| **f).count() as f64 / flags.len().max(1) as f64 * 1e3).round() / 1e3;
        let outcome = Outcome {
            accuracy: rate(&judged.iter().map(|j| j.2).collect::<Vec<_>>()),
            alone: (alone.len() as f64 / judged.len().max(1) as f64 * 1e3).round() / 1e3,
            alone_right: (!alone.is_empty()).then(|| rate(&alone)),
        };

        let solution = letters::solve(&gram, y, k, &weight);
        let mut weights = vec![0.0f64; (letters::DIM + size) * k];
        for (c, alpha) in solution.alpha.iter().enumerate() {
            for (row, a) in rows.iter().zip(alpha) {
                row.letters.iter().for_each(|(i, v)| weights[i * k + c] += v * a);
                row.other.iter().enumerate().for_each(|(i, v)| weights[(letters::DIM + i) * k + c] += f64::from(*v) * a);
            }
        }
        (Head { reads, share, weights: weights.iter().map(|w| *w as f32).collect(), bias: solution.bias, scale, accuracy: outcome.accuracy, threshold, mean, spread }, outcome)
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

/// The texts that an engine reads before a bot learns: the examples, and for Laya inside the app also the copies.
/// With each comes the example it is a copy of. A copy that Jev reads would cost money.
fn texts_to_read(spec: &RouterSpec, with_copies: bool) -> Vec<(String, usize)> {
    let own: Vec<(String, usize)> = unique(spec).iter().enumerate().map(|(i, (t, _))| (t.to_string(), i)).collect();
    let more: Vec<(String, usize)> = own.iter().filter(|_| with_copies).flat_map(|(t, i)| copies::of(t).into_iter().map(|c| (c, *i))).collect();
    [own, more].concat()
}

/// Learns from the examples. `readings`: what the engine said about each of `texts_to_read`.
fn learn(spec: &RouterSpec, engine: &str, readings: Option<&[Reading]>) -> Option<(Trained, Vec<Outcome>)> {
    let (examples, labels) = (unique(spec), spec.labels());
    let count = |c: usize| examples.iter().filter(|(_, y)| *y == c).count();
    if (0..labels.len()).filter(|c| count(*c) > 0).count() < 2 {
        return None;
    }
    let weak: Vec<usize> = (0..labels.len()).filter(|c| count(*c) < MIN_EXAMPLES).collect();
    let fit = |readings: Option<&[Reading]>| {
        let all = texts_to_read(spec, matches!(readings, Some([Reading::Layers(_), ..]))); // copies do not help the letters alone
        let lesson = Lesson { texts: all.iter().map(|(t, _)| t.as_str()).collect(), y: all.iter().map(|(_, i)| examples[*i].1).collect(),
            of: all.iter().map(|(_, i)| *i).collect(), options: labels.len(), weak: &weak };
        Head::fit(&lesson, readings)
    };
    let mut fits = vec![fit(None)];
    if readings.is_some() {
        fits.push(fit(readings));
    }
    let (heads, outcomes) = fits.into_iter().unzip();
    let weak = weak.iter().map(|c| labels[*c].clone()).collect();
    Some((Trained { key: key(spec), engine: engine.into(), labels, weak, heads }, outcomes))
}

impl Trained {
    /// The decision from the best classifier there is data for.
    /// `formula`: how sure that is. `ask`: gets Laya's own answer, one probability per option. That is slow, so it is only
    /// called when it can change whether the app acts alone, or always with `thorough`.
    fn decide(&self, text: &str, reading: Option<&Reading>, formula: Option<&Certainty>, thorough: bool, ask: impl FnOnce(&Certainty) -> Option<Vec<f64>>) -> RouteDecision {
        let head = self.heads.iter().rev().find(|h| h.reads == Reads::Letters || reading.is_some_and(|r| r.kind() == h.reads)).expect("letters are always there");
        let p = head.probabilities(text, reading.filter(|_| head.reads != Reads::Letters));
        let llm_answer = self.labels.iter().position(|l| l == LLM_ANSWER);
        let verdict = formula.filter(|_| head.reads == Reads::Layers).and_then(|f| f.quick(&p, text, llm_answer, head.accuracy).filter(|v| v.sure || !thorough)
            .or_else(|| ask(f).filter(|own| own.len() == p.len()).map(|own| f.judge(&p, &own, text, llm_answer, head.accuracy))));
        let (p, b, confidence, sure) = match verdict {
            Some(v) => (v.probabilities, v.pick, v.certainty, v.sure),
            None => {
                let b = best(&p);
                let c = p[b];
                (p, b, c, head.threshold.is_some_and(|t| c >= t))
            }
        };
        RouteDecision {
            label: self.labels[b].clone(),
            confidence: (confidence * 1e4).round() / 1e4,
            sure: sure && !self.weak.contains(&self.labels[b]),
            source: if head.reads == Reads::Letters { "letters".into() } else { self.engine.split(' ').next().unwrap_or("").into() },
            probabilities: self.labels.iter().zip(&p).map(|(l, v)| (l.clone(), json!((v * 1e4).round() / 1e4))).collect(),
            ms: 0.0,
        }
    }
}

impl Harness {
    /// Trains the bot's decision and fills in the report. Without Jev or Laya it still learns from the letters.
    pub fn train_router(&self, bot_id: &str, mut spec: RouterSpec) -> Result<RouterSpec, String> {
        let started = Instant::now();
        let decider = self.decider();
        let texts: Vec<String> = texts_to_read(&spec, decider.as_ref().is_some_and(Decider::reads_layers)).into_iter().map(|(t, _)| t).collect();
        let mut warnings: Vec<String> = Vec::new();
        let readings = decider.as_ref().and_then(|d| self.readings(d, &spec, &texts).map_err(|e| {
            warnings.push(format!("{e} Until it answers, the bot decides without {}, and the LLM decides whenever that is not clear.", d.name()));
        }).ok());
        let engine = decider.as_ref().filter(|_| readings.is_some()).map(|d| d.id()).unwrap_or_default();
        let learned = learn(&spec, &engine, readings.as_deref());
        let mut report = json!({"engine": engine, "examples": unique(&spec).len()});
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
        let (decision, asked) = self.decide(bot_id, spec, text, false);
        self.home.log("route.decide", json!({"bot_id": bot_id, "text": crate::text::first(text, 500), "decision": decision, "own_answer": asked}));
        decision
    }

    /// The most likely option when no LLM can be asked. Here a slower and better guess is worth the wait.
    pub fn best_guess(&self, bot_id: &str, spec: &RouterSpec, text: &str) -> String {
        self.decide(bot_id, spec, text, true).0.label
    }

    /// The decision, and whether Laya was asked for its own answer.
    fn decide(&self, bot_id: &str, spec: &RouterSpec, text: &str, thorough: bool) -> (RouteDecision, bool) {
        let started = Instant::now();
        let trained = self.trained(bot_id, spec);
        let mut asked = false;
        let mut decision = match &trained {
            Some(t) if !text.trim().is_empty() => {
                let decider = self.decider().filter(|d| d.id() == t.engine);
                let scores = decider.as_ref().and_then(|d| self.readings(d, spec, &[text.trim().to_string()]).ok()).and_then(|s| s.into_iter().next());
                let formula = decider.as_ref().filter(|_| scores.is_some()).and_then(Decider::formula);
                t.decide(text, scores.as_ref(), formula.as_ref(), thorough, |f| {
                    asked = true;
                    self.own_answer(decider.as_ref()?, f, spec, text.trim())
                })
            }
            _ => RouteDecision { label: LLM_ANSWER.into(), confidence: 0.0, sure: false, source: "none".into(), probabilities: Map::new(), ms: 0.0 },
        };
        decision.ms = (started.elapsed().as_secs_f64() * 1e4).round() / 10.0;
        (decision, asked)
    }
}

/// What the classifier and Laya's own answer say about one message, each with its time. For examples/voices.rs.
pub struct Voices {
    pub learned: Vec<f64>,
    pub own: Vec<f64>,
    pub accuracy: f64,
    pub ms: [f64; 2],
}

impl Harness {
    pub fn voices(&self, bot_id: &str, spec: &RouterSpec, text: &str) -> Option<Voices> {
        let started = Instant::now();
        let (trained, decider) = (self.trained(bot_id, spec)?, self.decider()?);
        let reading = self.readings(&decider, spec, &[text.trim().to_string()]).ok()?.pop()?;
        let head = trained.heads.iter().rev().find(|h| h.reads == reading.kind())?;
        let learned = head.probabilities(text, Some(&reading));
        let first = started.elapsed().as_secs_f64() * 1e3;
        let own = self.own_answer(&decider, &decider.formula()?, spec, text.trim())?;
        Some(Voices { learned, own, accuracy: head.accuracy, ms: [first, started.elapsed().as_secs_f64() * 1e3 - first] })
    }
}

/// For examples/measure.rs: learns, then decides for each text.
pub fn measure(spec: &RouterSpec, engine: &str, readings: Option<&[Reading]>, texts: &[(String, Option<Reading>)]) -> Vec<RouteDecision> {
    let (trained, _) = learn(spec, engine, readings).expect("enough examples");
    texts.iter().map(|(t, s)| trained.decide(t, s.as_ref(), None, false, |_| None)).collect()
}

/// The texts that `readings` must cover, in order.
pub fn examples(spec: &RouterSpec, with_copies: bool) -> Vec<String> {
    texts_to_read(spec, with_copies).into_iter().map(|(t, _)| t).collect()
}
