//! The arithmetic: half-precision weights, matrix products, and the few functions the encoder needs.

use std::cell::RefCell;

use crate::crew::{Crew, Shared};

/// Weights as they are in the file: half precision, one row per output.
pub struct Matrix<'a> {
    pub weights: &'a [u16],
    pub columns: usize,
}

/// Rows of weights that are widened at once. They fit into the fast cache next to the text's own numbers.
const BLOCK: usize = 64;
/// From this many tokens on, a text counts as long.
pub const LONG: usize = 40;

thread_local! { static WIDE: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) }; }

/// How many threads read one text. More than four do not help: the extra cores are often slow ones.
pub fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get()).min(4)
}

impl Matrix<'_> {
    pub fn rows(&self) -> usize {
        self.weights.len() / self.columns
    }

    /// One row of `x` per token, `columns` wide, becomes one row of `out`, `rows` wide.
    /// The weights are widened to full precision block by block, so they are never in memory twice.
    pub fn times(&self, crew: &Crew, x: &[f32], out: &mut [f32]) {
        let (tokens, rows) = (x.len() / self.columns, self.rows());
        assert_eq!(out.len(), tokens * rows);
        let out = Shared::new(out);
        #[cfg(target_arch = "aarch64")]
        if tokens <= half::MOST_TOKENS && self.columns % 8 == 0 && rows % 4 == 0 && std::arch::is_aarch64_feature_detected!("fp16") {
            return half::times(self, crew, x, &out);
        }
        // The library packs the text's numbers anew for every block, so a long text needs larger blocks.
        let at_once = if tokens > LONG { rows.div_ceil(crew.size()).next_multiple_of(BLOCK) } else { BLOCK };
        crew.share(rows.div_ceil(at_once), &|i| WIDE.with_borrow_mut(|wide| {
            let block = &self.weights[i * at_once * self.columns..];
            let block = &block[..block.len().min(at_once * self.columns)];
            if wide.len() < block.len() {
                wide.resize(block.len(), 0.0);
            }
            widen(block, &mut wide[..block.len()]);
            product(x, wide, &out, i * at_once, tokens, block.len() / self.columns, self.columns, rows);
        }));
    }
}

/// The same product in half precision, for short texts. A library turns the weights around before it multiplies them, which
/// takes longer than the product itself when there are only a few tokens. This reads them as they are in the file.
/// Laya's Python version also calculates in half precision when it runs on the graphics chip.
#[cfg(target_arch = "aarch64")]
mod half {
    use super::{widen, Matrix};
    use crate::crew::{Crew, Shared};

    /// Longer texts are faster with the library.
    pub const MOST_TOKENS: usize = 20;
    const BLOCK: usize = 16;

    pub fn times(m: &Matrix, crew: &Crew, x: &[f32], out: &Shared<f32>) {
        let (c, tokens, rows) = (m.columns, x.len() / m.columns, m.rows());
        let mut short = vec![0u16; tokens.next_multiple_of(4) * c]; // the last group is filled up with zeros
        narrow(x, &mut short[..x.len()]);
        crew.share(rows.div_ceil(BLOCK), &|i| {
            for (g, group) in short.chunks_exact(4 * c).enumerate() {
                for row in (i * BLOCK..rows.min((i + 1) * BLOCK)).step_by(4) {
                    let found = four_by_four(group, &m.weights[row * c..][..4 * c], c);
                    for (t, found) in found.iter().enumerate().take(tokens - g * 4) {
                        // SAFETY: every token and every four rows have their own place.
                        unsafe { out.place((g * 4 + t) * rows + row, 4).cast::<[f32; 4]>().write_unaligned(*found) };
                    }
                }
            }
        });
    }

    fn narrow(from: &[f32], to: &mut [u16]) {
        use std::arch::aarch64::{float32x4_t, uint16x8_t, vld1q_f32, vst1q_u16};
        for (f, t) in from.as_chunks::<8>().0.iter().zip(to.as_chunks_mut::<8>().0) {
            // SAFETY: every 64-bit ARM processor has these two instructions, and both sides are 8 numbers long.
            unsafe {
                let (low, high): (float32x4_t, float32x4_t) = (vld1q_f32(f.as_ptr()), vld1q_f32(f.as_ptr().add(4)));
                let short: uint16x8_t;
                std::arch::asm!("fcvtn {s:v}.4h, {l:v}.4s", "fcvtn2 {s:v}.8h, {h:v}.4s", s = out(vreg) short, l = in(vreg) low, h = in(vreg) high,
                    options(pure, nomem, nostack));
                vst1q_u16(t.as_mut_ptr(), short);
            }
        }
    }

