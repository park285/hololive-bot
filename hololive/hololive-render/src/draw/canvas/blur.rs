use std::ops::Range;

#[cfg(test)]
mod tests;

const PASSES: usize = 3;

#[derive(Clone, Copy)]
struct BlurDiv {
    rad: usize,
    div: u64,
    recip: u64,
}

impl BlurDiv {
    fn new(rad: usize) -> Self {
        let div = u64::try_from(2 * rad + 1).unwrap_or(1);
        let recip = if div < 4096 {
            ((1_u64 << 32) / div) + 1
        } else {
            0
        };
        Self { rad, div, recip }
    }

    #[inline]
    fn byte(self, sum: u32) -> u8 {
        let avg = if self.recip != 0 {
            (u64::from(sum) * self.recip) >> 32
        } else {
            u64::from(sum) / self.div
        };
        u8::try_from(avg.min(255)).unwrap_or(u8::MAX)
    }
}

fn box_horiz_row(row: &mut [u8], tmp: &mut [u8], d: BlurDiv) {
    let n = row.len();
    if n == 0 || !row.iter().any(|&v| v != 0) {
        return;
    }
    let rad = d.rad;
    let div = 2 * rad + 1;
    for _ in 0..PASSES {
        let mut sum: u32 = (0..div)
            .map(|k| u32::from(row[k.saturating_sub(rad).min(n - 1)]))
            .sum();
        for (i, t) in tmp[..n].iter_mut().enumerate() {
            *t = d.byte(sum);
            sum += u32::from(row[(i + rad + 1).min(n - 1)]);
            sum -= u32::from(row[i.saturating_sub(rad)]);
        }
        row.copy_from_slice(&tmp[..n]);
    }
}

fn box_vert_step(src: &[u8], dst: &mut [u8], col_sum: &mut [u32], d: BlurDiv) {
    let w = col_sum.len();
    let h = src.len() / w;
    let rad = d.rad;
    let div = 2 * rad + 1;
    col_sum.fill(0);
    for k in 0..div {
        let sy = k.saturating_sub(rad).min(h - 1);
        for (acc, &v) in col_sum.iter_mut().zip(&src[sy * w..(sy + 1) * w]) {
            *acc += u32::from(v);
        }
    }
    for y in 0..h {
        let dst_row = &mut dst[y * w..(y + 1) * w];
        for (out, &acc) in dst_row.iter_mut().zip(col_sum.iter()) {
            *out = d.byte(acc);
        }
        let y_add = (y + rad + 1).min(h - 1);
        let y_sub = y.saturating_sub(rad);
        let add_row = &src[y_add * w..(y_add + 1) * w];
        let sub_row = &src[y_sub * w..(y_sub + 1) * w];
        for ((acc, &a), &s) in col_sum.iter_mut().zip(add_row).zip(sub_row) {
            *acc = *acc + u32::from(a) - u32::from(s);
        }
    }
}

fn redundant_rows(pix: &[u8], width: usize, radius: usize) -> Range<usize> {
    let height = pix.len() / width;
    let margin = PASSES * radius;
    if height <= 2 * margin + 1 {
        return 0..0;
    }
    let center = (height / 2) * width;
    let row = &pix[center..center + width];
    let above = pix[..center]
        .rchunks_exact(width)
        .take_while(|r| *r == row)
        .count();
    let below = pix[center + width..]
        .chunks_exact(width)
        .take_while(|r| *r == row)
        .count();
    if above + below <= 2 * margin {
        return 0..0;
    }
    let first = center - above * width;
    let last = center + below * width;
    first + margin * width..last - margin * width
}

#[derive(Default)]
pub(super) struct Blur {
    tmp: Vec<u8>,
    columns: Vec<u32>,
}

impl Blur {
    pub(super) fn apply(&mut self, pix: &mut [u8], width: usize, radius: usize) {
        if pix.is_empty() {
            return;
        }
        let skip = redundant_rows(pix, width, radius);
        if !skip.is_empty() {
            pix.copy_within(skip.end.., skip.start);
        }
        let len = pix.len() - skip.len();
        let d = BlurDiv::new(radius);
        self.tmp.resize(len, 0);
        self.columns.resize(width, 0);
        let compact = &mut pix[..len];
        for row in compact.chunks_exact_mut(width) {
            box_horiz_row(row, &mut self.tmp[..width], d);
        }
        box_vert_step(compact, &mut self.tmp, &mut self.columns, d);
        box_vert_step(&self.tmp, compact, &mut self.columns, d);
        box_vert_step(compact, &mut self.tmp, &mut self.columns, d);
        pix[..skip.start].copy_from_slice(&self.tmp[..skip.start]);
        pix[skip.end..].copy_from_slice(&self.tmp[skip.start..]);
        let start = skip.start;
        for row in pix[skip].chunks_exact_mut(width) {
            row.copy_from_slice(&self.tmp[start..start + width]);
        }
    }
}
