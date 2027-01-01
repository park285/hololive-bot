use super::super::num::{index, trunc};
use crate::draw::image::Image;

fn sample(src: &Image, sx: i32, sy: i32) -> [f64; 4] {
    let o = index(sy) * src.stride() + index(sx) * 4;
    [0, 1, 2, 3].map(|k| f64::from(u32::from(src.pixels[o + k]) * 0x101))
}

fn lerp(a: [f64; 4], b: [f64; 4], f0: f64, f1: f64) -> [f64; 4] {
    [0, 1, 2, 3].map(|k| f1 * a[k] + f0 * b[k])
}

struct Axis {
    s0: i32,
    s1: i32,
    f0: f64,
    f1: f64,
}

fn axis(d: i32, scale: f64, n: i32) -> Axis {
    let s = (f64::from(d) + 0.5) * scale - 0.5;
    let s0 = trunc(s);
    let f0 = s - f64::from(s0);
    if s < 0.0 {
        Axis {
            s0: 0,
            s1: 0,
            f0: 0.0,
            f1: 1.0,
        }
    } else if s0 + 1 > n - 1 {
        Axis {
            s0: n - 1,
            s1: n - 1,
            f0: 1.0,
            f1: 0.0,
        }
    } else {
        Axis {
            s0,
            s1: s0 + 1,
            f0,
            f1: 1.0 - f0,
        }
    }
}

pub fn approx_bilinear(dst: &mut Image, src: &Image) {
    if dst.rect.is_empty() {
        return;
    }
    let (sw, sh) = (src.rect.width(), src.rect.height());
    let (dw, dh) = (dst.rect.width(), dst.rect.height());
    let yscale = f64::from(sh) / f64::from(dh);
    let xscale = f64::from(sw) / f64::from(dw);
    let cols: Vec<_> = (0..dw).map(|x| axis(x, xscale, sw)).collect();
    let mut rows = [vec![[0.0; 4]; index(dw)], vec![[0.0; 4]; index(dw)]];
    let mut next = 0;
    let stride = dst.stride();
    for (y, row) in (0..dh).zip(dst.pixels.chunks_exact_mut(stride)) {
        let ay = axis(y, yscale, sh);
        next = next.max(ay.s0);
        while next <= ay.s1 {
            interpolate(src, next, &cols, &mut rows[index(next) % 2]);
            next += 1;
        }
        let top = &rows[index(ay.s0) % 2];
        let bottom = &rows[index(ay.s1) % 2];
        for ((out, &a), &b) in row.as_chunks_mut::<4>().0.iter_mut().zip(top).zip(bottom) {
            *out = lerp(a, b, ay.f0, ay.f1).map(|v| trunc(v).to_be_bytes()[2]);
        }
    }
}

fn interpolate(src: &Image, y: i32, cols: &[Axis], row: &mut [[f64; 4]]) {
    for (out, x) in row.iter_mut().zip(cols) {
        *out = lerp(sample(src, x.s0, y), sample(src, x.s1, y), x.f0, x.f1);
    }
}
