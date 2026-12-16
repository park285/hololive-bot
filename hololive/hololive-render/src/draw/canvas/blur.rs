use std::ops::Range;

#[cfg(test)]
mod tests;

const PASSES: usize = 3;

#[derive(Clone, Copy)]
struct BlurDiv {
    rad: usize,
    div: u32,
    recip: u32,
}

impl BlurDiv {
    fn new(rad: usize) -> Self {
        let div = u32::try_from(2 * rad + 1).unwrap_or(u32::MAX);
        let recip = if div < 4096 {
            u32::try_from((1_u64 << 32) / u64::from(div) + 1).unwrap_or(0)
        } else {
            0
        };
        Self { rad, div, recip }
    }

    fn store(self, out: &mut [u8], sums: &[u32]) {
        let byte = |avg: u32| u8::try_from(avg.min(255)).unwrap_or(u8::MAX);
        if self.recip == 0 {
            for (o, &s) in out.iter_mut().zip(sums) {
                *o = byte(s / self.div);
            }
        } else {
            let recip = u64::from(self.recip);
            for (o, &s) in out.iter_mut().zip(sums) {
                *o = byte(u32::try_from((u64::from(s) * recip) >> 32).unwrap_or(u32::MAX));
            }
        }
    }
}

fn transpose(src: &[u8], dst: &mut [u8], width: usize) {
    transpose::transpose(src, dst, width, src.len() / width);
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
        d.store(&mut dst[y * w..(y + 1) * w], col_sum);
        let y_add = (y + rad + 1).min(h - 1);
        let y_sub = y.saturating_sub(rad);
        let add_row = &src[y_add * w..(y_add + 1) * w];
        let sub_row = &src[y_sub * w..(y_sub + 1) * w];
        for ((acc, &a), &s) in col_sum.iter_mut().zip(add_row).zip(sub_row) {
            *acc = *acc + u32::from(a) - u32::from(s);
        }
    }
}

fn three_passes(a: &mut [u8], b: &mut [u8], columns: &mut [u32], d: BlurDiv) {
    box_vert_step(a, b, columns, d);
    box_vert_step(b, a, columns, d);
    box_vert_step(a, b, columns, d);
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
        let height = len / width;
        let d = BlurDiv::new(radius);
        self.tmp.resize(len, 0);
        let compact = &mut pix[..len];
        transpose(compact, &mut self.tmp, width);
        self.columns.resize(height, 0);
        three_passes(&mut self.tmp, compact, &mut self.columns, d);
        transpose(compact, &mut self.tmp, height);
        self.columns.resize(width, 0);
        three_passes(&mut self.tmp, compact, &mut self.columns, d);
        if skip.is_empty() {
            return;
        }
        pix.copy_within(skip.start..len, skip.end);
        let (head, tail) = pix.split_at_mut(skip.end);
        for row in head[skip.start..].chunks_exact_mut(width) {
            row.copy_from_slice(&tail[..width]);
        }
    }
}