    /// Four tokens times four rows of weights. All 32 registers are in use: 16 running sums of 8 numbers each, and 4 + 4 inputs.
    fn four_by_four(x: &[u16], w: &[u16], c: usize) -> [[f32; 4]; 4] {
        assert!(x.len() == 4 * c && w.len() == 4 * c && c >= 8 && c % 8 == 0);
        let mut sums = [0u16; 128];
        let (x, w) = (x.as_ptr(), w.as_ptr());
        // SAFETY: reads 4 x c numbers from each side, which were checked above, and writes the 128 sums. The caller checked for fp16.
        unsafe {
            std::arch::asm!(
                ".arch_extension fp16",
                "movi v0.16b, #0", "movi v1.16b, #0", "movi v2.16b, #0", "movi v3.16b, #0",
                "movi v4.16b, #0", "movi v5.16b, #0", "movi v6.16b, #0", "movi v7.16b, #0",
                "movi v24.16b, #0", "movi v25.16b, #0", "movi v26.16b, #0", "movi v27.16b, #0",
                "movi v28.16b, #0", "movi v29.16b, #0", "movi v30.16b, #0", "movi v31.16b, #0",
                "2:",
                "ldr q16, [{w0}], #16", "ldr q17, [{w1}], #16", "ldr q18, [{w2}], #16", "ldr q19, [{w3}], #16",
                "ldr q20, [{x0}], #16", "ldr q21, [{x1}], #16", "ldr q22, [{x2}], #16", "ldr q23, [{x3}], #16",
                "fmla v0.8h, v16.8h, v20.8h", "fmla v1.8h, v17.8h, v20.8h", "fmla v2.8h, v18.8h, v20.8h", "fmla v3.8h, v19.8h, v20.8h",
                "fmla v4.8h, v16.8h, v21.8h", "fmla v5.8h, v17.8h, v21.8h", "fmla v6.8h, v18.8h, v21.8h", "fmla v7.8h, v19.8h, v21.8h",
                "fmla v24.8h, v16.8h, v22.8h", "fmla v25.8h, v17.8h, v22.8h", "fmla v26.8h, v18.8h, v22.8h", "fmla v27.8h, v19.8h, v22.8h",
                "fmla v28.8h, v16.8h, v23.8h", "fmla v29.8h, v17.8h, v23.8h", "fmla v30.8h, v18.8h, v23.8h", "fmla v31.8h, v19.8h, v23.8h",
                "subs {n}, {n}, #1", "b.ne 2b",
                "stp q0, q1, [{sums}]", "stp q2, q3, [{sums}, #32]", "stp q4, q5, [{sums}, #64]", "stp q6, q7, [{sums}, #96]",
                "stp q24, q25, [{sums}, #128]", "stp q26, q27, [{sums}, #160]", "stp q28, q29, [{sums}, #192]", "stp q30, q31, [{sums}, #224]",
                w0 = inout(reg) w => _, w1 = inout(reg) w.add(c) => _, w2 = inout(reg) w.add(2 * c) => _, w3 = inout(reg) w.add(3 * c) => _,
                x0 = inout(reg) x => _, x1 = inout(reg) x.add(c) => _, x2 = inout(reg) x.add(2 * c) => _, x3 = inout(reg) x.add(3 * c) => _,
                n = inout(reg) c / 8 => _, sums = in(reg) sums.as_mut_ptr(),
                out("v0") _, out("v1") _, out("v2") _, out("v3") _, out("v4") _, out("v5") _, out("v6") _, out("v7") _,
                out("v16") _, out("v17") _, out("v18") _, out("v19") _, out("v20") _, out("v21") _, out("v22") _, out("v23") _,
                out("v24") _, out("v25") _, out("v26") _, out("v27") _, out("v28") _, out("v29") _, out("v30") _, out("v31") _,
                options(nostack),
            );
        }
        let mut wide = [0.0f32; 128];
        widen(&sums, &mut wide);
        std::array::from_fn(|t| std::array::from_fn(|r| wide[(t * 4 + r) * 8..][..8].iter().sum()))
    }
}

/// out[at + t * stride + r] = sum over c of x[t][c] * w[r][c].
#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
fn product(x: &[f32], w: &[f32], out: &Shared<f32>, at: usize, tokens: usize, rows: usize, columns: usize, stride: usize) {
    #[link(name = "Accelerate", kind = "framework")]
    extern "C" {
        fn cblas_sgemm(order: i32, ta: i32, tb: i32, m: i32, n: i32, k: i32, alpha: f32, a: *const f32, lda: i32,
            b: *const f32, ldb: i32, beta: f32, c: *mut f32, ldc: i32);
    }
    assert!(x.len() >= tokens * columns && w.len() >= rows * columns && tokens > 0);
    // Each call writes `rows` numbers in every `stride`, from another place `at`, so no two threads write the same one.
    let out = out.place(at, (tokens - 1) * stride + rows);
    let n = |v: usize| i32::try_from(v).expect("small matrices");
    // SAFETY: the sizes were checked on the line above. 101 = rows first, 111 = as it is, 112 = turned.
    unsafe {
        cblas_sgemm(101, 111, 112, n(tokens), n(rows), n(columns), 1.0, x.as_ptr(), n(columns), w.as_ptr(), n(columns), 0.0, out, n(stride));
    }
}

