use std::ops::Range;

#[cfg(test)]
mod tests;

const PASSES: usize = 3;
const MAX_DIV_24: u32 = 257;

fn average_24(div: u32) -> impl Fn(u32) -> u8 + Copy {
    let recip = (1_u32 << 24) / div + 1;
    move |sum| (sum * recip).to_be_bytes()[0]
}

struct BoxBlur<'a> {
    radius: usize,
    sums: &'a mut [u32],
}

impl BoxBlur<'_> {
    fn three_passes(&mut self, a: &mut [u8], b: &mut [u8]) {
        let div = u32::try_from(2 * self.radius + 1).unwrap_or(u32::MAX);
        match div {
            3..=MAX_DIV_24 => self.run(a, b, average_24(div)),
            1 | 4096.. => self.run(a, b, |s| u8::try_from(s / div).unwrap_or(u8::MAX)),
            _ => {
                let recip = (1_u64 << 32) / u64::from(div) + 1;
                self.run(a, b, |s| {
                    u8::try_from((u64::from(s) * recip) >> 32).unwrap_or(u8::MAX)
                });
            }
        }
    }

    fn run(&mut self, a: &mut [u8], b: &mut [u8], average: impl Fn(u32) -> u8 + Copy) {
        self.step(a, b, average);
        self.step(b, a, average);
        self.step(a, b, average);
    }

    fn step(&mut self, src: &[u8], dst: &mut [u8], average: impl Fn(u32) -> u8) {
        let w = self.sums.len();
        let h = src.len() / w;
        let rad = self.radius;
        self.sums.fill(0);
        for k in 0..=2 * rad {
            let sy = k.saturating_sub(rad).min(h - 1);
            for (acc, &v) in self.sums.iter_mut().zip(&src[sy * w..(sy + 1) * w]) {
                *acc += u32::from(v);
            }
        }
        let (rows, last) = dst.split_at_mut(dst.len() - w);
        for (y, row) in rows.chunks_exact_mut(w).enumerate() {
            let y_add = (y + rad + 1).min(h - 1);
            let y_sub = y.saturating_sub(rad);
            let add = &src[y_add * w..(y_add + 1) * w];
            let sub = &src[y_sub * w..(y_sub + 1) * w];
            let pixels = row.iter_mut().zip(self.sums.iter_mut());
            for ((out, sum), (&a, &s)) in pixels.zip(add.iter().zip(sub)) {
                *out = average(*sum);
                *sum = *sum + u32::from(a) - u32::from(s);
            }
        }
        for (out, &sum) in last.iter_mut().zip(self.sums.iter()) {
            *out = average(sum);
        }
    }
}

fn transpose(src: &[u8], dst: &mut [u8], width: usize) {
    transpose::transpose(src, dst, width, src.len() / width);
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

fn compact_rows(pix: &mut [u8], width: usize, radius: usize) -> Range<usize> {
    let skip = redundant_rows(pix, width, radius);
    if !skip.is_empty() {
        pix.copy_within(skip.end.., skip.start);
    }
    skip
}

fn restore_columns(pix: &mut [u8], width: usize, skip: &Range<usize>) {
    if skip.is_empty() {
        return;
    }
    let height = pix.len() / width;
    let left = skip.start / height;
    let right = skip.end / height;
    let compact = width - (right - left);
    for y in (0..height).rev() {
        let src = y * compact;
        let dst = y * width;
        pix.copy_within(src + left..src + compact, dst + right);
        pix.copy_within(src..src + left, dst);
        let value = pix[dst + right];
        pix[dst + left..dst + right].fill(value);
    }
}

fn restore_rows(pix: &mut [u8], width: usize, skip: &Range<usize>) {
    if skip.is_empty() {
        return;
    }
    pix.copy_within(skip.start..pix.len() - skip.len(), skip.end);
    let (head, tail) = pix.split_at_mut(skip.end);
    for row in head[skip.start..].chunks_exact_mut(width) {
        row.copy_from_slice(&tail[..width]);
    }
}

#[derive(Default)]
pub(super) struct Blur {
    tmp: Vec<u8>,
    columns: Vec<u32>,
}

impl Blur {
    fn passes(&mut self, dst: &mut [u8], width: usize, radius: usize) {
        self.columns.resize(width, 0);
        let mut blur = BoxBlur {
            radius,
            sums: &mut self.columns,
        };
        blur.three_passes(&mut self.tmp[..dst.len()], dst);
    }

    pub(super) fn apply(&mut self, pix: &mut [u8], width: usize, radius: usize) {
        if pix.is_empty() {
            return;
        }
        let rows = compact_rows(pix, width, radius);
        let len = pix.len() - rows.len();
        let height = len / width;
        self.tmp.resize(len, 0);
        transpose(&pix[..len], &mut self.tmp, width);

        let columns = compact_rows(&mut self.tmp, height, radius);
        let compact = &mut pix[..len - columns.len()];
        let compact_width = compact.len() / height;
        self.passes(compact, height, radius);
        transpose(compact, &mut self.tmp[..compact.len()], height);
        self.passes(compact, compact_width, radius);

        restore_columns(&mut pix[..len], width, &columns);
        restore_rows(pix, width, &rows);
    }
}
