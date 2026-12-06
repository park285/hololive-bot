use std::f64::consts::PI;

use crate::Photo;
use crate::draw::canvas::Canvas;
use crate::draw::color::Rgba;
use crate::draw::geom::{Pt, Rect, Shape, poly, pt, rect};
use crate::draw::resample::Aff3;
use crate::draw::text::{Fonts, Txt};

pub fn sparkle(cx: f64, cy: f64, r: f64) -> Shape {
    let k = r * 0.19;
    let mut s = Shape::default();
    s.move_to(cx, cy - r);
    s.quad_to(pt(cx + k, cy - k), pt(cx + r, cy));
    s.quad_to(pt(cx + k, cy + k), pt(cx, cy + r));
    s.quad_to(pt(cx - k, cy + k), pt(cx - r, cy));
    s.quad_to(pt(cx - k, cy - k), pt(cx, cy - r));
    s.close();
    s
}

fn toward(from: Pt, to: Pt) -> (Pt, f64) {
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    let l = dx.hypot(dy);
    (pt(dx / l, dy / l), l)
}

pub fn rounded_tri(c: Pt, r: f64, cr: f64, angle: f64) -> Shape {
    let verts: [Pt; 3] = std::array::from_fn(|i| {
        let a = angle + crate::draw::num::float(i) * 2.0 * PI / 3.0;
        pt(c.x + r * a.cos(), c.y + r * a.sin())
    });
    let mut s = Shape::default();
    for i in 0..3 {
        let (prev, cur, next) = (verts[(i + 2) % 3], verts[i], verts[(i + 1) % 3]);
        let (u1, l1) = toward(cur, prev);
        let (u2, l2) = toward(cur, next);
        let d = cr.min(l1 * 0.35).min(l2 * 0.35);
        let p1 = pt(cur.x + u1.x * d, cur.y + u1.y * d);
        let p2 = pt(cur.x + u2.x * d, cur.y + u2.y * d);
        if i == 0 {
            s.move_to(p1.x, p1.y);
        } else {
            s.line_to(p1.x, p1.y);
        }
        s.quad_to(cur, p2);
    }
    s.close();
    s
}

pub fn stroke_inset_rect(c: &mut Canvas<'_>, b: Rect, w: f64, col: Rgba) {
    if b.w <= 2.0 * w || b.h <= 2.0 * w {
        return;
    }
    c.fill(&rect(b.x, b.y, b.w, w), col);
    c.fill(&rect(b.x, b.bottom() - w, b.w, w), col);
    c.fill(&rect(b.x, b.y + w, w, b.h - 2.0 * w), col);
    c.fill(&rect(b.right() - w, b.y + w, w, b.h - 2.0 * w), col);
}

pub struct Hatch {
    pub base: Rgba,
    pub stripe: Rgba,
    pub pitch: f64,
    pub thickness: f64,
}

#[expect(
    clippy::while_float,
    reason = "stripe offsets accumulate in the same order as the reference loop"
)]
#[expect(
    clippy::approx_constant,
    reason = "the reference hatch uses the truncated 0.7071 diagonal factor"
)]
pub fn fill_hatch(c: &mut Canvas<'_>, b: Rect, h: &Hatch) {
    c.clip(&b.shape(), 1.0, |l| {
        l.fill(&b.shape(), h.base);
        let span = b.w + b.h;
        let dx = h.thickness * 0.7071;
        let mut d = -b.h;
        while d < span {
            let (x0, y0, x1, y1) = (b.x + d, b.y + b.h, b.x + d + b.h, b.y);
            l.fill(&poly(&[x0, y0, x0 + dx, y0, x1 + dx, y1, x1, y1]), h.stripe);
            d += h.pitch;
        }
    });
}

fn photo_span(src: &Photo) -> (f64, f64, i32) {
    let (w, h) = src.size();
    (f64::from(w.max(1)), f64::from(h.max(1)), h)
}