#[cfg(not(target_os = "macos"))]
#[allow(clippy::too_many_arguments)]
fn product(x: &[f32], w: &[f32], out: &Shared<f32>, at: usize, tokens: usize, rows: usize, columns: usize, stride: usize) {
    assert!(x.len() >= tokens * columns && w.len() >= rows * columns && tokens > 0);
    // Each call writes `rows` numbers in every `stride`, from another place `at`, so no two threads write the same one.
    let out = out.place(at, (tokens - 1) * stride + rows);
    // SAFETY: the sizes were checked on the line above.
    unsafe {
        matrixmultiply::sgemm(tokens, columns, rows, 1.0, x.as_ptr(), columns as isize, 1, w.as_ptr(), 1, columns as isize, 0.0, out, stride as isize, 1);
    }
}

pub fn times_plain(a: &[f32], b: &[f32], out: &mut [f32], tokens: usize, rows: usize, columns: usize) {
    product(a, b, &Shared::new(out), 0, tokens, rows, columns, rows);
}

/// Half precision to full precision.
#[cfg(target_arch = "aarch64")]
pub fn widen(from: &[u16], to: &mut [f32]) {
    use std::arch::aarch64::{vld1q_u16, vst1q_f32, float32x4_t};
    assert_eq!(from.len(), to.len());
    let (halves, rest) = from.as_chunks::<8>();
    let (wide, wide_rest) = to.as_chunks_mut::<8>();
    for (h, w) in halves.iter().zip(wide) {
        // SAFETY: every 64-bit ARM processor has these two instructions, and both sides are 8 numbers long.
        unsafe {
            let v = vld1q_u16(h.as_ptr());
            let (low, high): (float32x4_t, float32x4_t);
            std::arch::asm!("fcvtl {l:v}.4s, {v:v}.4h", "fcvtl2 {h:v}.4s, {v:v}.8h", v = in(vreg) v, l = out(vreg) low, h = lateout(vreg) high,
                options(pure, nomem, nostack));
            vst1q_f32(w.as_mut_ptr(), low);
            vst1q_f32(w.as_mut_ptr().add(4), high);
        }
    }
    rest.iter().zip(wide_rest).for_each(|(h, w)| *w = widen_one(*h));
}

#[cfg(not(target_arch = "aarch64"))]
pub fn widen(from: &[u16], to: &mut [f32]) {
    assert_eq!(from.len(), to.len());
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("f16c") {
        #[target_feature(enable = "f16c")]
        unsafe fn fast(from: &[u16], to: &mut [f32]) {
            use std::arch::x86_64::{_mm256_cvtph_ps, _mm256_storeu_ps, _mm_loadu_si128};
            for (h, w) in from.as_chunks::<8>().0.iter().zip(to.as_chunks_mut::<8>().0) {
                _mm256_storeu_ps(w.as_mut_ptr(), _mm256_cvtph_ps(_mm_loadu_si128(h.as_ptr().cast())));
            }
        }
        // SAFETY: the processor has the instructions, and both sides are equally long.
        unsafe { fast(from, to) };
        let done = from.len() / 8 * 8;
        from[done..].iter().zip(&mut to[done..]).for_each(|(h, w)| *w = widen_one(*h));
        return;
    }
    from.iter().zip(to).for_each(|(h, w)| *w = widen_one(*h));
}

fn widen_one(h: u16) -> f32 {
    let sign = if h & 0x8000 == 0 { 1.0 } else { -1.0 };
    let (exponent, part) = (i32::from(h >> 10 & 31), f32::from(h & 0x3ff));
    sign * match exponent {
        0 => part * 2f32.powi(-24),
        31 if part == 0.0 => f32::INFINITY,
        31 => f32::NAN,
        e => (1.0 + part / 1024.0) * 2f32.powi(e - 15),
    }
}

/// e^x for x up to 80, with an error below 3 in ten million. Written so that the compiler can do several at once.
#[inline(always)]
fn exp(x: f32) -> f32 {
    const ROUND: f32 = 12_582_912.0; // adding and taking away 1.5 * 2^23 rounds to a whole number
    let x = x.max(-87.0);
    let n = (x * std::f32::consts::LOG2_E + ROUND) - ROUND;
    let r = x - n * 0.693_359_4 + n * 2.121_944_4e-4;
    let p = 1.0 + r * (1.0 + r * (0.5 + r * (0.166_666_57 + r * (0.041_665_795 + r * (0.008_333_61 + r * 0.001_394_4)))));
    p * f32::from_bits(((n as i32 + 127) << 23) as u32)
}

