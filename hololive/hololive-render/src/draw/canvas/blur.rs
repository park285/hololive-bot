use std::ops::{Add, Range, Sub};

#[cfg(test)]
mod tests;

const PASSES: usize = 3;
const MAX_NARROW_RADIUS: usize = 90;
const _: () = assert!(255 * (2 * MAX_NARROW_RADIUS + 1) <= 0xFFFF);

fn narrow_average(radius: usize) -> impl Fn(u16) -> u8 + Copy {
    let div = u32::try_from(2 * radius + 1).expect("narrow radius");
    let shift = div.ilog2();
    let recip = u16::try_from((1 << (16 + shift)) / div + 1).expect("narrow radius");
    move |sum| {
        let [_, _, low, high] = (u32::from(sum) * u32::from(recip)).to_le_bytes();
        (u16::from_le_bytes([low, high]) >> shift).to_le_bytes()[0]
    }
}

fn wide_average(radius: usize) -> impl Fn(u32) -> u8 + Copy {
    let div = u32::try_from(2 * radius + 1).unwrap_or(u32::MAX);
    move |sum| u8::try_from(sum / div).unwrap_or(u8::MAX)
}

struct BoxBlur<'a, S, F> {
    radius: usize,
    sums: &'a mut [S],
    average: F,
}

impl<S, F> BoxBlur<'_, S, F>
where
    S: Copy + From<u8> + Add<Output = S> + Sub<Output = S>,
    F: Fn(S) -> u8,
{
    fn three_passes(&mut self, a: &mut [u8], b: &mut [u8]) {
        self.step(a, b);
        self.step(b, a);
        self.step(a, b);
    }

    fn step(&mut self, src: &[u8], dst: &mut [u8]) {
        let w = self.sums.len();
        let h = src.len() / w;
        let rad = self.radius;
        let row = |y: usize| &src[y.min(h - 1) * w..][..w];
        self.sums.fill(S::from(0));
        for k in 0..=2 * rad {
            for (sum, &v) in self.sums.iter_mut().zip(row(k.saturating_sub(rad))) {
                *sum = *sum + S::from(v);
            }
        }
        let (rows, last) = dst.split_at_mut(dst.len() - w);
        for (y, out) in rows.chunks_exact_mut(w).enumerate() {
            let edges = row(y + rad + 1).iter().zip(row(y.saturating_sub(rad)));
            for ((out, sum), (&add, &sub)) in out.iter_mut().zip(self.sums.iter_mut()).zip(edges) {
                *out = (self.average)(*sum);
                *sum = *sum - S::from(sub) + S::from(add);
            }
        }
        for (out, &sum) in last.iter_mut().zip(self.sums.iter()) {
            *out = (self.average)(sum);
        }
    }
}

fn redundant(run: &Range<usize>, len: usize, radius: usize) -> Range<usize> {
    let margin = PASSES * radius;
    if run.len() <= 2 * margin + 1 {
        return len..len;
    }
    run.start + margin..run.end - margin - 1
}

fn redundant_rows(pix: &[u8], width: usize, radius: usize) -> Range<usize> {
    let height = pix.len() / width;
    let center = height / 2;
    let (head, tail) = pix.split_at(center * width);
    let row = &tail[..width];
    let above = head.rchunks_exact(width).take_while(|r| *r == row).count();
    let below = tail.chunks_exact(width).take_while(|r| *r == row).count();
    redundant(&(center - above..center + below), height, radius)
}

fn redundant_columns<'a>(
    rows: impl Iterator<Item = &'a [u8]>,
    width: usize,
    radius: usize,
) -> Range<usize> {
    let center = width / 2;
    let mut run = 0..width;
    for row in rows {
        let same = &row[run.clone()];
        if same[1..] == same[..same.len() - 1] {
            continue;
        }
        let differs = |v: &u8| *v != row[center];
        let left = row[run.start..center].iter().rposition(differs);
        let right = row[center..run.end].iter().position(differs);
        run.start += left.map_or(0, |i| i + 1);
        run.end = right.map_or(run.end, |i| center + i);
        if redundant(&run, width, radius).is_empty() {
            break;
        }
    }
    redundant(&run, width, radius)
}

#[derive(Default)]
pub(super) struct Blur {
    compact: Vec<u8>,
    tmp: Vec<u8>,
    sums: Vec<u16>,
}

impl Blur {
    fn transposed_passes(&mut self, width: usize, radius: usize) {
        let height = self.compact.len() / width;
        transpose::transpose(&self.compact, &mut self.tmp, width, height);
        let (a, b) = (&mut self.tmp, &mut self.compact);
        if (1..=MAX_NARROW_RADIUS).contains(&radius) {
            self.sums.resize(height, 0);
            BoxBlur {
                radius,
                sums: &mut self.sums,
                average: narrow_average(radius),
            }
            .three_passes(a, b);
        } else {
            BoxBlur {
                radius,
                sums: &mut vec![0; height],
                average: wide_average(radius),
            }
            .three_passes(a, b);
        }
    }

    pub(super) fn apply(&mut self, pix: &mut [u8], width: usize, radius: usize) {
        if pix.is_empty() {
            return;
        }
        let height = pix.len() / width;
        let rows = redundant_rows(pix, width, radius);
        let kept = || {
            (0..rows.start)
                .chain(rows.end..height)
                .map(|y| y * width..(y + 1) * width)
        };
        let columns = redundant_columns(kept().map(|row| &pix[row]), width, radius);

        self.compact.clear();
        for row in kept().map(|row| &pix[row]) {
            self.compact.extend_from_slice(&row[..columns.start]);
            self.compact.extend_from_slice(&row[columns.end..]);
        }
        self.tmp.resize(self.compact.len(), 0);
        let compact_width = width - columns.len();
        self.transposed_passes(compact_width, radius);
        self.transposed_passes(height - rows.len(), radius);

        for (row, blurred) in kept().zip(self.compact.chunks_exact(compact_width)) {
            let row = &mut pix[row];
            let (left, right) = blurred.split_at(columns.start);
            row[..columns.start].copy_from_slice(left);
            row[columns.end..].copy_from_slice(right);
            if let Some(&value) = right.first() {
                row[columns.clone()].fill(value);
            }
        }
        let (head, tail) = pix.split_at_mut(rows.end * width);
        for row in head[rows.start * width..].chunks_exact_mut(width) {
            row.copy_from_slice(&tail[..width]);
        }
    }
}
