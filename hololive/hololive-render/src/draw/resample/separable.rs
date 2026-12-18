use std::ops::Range;

use super::super::image::{Image, PixelRect};
use super::super::num::{index, trunc};
use super::kernel::{FilterSpan, append_weights};
use super::{InvTransform, rounded_wide_to_u8};

struct AxisPlan {
    kernels: Vec<Option<FilterSpan>>,
    weights: Vec<f64>,
    max_taps: usize,
}

impl AxisPlan {
    fn new(source: Range<i32>, destination: Range<i32>, transform: (f64, f64), bias: i32) -> Self {
        let (scale, shift) = transform;
        let mut weights = Vec::new();
        let mut max_taps = 1;
        let kernels = destination
            .map(|coord| {
                let position = scale * (f64::from(coord) + 0.5) + shift;
                if !source.contains(&(trunc(position) + bias)) {
                    return None;
                }
                let span = append_weights(
                    position + f64::from(bias) - 0.5,
                    scale.abs(),
                    (source.start, source.end),
                    &mut weights,
                );
                max_taps = max_taps.max(span.weights.len());
                Some(span)
            })
            .collect();
        Self {
            kernels,
            weights,
            max_taps,
        }
    }
}

fn accumulate_row(row_acc: &mut [[f64; 4]], ring_row: &[[f64; 4]], weight: f64) {
    for (acc, px) in row_acc.iter_mut().zip(ring_row) {
        acc[0] += px[0] * weight;
        acc[1] += px[1] * weight;
        acc[2] += px[2] * weight;
        acc[3] += px[3] * weight;
    }
}

fn transform_row_fast(src: &Image, sy: i32, plan: &AxisPlan, out: &mut [[f64; 4]]) {
    let row = src.row_in(src.rect, sy);
    for (dst, col) in out.iter_mut().zip(&plan.kernels) {
        let Some(col) = col else {
            continue;
        };
        let weights = &plan.weights[col.weights.clone()];
        let first = index(col.source_start - src.rect.x0);
        let pixels = &row[first..first + weights.len()];
        let mut p = [0.0; 4];
        for (&w, px) in weights.iter().zip(pixels) {
            for i in 0..4 {
                p[i] += f64::from(px[i]) * w;
            }
        }
        *dst = p;
    }
}

fn store_separable_row(dst_row: &mut [[u8; 4]], cols: &[Option<FilterSpan>], row_acc: &[[f64; 4]]) {
    for ((px_out, col), p) in dst_row.iter_mut().zip(cols).zip(row_acc) {
        if col.is_none() {
            continue;
        }
        let pa = p[3] * 257.0;
        for (c, &v) in px_out.iter_mut().zip(p) {
            *c = rounded_wide_to_u8((v * 257.0).min(pa));
        }
    }
}

struct RowRingBuffer {
    ring: Vec<[f64; 4]>,
    row_acc: Vec<[f64; 4]>,
    next_sy: i32,
    ring_rows: usize,
    sr_y0: i32,
}

impl RowRingBuffer {
    fn new(sr_y0: i32, ring_rows: usize, dw: usize) -> Self {
        Self {
            ring: vec![[0.0; 4]; ring_rows * dw],
            row_acc: vec![[0.0; 4]; dw],
            next_sy: sr_y0,
            ring_rows,
            sr_y0,
        }
    }

    fn fill(&mut self, src: &Image, row: &FilterSpan, plan: &AxisPlan) {
        let dw = plan.kernels.len();
        let span_len = i32::try_from(row.weights.len()).unwrap_or(0);
        let last_sy = row.source_start + span_len - 1;
        self.next_sy = self.next_sy.max(row.source_start);
        while self.next_sy <= last_sy {
            let slot = usize::try_from(self.next_sy - self.sr_y0).unwrap_or(0) % self.ring_rows;
            transform_row_fast(
                src,
                self.next_sy,
                plan,
                &mut self.ring[slot * dw..(slot + 1) * dw],
            );
            self.next_sy += 1;
        }
    }

    fn blend(&mut self, row: &FilterSpan, plan: &AxisPlan) {
        let dw = self.row_acc.len();
        self.row_acc.fill([0.0; 4]);
        for (yi, &yw) in plan.weights[row.weights.clone()].iter().enumerate() {
            if yw == 0.0 {
                continue;
            }
            let sy = row.source_start + i32::try_from(yi).unwrap_or(0);
            let slot = usize::try_from(sy - self.sr_y0).unwrap_or(0) % self.ring_rows;
            accumulate_row(
                &mut self.row_acc,
                &self.ring[slot * dw..(slot + 1) * dw],
                yw,
            );
        }
    }
}

pub(super) fn transform_separable(
    dst: &mut Image,
    src: &Image,
    area: PixelRect,
    inv: &InvTransform,
) {
    let rect = src.rect;
    let m = &inv.m;
    let cols = AxisPlan::new(rect.x0..rect.x1, area.x0..area.x1, (m.xx, m.tx), inv.bx);
    let rows = AxisPlan::new(rect.y0..rect.y1, area.y0..area.y1, (m.yy, m.ty), inv.by);
    let mut state = RowRingBuffer::new(rect.y0, rows.max_taps, cols.kernels.len());
    for (y, kernel) in (area.y0..area.y1).zip(&rows.kernels) {
        let Some(row) = kernel else {
            continue;
        };
        state.fill(src, row, &cols);
        state.blend(row, &rows);
        store_separable_row(dst.row_in_mut(area, y), &cols.kernels, &state.row_acc);
    }
}
