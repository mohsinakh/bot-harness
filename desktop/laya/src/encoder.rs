//! ModernBERT, layer by layer.

use std::collections::HashMap;
use std::fs::File;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use memmap2::Mmap;
use serde::Deserialize;
use serde_json::Value;

use crate::crew::{Crew, Shared};
use crate::maths::{gated_gelu, normalise, softmax, times_plain, widen, Matrix, LONG};

/// The most tokens a text may have, with its frame.
pub const LONGEST: usize = 512;

#[derive(Deserialize)]
struct Config {
    hidden_size: usize,
    num_attention_heads: usize,
    num_hidden_layers: usize,
    intermediate_size: usize,
    norm_eps: f32,
    local_attention: usize,
    layer_types: Vec<String>,
    rope_parameters: std::collections::BTreeMap<String, Rope>,
}

#[derive(Deserialize)]
struct Rope {
    rope_theta: f32,
}

struct Layer {
    /// Not in the first layer: the words were just brought to one size.
    attention_norm: Option<Vec<f32>>,
    asks: Range<usize>, // query, key and value in one
    attention_out: Range<usize>,
    mlp_norm: Vec<f32>,
    mlp_in: Range<usize>,
    mlp_out: Range<usize>,
    /// How far a token sees in this layer.
    sight: usize,
    /// For each position, the cosines and then the sines that its query and key are turned by.
    turns: Arc<Vec<f32>>,
}

pub struct Encoder {
    map: Mmap,
    config: Config,
    words: Range<usize>,
    word_norm: Vec<f32>,
    layers: Vec<Layer>,
    index: Index,
}

/// Where a matrix is in the file, checked for its size.
struct Index {
    header: Value,
    start: usize,
    length: usize,
}

impl Index {
    fn find(&self, name: &str, count: usize) -> Result<Range<usize>, String> {
        self.find_whole(&format!("encoder.{name}.weight"), count)
    }
    fn find_whole(&self, name: &str, count: usize) -> Result<Range<usize>, String> {
        let entry = &self.header[name];
        let at = |i: usize| entry["data_offsets"][i].as_u64().map(|v| v as usize + self.start);
        let (Some(a), Some(b)) = (at(0), at(1)) else { return Err(format!("Laya's weights have no {name}.")) };
        if entry["dtype"] != "F16" || b < a || b - a != count * 2 || b > self.length || a % 2 != 0 {
            return Err(format!("Laya's weights have a form the app does not know ({name})."));
        }
        Ok(a..b)
    }
}

impl Encoder {
    pub fn open(folder: &Path) -> Result<Encoder, String> {
        let path = folder.join("model.safetensors");
        let failed = |e: &dyn std::fmt::Display| format!("Could not read {}: {e}", path.display());
        // SAFETY: the weights are a download that nothing changes while it is in use.
        let map = File::open(&path).and_then(|f| unsafe { Mmap::map(&f) }).map_err(|e| failed(&e))?;
        let config = std::fs::read(folder.join("encoder/config.json")).map_err(|e| failed(&e))?;
        let config: Config = serde_json::from_slice(&config).map_err(|e| format!("Laya's config.json has a form the app does not know: {e}"))?;

        let size = map.first_chunk::<8>().map(|b| u64::from_le_bytes(*b) as usize).filter(|n| *n < map.len()).ok_or_else(|| failed(&"it is cut off"))?;
        let header = serde_json::from_slice(map.get(8..8 + size).ok_or_else(|| failed(&"it is cut off"))?).map_err(|e| failed(&e))?;
        let index = Index { header, start: 8 + size, length: map.len() };
        let (h, m) = (config.hidden_size, config.intermediate_size);
        let small = |range: Range<usize>| { let mut v = vec![0.0; range.len() / 2]; widen(halves(&map, &range), &mut v); v };
        let mut turns = HashMap::new();
        let layers = config.layer_types.iter().take(config.num_hidden_layers).enumerate().map(|(i, kind)| {
            let at = |name: &str, count| index.find(&format!("layers.{i}.{name}"), count);
            let theta = config.rope_parameters.get(kind).ok_or("Laya's config.json names no positions.")?.rope_theta;
            Ok(Layer {
                attention_norm: if i == 0 { None } else { Some(small(at("attn_norm", h)?)) },
                asks: at("attn.Wqkv", 3 * h * h)?,
                attention_out: at("attn.Wo", h * h)?,
                mlp_norm: small(at("mlp_norm", h)?),
                mlp_in: at("mlp.Wi", 2 * m * h)?,
                mlp_out: at("mlp.Wo", h * m)?,
                sight: if kind == "sliding_attention" { config.local_attention / 2 } else { usize::MAX },
                turns: turns.entry(theta.to_bits()).or_insert_with(|| Arc::new(turning(theta, h / config.num_attention_heads))).clone(),
            })
        }).collect::<Result<Vec<Layer>, String>>()?;
        let words = index.header["encoder.embeddings.tok_embeddings.weight"]["shape"][0].as_u64().unwrap_or(0) as usize;
        let words = index.find("embeddings.tok_embeddings", words * h)?;
        let word_norm = small(index.find("embeddings.norm", h)?);
        Ok(Encoder { config, words, word_norm, layers, map, index })
    }

