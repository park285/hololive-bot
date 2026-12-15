use std::array;

use super::Image;

type Pixel = [i32; 4];
const TAPS: [i32; 8] = [-3, -9, 29, 111, 111, 29, -9, -3];
const ROWS: usize = TAPS.len();
const WEIGHT: i32 = 256;

#[derive(Default)]
pub struct HalfScale {
    ring: Vec<Pixel>,
    columns: Vec<[u8; 4]>,
}

impl HalfScale {
    pub(super) fn resize(&mut self, src: &Image, dst: &mut Image) {
        let (w, h) = (dst.width(), dst.height());
        self.ring.resize(ROWS * w, [0; 4]);
        self.columns.resize(w * 2, [0; 4]);
        let mut next = 0;
        for (y, row) in dst.pix.chunks_exact_mut(w * 4).enumerate() {
            let start = 2 * y;
            while next < start + ROWS {
                let offset = (next % ROWS) * w;
                fill_slot(
                    src,
                    next,
                    &mut self.ring[offset..offset + w],
                    &mut self.columns,
                );
                next += 1;
            }
            let rows = array::from_fn(|i| {
                let offset = ((start + i) % ROWS) * w;
                &self.ring[offset..offset + w]
            });
            vertical(rows, row.as_chunks_mut::<4>().0, weight_sum(y, h));
        }
    }
}

fn fill_slot(src: &Image, padded_y: usize, slot: &mut [Pixel], columns: &mut [[u8; 4]]) {
    if (3..src.height() + 3).contains(&padded_y) {
        let base = (padded_y - 3) * src.stride();
        horizontal(
            src.pix[base..base + src.stride()].as_chunks::<4>().0,
            slot,
            columns,
        );
    } else {
        slot.fill([0; 4]);
    }
}

const fn weighted(outer: i32, inner: i32, shoulder: i32, center: i32) -> i32 {
    TAPS[0] * outer + TAPS[1] * inner + TAPS[2] * shoulder + TAPS[3] * center
}

fn filter<T: Copy + Into<i32>>(window: &[[T; 4]; ROWS]) -> Pixel {
    array::from_fn(|k| {
        let pair = |i: usize| window[i][k].into() + window[7 - i][k].into();
        weighted(pair(0), pair(1), pair(2), pair(3))
    })
}

fn weight_sum(i: usize, len: usize) -> i32 {
    match i.min(len - 1 - i) {
        0 => WEIGHT - TAPS[0] - TAPS[1] - TAPS[2],
        1 => WEIGHT - TAPS[0],
        _ => WEIGHT,
    }
}

fn horizontal(src: &[[u8; 4]], dst: &mut [Pixel], columns: &mut [[u8; 4]]) {
    let w = dst.len();
    let (even, odd) = columns.split_at_mut(w);
    for ((a, b), [first, second]) in even
        .iter_mut()
        .zip(odd.iter_mut())
        .zip(src.as_chunks::<2>().0)
    {
        *a = *first;
        *b = *second;
    }
    horizontal_interior(even.as_flattened(), odd.as_flattened(), &mut dst[2..w - 2]);
    for x in [0, 1, w - 2, w - 1] {
        let mut window = [[0; 4]; ROWS];
        let from = (2 * x).saturating_sub(3);
        let to = (2 * x + 5).min(src.len());
        let left = 3usize.saturating_sub(2 * x);
        window[left..left + (to - from)].copy_from_slice(&src[from..to]);
        dst[x] = filter(&window);
    }
}

fn horizontal_interior(even: &[u8], odd: &[u8], dst: &mut [Pixel]) {
    let out = dst.as_flattened_mut();
    let even = &even[..out.len() + 16];
    let odd = &odd[..out.len() + 16];
    let pair = |a: u8, b: u8| i32::from(a) + i32::from(b);
    for (i, channel) in out.iter_mut().enumerate() {
        *channel = weighted(
            pair(odd[i], even[i + 16]),
            pair(even[i + 4], odd[i + 12]),
            pair(odd[i + 4], even[i + 12]),
            pair(even[i + 8], odd[i + 8]),
        );
    }
}

fn vertical_interior(rows: [&[Pixel]; ROWS], dst: &mut [[u8; 4]]) {
    let end = dst.len() - 2;
    let [a, b, c, d, e, f, g, h] = rows.map(|r| r[2..end].as_flattened());
    let out = &mut dst[2..end];
    for (i, channel) in out.as_flattened_mut().iter_mut().enumerate() {
        let v = weighted(a[i] + h[i], b[i] + g[i], c[i] + f[i], d[i] + e[i]);
        *channel = ((v + (v >> 8) + 128) >> 16).clamp(0, 255).to_le_bytes()[0];
    }
    for pixel in out {
        *pixel = pixel.map(|v| v.min(pixel[3]));
    }
}

fn edge(p: Pixel, divisor: i32) -> [u8; 4] {
    let d = i64::from(divisor);
    p.map(|v| {
        let value = (i64::from(v.min(p[3])) * 257 + d / 2) / d;
        value.clamp(0, 65535).to_be_bytes()[6]
    })
}

fn vertical(rows: [&[Pixel]; ROWS], dst: &mut [[u8; 4]], height_weight: i32) {
    let w = dst.len();
    let pixel = |x: usize| filter(&rows.map(|row| row[x]));
    if height_weight == WEIGHT {
        vertical_interior(rows, dst);
        for x in [0, 1, w - 2, w - 1] {
            dst[x] = edge(pixel(x), height_weight * weight_sum(x, w));
        }
    } else {
        for (x, out) in dst.iter_mut().enumerate() {
            *out = edge(pixel(x), height_weight * weight_sum(x, w));
        }
    }
}
