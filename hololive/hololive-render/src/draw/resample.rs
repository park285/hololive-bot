use super::geom::Affine;
use super::image::{Image, PixelRect};
use super::num::{floor, trunc};
use kernel::{FilterKernel1D, cubic_weights};
use separable::transform_separable;

mod bilinear;
mod kernel;
mod separable;

#[cfg(test)]
mod tests;

pub use bilinear::approx_bilinear;

fn transform_rect(m: &Affine, sr: PixelRect) -> PixelRect {
    let corners = [
        (sr.x0, sr.y0),
        (sr.x1, sr.y0),
        (sr.x0, sr.y1),
        (sr.x1, sr.y1),
    ];
    let mut dr = PixelRect::default();
    for (i, &(px, py)) in corners.iter().enumerate() {
        let (sx, sy) = (f64::from(px), f64::from(py));
        let point = m.pt(sx, sy);
        let (dx, dy) = (floor(point.x), floor(point.y));
        if i == 0 {
            dr = PixelRect::new(dx, dy, dx + 1, dy + 1);
            continue;
        }
        dr.x0 = dr.x0.min(dx);
        dr.x1 = dr.x1.max(dx + 1);
        dr.y0 = dr.y0.min(dy);
        dr.y1 = dr.y1.max(dy + 1);
    }
    dr
}

fn convolve(src: &Image, origin: (i32, i32), horizontal: &[f64], vertical: &[f64]) -> [f64; 4] {
    let start = src.offset(origin.0, origin.1);
    let rows = src.pixels[start..].chunks(src.stride());
    let mut result = [0.0; 4];
    for (row, &yw) in rows.zip(vertical) {
        if yw == 0.0 {
            continue;
        }
        for (pixel, &xw) in row.as_chunks::<4>().0.iter().zip(horizontal) {
            let weight = xw * yw;
            for (out, &channel) in result.iter_mut().zip(pixel) {
                *out += f64::from(u32::from(channel) * 257) * weight;
            }
        }
    }
    result
}

fn interior_sample(src: &Image, sx: f64, sy: f64) -> Option<[f64; 4]> {
    let x = floor(sx) - 1;
    let y = floor(sy) - 1;
    if !src.rect.contains(x, y) || !src.rect.contains(x + 3, y + 3) {
        return None;
    }
    let xw = cubic_weights(sx, x);
    let yw = cubic_weights(sy, y);
    Some(convolve(src, (x, y), &xw, &yw))
}

fn rounded_wide_to_u8(f: f64) -> u8 {
    let i = trunc(f + 0.5).clamp(0, 0xffff);
    u16::try_from(i).unwrap_or(0).to_be_bytes()[0]
}

struct InvTransform {
    m: Affine,
    bx: i32,
    by: i32,
}

fn transform_2d(dst: &mut Image, src: &Image, adr: PixelRect, inv: &InvTransform) {
    let sr = src.rect;
    let (m, bx, by) = (&inv.m, inv.bx, inv.by);
    let xscale = m.xx.abs().max(m.xy.abs());
    let yscale = m.yx.abs().max(m.yy.abs());
    let mut kx = FilterKernel1D::new();
    let mut ky = FilterKernel1D::new();
    for y in adr.y0..adr.y1 {
        let dyf = f64::from(y) + 0.5;
        for x in adr.x0..adr.x1 {
            let dxf = f64::from(x) + 0.5;
            let point = m.pt(dxf, dyf);
            let (sx, sy) = (point.x, point.y);
            if !sr.contains(trunc(sx) + bx, trunc(sy) + by) {
                continue;
            }
            let sx = sx + f64::from(bx) - 0.5;
            let sy = sy + f64::from(by) - 0.5;
            let interior = if xscale <= 1.0 && yscale <= 1.0 {
                interior_sample(src, sx, sy)
            } else {
                None
            };
            let p = interior.unwrap_or_else(|| {
                kx.fill(sx, xscale, (sr.x0, sr.x1));
                ky.fill(sy, yscale, (sr.y0, sr.y1));
                convolve(src, (kx.lo, ky.lo), &kx.weights, &ky.weights)
            });
            let pa = p[3];
            let o = dst.offset(x, y);
            for (k, c) in dst.pixels[o..o + 4].iter_mut().enumerate() {
                *c = rounded_wide_to_u8(p[k].min(pa));
            }
        }
    }
}

pub fn transform(dst: &mut Image, s2d: &Affine, src: &Image) {
    let sr = src.rect;
    let dr = transform_rect(s2d, sr);
    let adr = dst.rect.intersect(dr);
    if adr.is_empty() || sr.is_empty() {
        return;
    }
    let mut d2s = s2d.inverse();
    let bias = transform_rect(&d2s, adr);
    let (bx, by) = (bias.x0 - 1, bias.y0 - 1);
    d2s.tx -= f64::from(bx);
    d2s.ty -= f64::from(by);
    let inv = InvTransform { m: d2s, bx, by };
    if inv.m.is_positive_axis_aligned() {
        transform_separable(dst, src, adr, &inv);
    } else {
        transform_2d(dst, src, adr, &inv);
    }
}