    pub fn size(&self) -> usize {
        self.config.hidden_size
    }

    pub fn layers(&self) -> usize {
        self.layers.len()
    }

    pub fn eps(&self) -> f32 {
        self.config.norm_eps
    }

    // For the head (answer.rs), whose weights are in the same file.
    pub fn place(&self, name: &str, count: usize) -> Option<Range<usize>> {
        self.index.find_whole(name, count).ok()
    }

    pub fn numbers(&self, at: &Range<usize>) -> &[u16] {
        halves(&self.map, at)
    }

    pub fn vector(&self, name: &str, count: usize) -> Option<Vec<f32>> {
        self.vector_of(name, count, count)
    }

    /// The first `count` of `all` numbers.
    pub fn vector_of(&self, name: &str, all: usize, count: usize) -> Option<Vec<f32>> {
        let at = self.place(name, all)?;
        let mut v = vec![0.0; count];
        widen(&self.numbers(&at)[..count], &mut v);
        Some(v)
    }

    /// For each text, the mean over the tokens between its first and its last one, after each of the `wanted` layers.
    /// Texts that are read together take less time than one after the other.
    pub fn read(&self, crew: &Crew, texts: &[Vec<u32>], wanted: &[usize]) -> Vec<Vec<f32>> {
        let h = self.size();
        let mut out = vec![Vec::with_capacity(wanted.len() * h); texts.len()];
        self.run(crew, texts, wanted.iter().copied().max().unwrap_or(0), |layer, x| {
            if !wanted.contains(&layer) {
                return;
            }
            let mut rest = x;
            for (ids, out) in texts.iter().zip(&mut out) {
                let (rows, after) = rest.split_at(ids.len() * h);
                rest = after;
                let mut mean = vec![0.0f32; h];
                let inner = &rows[h..rows.len() - h];
                inner.chunks_exact(h).for_each(|row| mean.iter_mut().zip(row).for_each(|(m, v)| *m += v));
                let n = (inner.len() / h).max(1) as f32;
                out.extend(mean.iter().map(|m| m / n));
            }
        });
        out
    }

    /// Runs the first `count` layers and shows what each one made of the texts: one row per token, one text after the other.
    pub fn run(&self, crew: &Crew, texts: &[Vec<u32>], count: usize, mut see: impl FnMut(usize, &[f32])) {
        let (h, m, n) = (self.size(), self.config.intermediate_size, texts.iter().map(Vec::len).sum::<usize>());
        let all = halves(&self.map, &self.words);
        let mut raw = vec![0.0f32; n * h];
        for (id, row) in texts.iter().flatten().zip(raw.chunks_exact_mut(h)) {
            widen(&all[*id as usize * h..][..h], row);
        }
        let (mut x, mut a, mut b) = (vec![0.0f32; n * h], vec![0.0f32; n * h], vec![0.0f32; n * h]);
        let (mut asks, mut wide, mut gated) = (vec![0.0f32; n * 3 * h], vec![0.0f32; n * 2 * m], vec![0.0f32; n * m]);
        let eps = self.config.norm_eps;
        normalise(&raw, &self.word_norm, eps, &mut x);
        for (i, l) in self.layers.iter().take(count).enumerate() {
            let matrix = |at: &Range<usize>, columns| Matrix { weights: halves(&self.map, at), columns };
            match &l.attention_norm {
                Some(scale) => normalise(&x, scale, eps, &mut a),
                None => a.copy_from_slice(&x),
            }
            matrix(&l.asks, h).times(crew, &a, &mut asks);
            self.attend(crew, l, texts, &mut asks, &mut a);
            matrix(&l.attention_out, h).times(crew, &a, &mut b);
            x.iter_mut().zip(&b).for_each(|(x, b)| *x += b);

            normalise(&x, &l.mlp_norm, eps, &mut a);
            matrix(&l.mlp_in, h).times(crew, &a, &mut wide);
            let to = Shared::new(&mut gated);
            crew.share(n, &|t| {
                let (value, gate) = wide[t * 2 * m..][..2 * m].split_at(m);
                // SAFETY: every token has its own row.
                gated_gelu(value, gate, unsafe { to.part(t * m, m) });
            });
            matrix(&l.mlp_out, m).times(crew, &gated, &mut b);
            x.iter_mut().zip(&b).for_each(|(x, b)| *x += b);
            see(i + 1, &x);
        }
    }