/// x * (the share of a normal distribution below x), times the gate.
pub fn gated_gelu(x: &[f32], gate: &[f32], out: &mut [f32]) {
    for ((x, g), o) in x.iter().zip(gate).zip(out) {
        let z = x.abs() * std::f32::consts::FRAC_1_SQRT_2;
        let t = 1.0 / (1.0 + 0.327_591_1 * z);
        let tail = t * (0.254_829_6 + t * (-0.284_496_72 + t * (1.421_413_8 + t * (-1.453_152 + t * 1.061_405_4)))) * exp(-(z * z)) * 0.5;
        *o = (if *x > 0.0 { *x - x * tail } else { x * tail }) * g;
    }
}

/// The same without a gate.
pub fn gelu(x: &mut [f32]) {
    let from = x.to_vec();
    gated_gelu(&from, &vec![1.0; from.len()], x);
}

/// Turns each row into shares that add up to 1.
pub fn softmax(row: &mut [f32]) {
    let top = row.iter().fold(f32::MIN, |a, b| a.max(*b));
    row.iter_mut().for_each(|v| *v = exp(*v - top));
    let sum: f32 = row.iter().sum();
    row.iter_mut().for_each(|v| *v /= sum);
}

/// Each row to mean 0 and spread 1, times the learned scale.
pub fn normalise(x: &[f32], scale: &[f32], small: f32, out: &mut [f32]) {
    let n = scale.len();
    for (x, o) in x.chunks_exact(n).zip(out.chunks_exact_mut(n)) {
        let mean = sum_of(x, |v| v) / n as f32;
        let spread = (sum_of(x, |v| (v - mean) * (v - mean)) / n as f32 + small).sqrt();
        for ((o, x), s) in o.iter_mut().zip(x).zip(scale) {
            *o = (x - mean) / spread * s;
        }
    }
}

/// Eight running sums, which the compiler can do at once and which lose less precision than one.
fn sum_of(x: &[f32], f: impl Fn(f32) -> f32) -> f32 {
    let mut sums = [0.0f32; 8];
    let (chunks, rest) = x.as_chunks::<8>();
    for c in chunks {
        sums.iter_mut().zip(c).for_each(|(s, v)| *s += f(*v));
    }
    sums.iter().sum::<f32>() + rest.iter().map(|v| f(*v)).sum::<f32>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_half_is_widened() {
        let all: Vec<u16> = (0..=u16::MAX).filter(|h| h >> 10 & 31 != 31).collect();
        let mut wide = vec![0.0; all.len()];
        widen(&all, &mut wide);
        assert!(all.iter().zip(&wide).all(|(h, w)| widen_one(*h) == *w));
        assert_eq!((widen_one(0x3c00), widen_one(0xc000), widen_one(0x7bff), widen_one(1)), (1.0, -2.0, 65504.0, 2f32.powi(-24)));
    }

    #[test]
    fn functions_are_close() {
        for i in -8000..=8000 {
            let x = i as f32 / 1000.0;
            assert!((exp(x) / x.exp() - 1.0).abs() < 4e-7, "exp {x}");
        }
        assert!(exp(-1000.0) < 1e-37);
        // from scipy.stats.norm.cdf
        let (x, want) = ([-3.0, -1.0, -0.1, 0.0, 0.5, 2.0, 30.0], [-0.004_049_694, -0.158_655_25, -0.046_017_215, 0.0, 0.345_731_23, 1.954_499_7, 30.0]);
        let mut out = [0.0; 7];
        gated_gelu(&x, &[1.0; 7], &mut out);
        assert!(out.iter().zip(want).all(|(o, w): (&f32, f32)| (o - w).abs() < 1e-6), "{out:?}");
    }

    #[test]
    fn a_product_is_the_same_in_blocks_and_in_halves() {
        // 8 columns and few tokens: in half precision on ARM. The other two: with the library.
        for (columns, rows, tokens) in [(8, BLOCK * 2 + 4, 6), (5, BLOCK * 2 + 3, 3), (8, 12, 40)] {
            let weights: Vec<u16> = (0..rows * columns).map(|i| 0x3400 + (i * 37 % 512) as u16).collect();
            let x: Vec<f32> = (0..tokens * columns).map(|i| (i % 23) as f32 * 0.25 - 1.0).collect();
            let mut out = vec![0.0; tokens * rows];
            Crew::with(3, |crew| Matrix { weights: &weights, columns }.times(crew, &x, &mut out));
            for t in 0..tokens {
                for r in 0..rows {
                    let want: f32 = (0..columns).map(|c| x[t * columns + c] * widen_one(weights[r * columns + c])).sum();
                    assert!((out[t * rows + r] - want).abs() < 4e-3, "{columns} columns, token {t}, row {r}");
                }
            }
        }
    }
}