pub fn photo(c: &mut Canvas<'_>, src: &Photo, clip: &Shape, b: Rect) {
    let (sw, sh, _) = photo_span(src);
    let k = (b.w * c.s / sw).max(b.h * c.s / sh);
    let (scx, scy) = (sw / 2.0, sh / 2.0);
    let (cx, cy) = (b.cx() * c.s, b.cy() * c.s);
    let aff = Aff3([k, 0.0, cx - k * scx, 0.0, k, cy - k * scy]);
    c.photo_affine(src.image(), clip, &aff);
}

fn white_matte(src: &Photo, x: i32, y: i32) -> bool {
    let [r, g, b, a] = src.rgba16(x, y);
    a < 32768 || (r > 60000 && g > 60000 && b > 60000)
}

fn edge_radius(src: &Photo, center: Pt, dir: (f64, f64)) -> Option<f64> {
    let (w, h) = src.size();
    (40..=100).rev().find_map(|step| {
        let t = f64::from(step) / 100.0;
        let px = crate::draw::num::round(center.x + dir.0 * center.x * t).clamp(0, w - 1);
        let py = crate::draw::num::round(center.y + dir.1 * center.y * t).clamp(0, h - 1);
        (!white_matte(src, px, py))
            .then(|| (f64::from(px) - center.x).hypot(f64::from(py) - center.y))
    })
}

fn circular_safe_radius(src: &Photo) -> Option<f64> {
    let (w, h) = src.size();
    if w < 16 || h < 16 {
        return None;
    }
    let corners = [(2, 2), (w - 3, 2), (2, h - 3), (w - 3, h - 3)]
        .into_iter()
        .filter(|&(x, y)| white_matte(src, x, y))
        .count();
    if corners < 3 {
        return None;
    }
    let center = pt(f64::from(w) / 2.0, f64::from(h) / 2.0);
    let dirs = [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)];
    let min_r = dirs
        .into_iter()
        .filter_map(|d| edge_radius(src, center, d))
        .fold(center.x.hypot(center.y), f64::min);
    Some(min_r * 0.965)
}

pub fn photo_focus(c: &mut Canvas<'_>, src: &Photo, b: Rect, bias_y: f64) {
    let (sw, sh, h) = photo_span(src);
    let mut k = (b.w * c.s / sw).max(b.h * c.s / sh);
    let safe = circular_safe_radius(src).filter(|&r| r > 8.0);
    if let Some(r) = safe {
        k = k.max((b.w * c.s / 2.0).hypot(b.h * c.s / 2.0) / r);
    }
    let scx = sw / 2.0;
    let mut scy = sh * (0.5 + bias_y);
    if let Some(r) = safe {
        let half_w = (b.w * c.s / k) / 2.0;
        let half_h = (b.h * c.s / k) / 2.0;
        let max_off = ((r * r - half_w * half_w).max(0.0).sqrt() - half_h).max(0.0);
        let center = sh / 2.0;
        scy = (center - max_off).max((center + max_off).min(scy));
    } else {
        let half_vis = (b.h * c.s / k) / 2.0;
        scy = half_vis.max((f64::from(h) - half_vis).min(scy));
    }
    let (cx, cy) = (b.cx() * c.s, b.cy() * c.s);
    let aff = Aff3([k, 0.0, cx - k * scx, 0.0, k, cy - k * scy]);
    c.photo_affine(src.image(), &b.shape(), &aff);
}

pub fn clamp(f: &Fonts<'_>, t: Txt, s: &str, max_w: f64) -> String {
    if max_w <= 0.0 {
        return String::new();
    }
    if f.width(t, s) <= max_w {
        return s.to_owned();
    }
    let mut chars: Vec<char> = s.chars().collect();
    while chars.pop().is_some() {
        let mut cand = chars
            .iter()
            .collect::<String>()
            .trim_end_matches(' ')
            .to_owned();
        if cand.is_empty() {
            return String::new();
        }
        cand.push('…');
        if f.width(t, &cand) <= max_w {
            return cand;
        }
    }
    String::new()
}

pub fn fill_all(c: &mut Canvas<'_>, col: Rgba) {
    for px in c.img.pix.as_chunks_mut::<4>().0 {
        *px = [col.r, col.g, col.b, col.a];
    }
}
