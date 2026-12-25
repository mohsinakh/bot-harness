//! Laya's own way of deciding: the question, its options and the message are one text, and a small head on top of all layers
//! says how well each option fits. Reading the options takes time, so it is slower than `Laya::read`.

use std::ops::Range;

use crate::crew::Crew;
use crate::encoder::Encoder;
use crate::maths::{gelu, normalise, softmax, times_plain, Matrix};
use crate::tokens::Tokens;

/// The most tokens that one option may take.
const OPTION: usize = 48;
/// Texts that are answered at once.
const TOGETHER: usize = 4;
const EPS: f32 = 1e-5;

struct Norm {
    scale: Vec<f32>,
    shift: Vec<f32>,
}

struct Linear {
    weights: Range<usize>,
    shift: Vec<f32>,
}

struct Layer {
    before_attention: Norm,
    asks: Linear, // query, key and value in one
    attention_out: Linear,
    before_wide: Norm,
    wide: Linear,
    narrow: Linear,
}

/// What stands on top of the encoder.
pub struct Head {
    last_norm: Vec<f32>,
    /// Added to every token: "this is a choice".
    kind: Vec<f32>,
    layers: Vec<Layer>,
    scorer_norm: Norm,
    scorer_in: Linear,
    scorer_out: Linear,
}

impl Norm {
    fn of(&self, x: &[f32]) -> Vec<f32> {
        let mut out = vec![0.0; x.len()];
        normalise(x, &self.scale, EPS, &mut out);
        out.chunks_exact_mut(self.shift.len()).for_each(|row| row.iter_mut().zip(&self.shift).for_each(|(o, s)| *o += s));
        out
    }
}

impl Linear {
    fn of(&self, crew: &Crew, encoder: &Encoder, x: &[f32], columns: usize) -> Vec<f32> {
        let m = Matrix { weights: encoder.numbers(&self.weights), columns };
        let mut out = vec![0.0; x.len() / columns * m.rows()];
        m.times(crew, x, &mut out);
        out.chunks_exact_mut(m.rows()).for_each(|row| row.iter_mut().zip(&self.shift).for_each(|(o, s)| *o += s));
        out
    }
}

/// A question that is ready for any number of messages.
pub struct Question {
    ids: Vec<u32>,
    /// Where each option starts.
    options: Vec<usize>,
}

impl Question {
    /// `options`: a name and what it stands for. `room`: the most tokens that all of it may take.
    pub fn new(tokens: &Tokens, question: &str, options: &[(String, String)], room: usize) -> Question {
        let clean = |t: &str| t.replace(tokens.mask_word(), " ");
        let mut parts: Vec<Vec<u32>> = options.iter().map(|(name, about)| {
            let mut ids = tokens.ids(&clean(&if about.is_empty() { format!(" {name}") } else { format!(" {name}: {about}") }));
            ids.truncate(OPTION);
            ids.insert(0, tokens.mask());
            ids
        }).collect();
        let used = |parts: &[Vec<u32>]| parts.iter().map(Vec::len).sum::<usize>();
        if room < used(&parts) + 16 {
            let each = ((room - 16) / parts.len().max(1)).max(4);
            parts.iter_mut().for_each(|p| p.truncate(each));
        }
        let mut asked = tokens.ids(&format!("choice question: {}", clean(question)));
        asked.truncate(room.saturating_sub(used(&parts)).max(8));
        let mut ids = tokens.framed(&asked);
        let end = ids[ids.len() - 1];
        let options = parts.into_iter().map(|p| { let at = ids.len(); ids.extend(p); at }).collect();
        ids.push(end);
        Question { ids, options }
    }
}

impl Head {
    /// None when the weights have no head, or one of another form.
    pub fn open(e: &Encoder) -> Option<Head> {
        let h = e.size();
        let norm = |name: &str| Some(Norm { scale: e.vector(&format!("{name}.weight"), h)?, shift: e.vector(&format!("{name}.bias"), h)? });
        let linear = |name: &str, dash: char, rows: usize, columns: usize| Some(Linear {
            weights: e.place(&format!("{name}{dash}weight"), rows * columns)?, shift: e.vector(&format!("{name}{dash}bias"), rows)? });
        let layer = |i: usize| {
            let n = |part: &str| format!("head.layers.{i}.{part}");
            Some(Layer {
                before_attention: norm(&n("norm1"))?, asks: linear(&n("self_attn.in_proj"), '_', 3 * h, h)?,
                attention_out: linear(&n("self_attn.out_proj"), '.', h, h)?, before_wide: norm(&n("norm2"))?,
                wide: linear(&n("linear1"), '.', 4 * h, h)?, narrow: linear(&n("linear2"), '.', h, 4 * h)?,
            })
        };
        let layers: Vec<Layer> = (0..).map_while(layer).collect();
        if layers.is_empty() {
            return None;
        }
        Some(Head {
            last_norm: e.vector("encoder.final_norm.weight", h)?,
            kind: e.vector_of("type_emb.weight", 3 * h, h)?,
            layers, scorer_norm: norm("scorer.0")?, scorer_in: linear("scorer.1", '.', h, h)?, scorer_out: linear("scorer.3", '.', 1, h)?,
        })
    }