    /// Every token gathers from the tokens of its text that it finds interesting. `asks`: its query, key and value.
    fn attend(&self, crew: &Crew, l: &Layer, texts: &[Vec<u32>], asks: &mut [f32], out: &mut [f32]) {
        let (h, heads) = (self.size(), self.config.num_attention_heads);
        let d = h / heads;
        let mut starts = Vec::with_capacity(texts.len());
        let mut rows = asks.chunks_exact_mut(3 * h);
        let mut at = 0;
        for ids in texts {
            starts.push(at);
            at += ids.len();
            for (position, row) in rows.by_ref().take(ids.len()).enumerate() {
                let turn = &l.turns[position * d..][..d];
                let (cos, sin) = turn.split_at(d / 2);
                for part in row[..2 * h].chunks_exact_mut(d) {
                    let (left, right) = part.split_at_mut(d / 2);
                    for (((a, b), cos), sin) in left.iter_mut().zip(right).zip(cos).zip(sin) {
                        (*a, *b) = (*a * cos - *b * sin, *b * cos + *a * sin);
                    }
                }
            }
        }
        let (asks, out) = (&*asks, Shared::new(out));
        crew.share(texts.len() * heads, &|i| {
            let (first, n, head) = (starts[i / heads], texts[i / heads].len(), i % heads);
            let part = |k: usize| -> Vec<f32> { (0..n).flat_map(|t| &asks[(first + t) * 3 * h + k * h + head * d..][..d]).copied().collect() };
            let (query, key, value) = (part(0), part(1), part(2));
            let mut scores = vec![0.0f32; n * n];
            times_plain(&query, &key, &mut scores, n, n, d);
            let scale = 1.0 / (d as f32).sqrt();
            for (t, row) in scores.chunks_exact_mut(n).enumerate() {
                row.iter_mut().enumerate().for_each(|(o, s)| *s = if o.abs_diff(t) <= l.sight { *s * scale } else { f32::MIN });
                softmax(row);
                if n > LONG {
                    continue;
                }
                // SAFETY: every token and head has its own part.
                let to = unsafe { out.part((first + t) * h + head * d, d) };
                to.fill(0.0);
                for (share, value) in row.iter().zip(value.chunks_exact(d)) {
                    to.iter_mut().zip(value).for_each(|(o, v)| *o += share * v);
                }
            }
            if n > LONG {
                let turned: Vec<f32> = (0..d).flat_map(|c| (0..n).map(move |t| (t, c))).map(|(t, c)| value[t * d + c]).collect();
                let mut found = vec![0.0f32; n * d];
                times_plain(&scores, &turned, &mut found, n, d, n);
                for (t, row) in found.chunks_exact(d).enumerate() {
                    // SAFETY: every token and head has its own part.
                    unsafe { out.part((first + t) * h + head * d, d) }.copy_from_slice(row);
                }
            }
        });
    }
}

fn turning(theta: f32, d: usize) -> Vec<f32> {
    let speed: Vec<f32> = (0..d / 2).map(|j| theta.powf(-((2 * j) as f32) / d as f32)).collect();
    let row = |position: usize| speed.iter().map(move |s| position as f32 * s);
    (0..LONGEST).flat_map(|p| row(p).map(f32::cos).chain(row(p).map(f32::sin)).collect::<Vec<f32>>()).collect()
}

fn halves<'a>(map: &'a Mmap, at: &Range<usize>) -> &'a [u16] {
    // SAFETY: any two bytes are a valid u16. `find` checked that the range is inside the file and starts at an even place.
    unsafe { map[at.clone()].align_to::<u16>() }.1
}
