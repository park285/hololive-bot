use std::ops::Range;

use super::super::num::{ceil, floor};

const SUPPORT: f64 = 2.0;

fn catmull_rom(t: f64) -> f64 {
    if t < 1.0 {
        (1.5 * t - 2.5) * t * t + 1.0
    } else {
        ((-0.5 * t + 2.5) * t - 4.0) * t + 2.0
    }
}

pub(super) struct FilterKernel1D {
    pub(super) lo: i32,
    pub(super) weights: Vec<f64>,
}

impl FilterKernel1D {
    pub(super) const fn new() -> Self {
        Self {
            lo: 0,
            weights: Vec::new(),
        }
    }

    pub(super) fn fill(&mut self, s: f64, scale: f64, bounds: (i32, i32)) {
        self.weights.clear();
        self.lo = append_weights(s, scale, bounds, &mut self.weights).source_start;
    }
}

pub(super) struct FilterSpan {
    pub(super) source_start: i32,
    pub(super) weights: Range<usize>,
}

pub(super) fn append_weights(
    s: f64,
    scale: f64,
    bounds: (i32, i32),
    out_weights: &mut Vec<f64>,
) -> FilterSpan {
    let (lo, hi) = bounds;
    let (half, arg) = if scale > 1.0 {
        (SUPPORT * scale, 1.0 / scale)
    } else {
        (SUPPORT, 1.0)
    };
    let i = floor(s - half).max(lo);
    let j = ceil(s + half).min(hi);
    let w0 = out_weights.len();
    out_weights.extend((i..j).map(|k| {
        let t = ((s - f64::from(k)) * arg).abs();
        if t < SUPPORT { catmull_rom(t) } else { 0.0 }
    }));
    let w1 = out_weights.len();
    let total: f64 = out_weights[w0..w1].iter().sum();
    for w in &mut out_weights[w0..w1] {
        *w /= total;
    }
    FilterSpan {
        source_start: i,
        weights: w0..w1,
    }
}

pub(super) fn cubic_weights(s: f64, first: i32) -> [f64; 4] {
    let weights =
        [first, first + 1, first + 2, first + 3].map(|i| catmull_rom((s - f64::from(i)).abs()));
    let total: f64 = weights.iter().sum();
    weights.map(|w| w / total)
}