    /// For each text, how likely each option of the question is.
    pub fn answer(&self, crew: &Crew, e: &Encoder, question: &Question, texts: &[Vec<u32>]) -> Vec<Vec<f32>> {
        texts.chunks(TOGETHER).flat_map(|part| self.some(crew, e, question, part)).collect()
    }

    fn some(&self, crew: &Crew, e: &Encoder, question: &Question, texts: &[Vec<u32>]) -> Vec<Vec<f32>> {
        let h = e.size();
        let end = question.ids[question.ids.len() - 1];
        let all: Vec<Vec<u32>> = texts.iter().map(|t| [&question.ids, &t[..], &[end]].concat()).collect();
        let mut x = Vec::new();
        e.run(crew, &all, e.layers(), |layer, rows| if layer == e.layers() { x = rows.to_vec() });
        let mut rest = &x[..];
        all.iter().map(|ids| {
            let (rows, after) = rest.split_at(ids.len() * h);
            rest = after;
            let mut x = vec![0.0; rows.len()];
            normalise(rows, &self.last_norm, e.eps(), &mut x);
            x.chunks_exact_mut(h).for_each(|row| row.iter_mut().zip(&self.kind).for_each(|(x, k)| *x += k));
            for (i, layer) in self.layers.iter().enumerate() {
                // After the last layer only the options are looked at.
                let wanted: Vec<usize> = if i + 1 == self.layers.len() { question.options.clone() } else { (0..ids.len()).collect() };
                x = layer.pass(crew, e, &x, &wanted);
            }
            let mut x = self.scorer_in.of(crew, e, &self.scorer_norm.of(&x), h);
            gelu(&mut x);
            let mut scores = self.scorer_out.of(crew, e, &x, h);
            softmax(&mut scores);
            scores
        }).collect()
    }
}

impl Layer {
    /// Every token of `wanted` gathers from all tokens of the text.
    fn pass(&self, crew: &Crew, e: &Encoder, x: &[f32], wanted: &[usize]) -> Vec<f32> {
        let (h, n) = (e.size(), x.len() / e.size());
        let heads = (h / 64).max(1);
        let d = h / heads;
        let asks = self.asks.of(crew, e, &self.before_attention.of(x), h);
        let part = |t: usize, k: usize, head: usize| &asks[t * 3 * h + k * h + head * d..][..d];
        let mut found = vec![0.0f32; wanted.len() * h];
        for head in 0..heads {
            let gather = |k: usize, tokens: &mut dyn Iterator<Item = usize>| -> Vec<f32> { tokens.flat_map(|t| part(t, k, head)).copied().collect() };
            let (query, key) = (gather(0, &mut wanted.iter().copied()), gather(1, &mut (0..n)));
            let mut scores = vec![0.0f32; wanted.len() * n];
            times_plain(&query, &key, &mut scores, wanted.len(), n, d);
            for (row, out) in scores.chunks_exact_mut(n).zip(found.chunks_exact_mut(h)) {
                row.iter_mut().for_each(|s| *s /= (d as f32).sqrt());
                softmax(row);
                let out = &mut out[head * d..][..d];
                for (t, share) in row.iter().enumerate() {
                    out.iter_mut().zip(part(t, 2, head)).for_each(|(o, v)| *o += share * v);
                }
            }
        }
        let add = |a: &mut [f32], b: &[f32]| a.iter_mut().zip(b).for_each(|(a, b)| *a += b);
        let mut out: Vec<f32> = wanted.iter().flat_map(|t| &x[t * h..][..h]).copied().collect();
        add(&mut out, &self.attention_out.of(crew, e, &found, h));
        let mut wide = self.wide.of(crew, e, &self.before_wide.of(&out), h);
        wide.iter_mut().for_each(|v| *v = v.max(0.0));
        add(&mut out, &self.narrow.of(crew, e, &wide, 4 * h));
        out
    }
}
