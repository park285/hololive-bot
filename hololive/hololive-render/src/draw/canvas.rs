use tiny_skia::{FillRule, Mask, PathBuilder, Transform};

use super::color::{Rgba, hex};
use super::geom::{Pt, Rect, Shape, circle, mv, outline, xf};
use super::image::{Alpha, IRect, Image};
use super::num::{byte, ceil, floor, index, narrow, trunc};
use super::resample::{Aff3, downscale, transform};
use super::text::Fonts;
use crate::Photo;

pub struct Canvas<'a> {
    pub img: Image,
    pub s: f64,
    pub f: &'a Fonts<'a>,
    pub w: f64,
    pub h: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct Stop {
    pub t: f64,
    pub c: Rgba,
}

pub const fn stop(t: f64, c: Rgba) -> Stop {
    Stop { t, c }
}

pub struct Linear<'s> {
    pub from: Pt,
    pub to: Pt,
    pub stops: &'s [Stop],
}

#[derive(Clone, Copy, Debug)]
pub struct Drop {
    pub dx: f64,
    pub dy: f64,
    pub blur: f64,
    pub col: Rgba,
}

pub const fn drop(dx: f64, dy: f64, blur: f64, col: Rgba) -> Drop {
    Drop { dx, dy, blur, col }
}

#[derive(Clone, Copy, Debug)]
pub struct Tint {
    pub v: u32,
    pub alpha: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct Vignette {
    pub center: Pt,
    pub r0: f64,
    pub r1: f64,
    pub tint: Tint,
}

pub struct PreparedPhoto {
    layer: Image,
    mask: Alpha,
}

#[derive(Clone, Copy, Debug)]
pub struct Medallion {
    pub cx: f64,
    pub cy: f64,
    pub r: f64,
    pub angle: f64,
    pub tint: Tint,
}

pub fn grad_at(stops: &[Stop], t: f64) -> Rgba {
    if t <= stops[0].t {
        return stops[0].c;
    }
    for w in stops.windows(2) {
        if t <= w[1].t {
            return super::color::mix(w[0].c, w[1].c, (t - w[0].t) / (w[1].t - w[0].t));
        }
    }
    stops[stops.len() - 1].c
}

fn alpha_byte(a: f64) -> u8 {
    byte(a.clamp(0.0, 1.0) * 255.0 + 0.5)
}

fn box_pass(pix: &mut [u8], tmp: &mut [u8], line: (usize, usize, usize), rad: usize) {
    let (n, start, step) = line;
    let div = 2 * rad + 1;
    for _ in 0..3 {
        let mut sum: usize = (0..div)
            .map(|k| usize::from(pix[start + k.saturating_sub(rad).min(n - 1) * step]))
            .sum();
        for (i, t) in tmp.iter_mut().take(n).enumerate() {
            *t = u8::try_from((sum / div).min(255)).unwrap_or(u8::MAX);
            sum += usize::from(pix[start + (i + rad + 1).min(n - 1) * step]);
            sum -= usize::from(pix[start + i.saturating_sub(rad) * step]);
        }
        for (i, t) in tmp.iter().take(n).enumerate() {
            pix[start + i * step] = *t;
        }
    }
}

fn box_blur(m: &mut Alpha, rad: usize) {
    let (w, h) = (index(m.rect.dx()), index(m.rect.dy()));
    let mut tmp = vec![0u8; w.max(h)];
    for y in 0..h {
        box_pass(&mut m.pix, &mut tmp, (w, y * w, 1), rad);
    }
    for x in 0..w {
        box_pass(&mut m.pix, &mut tmp, (h, x, w), rad);
    }
}

fn render_photo_layer(img: &Image, mask_rect: IRect, aff: &Aff3) -> Image {
    let mut layer = Image::new(mask_rect);
    transform(&mut layer, aff, img);
    layer
}

impl<'a> Canvas<'a> {
    pub fn new(w: usize, h: usize, s: f64, f: &'a Fonts<'a>) -> Self {
        Self {
            img: Image::sized(
                index(trunc(super::num::float(w) * s)),
                index(trunc(super::num::float(h) * s)),
            ),
            s,
            f,
            w: super::num::float(w),
            h: super::num::float(h),
        }
    }

    pub const fn tall(&self) -> bool {
        self.h > self.w
    }

    pub const fn k_max(&self) -> f64 {
        if self.tall() { 1.24 } else { 1.12 }
    }

    fn dev_rect(&self, s: &Shape, pad: f64) -> IRect {
        let (x0, y0, x1, y1) = s.bounds();
        if x0.is_infinite() || (x0 + y0 + x1 + y1).is_nan() {
            return IRect::default();
        }
        IRect::canon(
            floor((x0 - pad) * self.s) - 1,
            floor((y0 - pad) * self.s) - 1,
            ceil((x1 + pad) * self.s) + 1,
            ceil((y1 + pad) * self.s) + 1,
        )
        .intersect(self.img.rect)
    }

    fn coverage(&self, s: &Shape, r: IRect) -> Alpha {
        let mut out = Alpha {
            rect: r,
            pix: vec![0; index(r.dx()) * index(r.dy())],
        };
        let (ox, oy) = (f64::from(r.x0), f64::from(r.y0));
        let mut pb = PathBuilder::new();
        for sb in s.subs.iter().filter(|sb| sb.pts.len() >= 2) {
            let mut pts = sb
                .pts
                .iter()
                .map(|p| (narrow(p.x * self.s - ox), narrow(p.y * self.s - oy)));
            if let Some((x, y)) = pts.next() {
                pb.move_to(x, y);
            }
            for (x, y) in pts {
                pb.line_to(x, y);
            }
            pb.close();
        }
        let size = (u32::try_from(r.dx()), u32::try_from(r.dy()));
        let (Some(path), (Ok(w), Ok(h))) = (pb.finish(), size) else {
            return out;
        };
        if let Some(mut m) = Mask::new(w, h) {
            m.fill_path(&path, FillRule::Winding, true, Transform::identity());
            out.pix.copy_from_slice(m.data());
        }
        out
    }

    pub fn mask(&self, s: &Shape, pad: f64) -> Option<Alpha> {
        let r = self.dev_rect(s, pad);
        if r.empty() {
            return None;
        }
        Some(self.coverage(s, r))
    }

    pub fn fill(&mut self, s: &Shape, col: Rgba) {
        if let Some(m) = self.mask(s, 0.0) {
            self.img.draw_uniform(m.rect, col.wide(), &m);
        }
    }

    pub fn stroke(&mut self, s: &Shape, w: f64, col: Rgba) {
        self.fill(&outline(s, w, false), col);
    }

    pub fn stroke_butt(&mut self, s: &Shape, w: f64, col: Rgba) {
        self.fill(&outline(s, w, true), col);
    }

    pub fn fill_linear(&mut self, s: &Shape, g: &Linear<'_>) {
        if g.stops.is_empty() {
            return;
        }
        let Some(m) = self.mask(s, 0.0) else {
            return;
        };
        let r = m.rect;
        let lut: Vec<Rgba> = (0..=255u8)
            .map(|i| grad_at(g.stops, f64::from(i) / 255.0))
            .collect();
        let mut layer = Image::new(r);
        let (x0s, y0s) = (g.from.x * self.s, g.from.y * self.s);
        let (dx, dy) = ((g.to.x - g.from.x) * self.s, (g.to.y - g.from.y) * self.s);
        let den = (dx * dx + dy * dy).max(1e-9);
        let t_step = dx / den;
        let start_dx = f64::from(r.x0) - x0s;
        for y in r.y0..r.y1 {
            let t0 = (start_dx * dx + (f64::from(y) - y0s) * dy) / den;
            for x in 0..r.dx() {
                let i = trunc((t0 + f64::from(x) * t_step) * 255.0 + 0.5).clamp(0, 255);
                let c = lut[index(i)];
                let o = layer.offset(r.x0 + x, y);
                layer.pix[o..o + 4].copy_from_slice(&[c.r, c.g, c.b, c.a]);
            }
        }
        self.img.draw_image(r, &layer, &m);
    }

    pub fn glow(&mut self, c: Pt, radius: f64, tint: Tint) {
        let s = self.s;
        let r = IRect::canon(
            trunc((c.x - radius) * s),
            trunc((c.y - radius) * s),
            trunc((c.x + radius) * s) + 1,
            trunc((c.y + radius) * s) + 1,
        )
        .intersect(self.img.rect);
        if r.empty() {
            return;
        }
        let mut m = Alpha {
            rect: r,
            pix: vec![0; index(r.dx()) * index(r.dy())],
        };
        for (x, y) in r.points() {
            let d = (f64::from(x) / s - c.x).hypot(f64::from(y) / s - c.y) / radius;
            if d >= 1.0 {
                continue;
            }
            let t = 1.0 - d;
            let o = m.offset(x, y);
            m.pix[o] = alpha_byte(tint.alpha * t * t * (3.0 - 2.0 * t));
        }
        self.img.draw_uniform(r, hex(tint.v).wide(), &m);
    }

    pub fn shadow(&mut self, s: &Shape, d: Drop) {
        let Some(mut m) = self.mask(&xf(s, mv(d.dx, d.dy)), d.blur * 2.0) else {
            return;
        };
        box_blur(&mut m, index(trunc(d.blur * self.s / 2.0).max(1)));
        self.img.draw_uniform(m.rect, d.col.wide(), &m);
    }

    pub fn clip(&mut self, s: &Shape, opacity: f64, paint: impl FnOnce(&mut Self)) {
        let Some(mut m) = self.mask(s, 0.0) else {
            return;
        };
        let mut layer = Canvas {
            img: Image::new(m.rect),
            s: self.s,
            f: self.f,
            w: self.w,
            h: self.h,
        };
        paint(&mut layer);
        if opacity < 1.0 {
            for v in &mut m.pix {
                *v = byte(f64::from(*v) * opacity);
            }
        }
        self.img.draw_image(m.rect, &layer.img, &m);
    }

    pub fn prepare_photo(
        &self,
        src: &Photo,
        clip: &Shape,
        frame: (Rect, f64),
    ) -> Option<PreparedPhoto> {
        let mask = self.mask(clip, 0.0)?;
        let (b, angle) = frame;
        let img = src.image();
        let (sw, sh) = (f64::from(img.rect.dx()), f64::from(img.rect.dy()));
        let k = (b.w * self.s / sw).max(b.h * self.s / sh);
        let (scx, scy) = (
            f64::from(img.rect.x0) + sw / 2.0,
            f64::from(img.rect.y0) + sh / 2.0,
        );
        let (cx, cy) = (b.cx() * self.s, b.cy() * self.s);
        let (cs, sn) = (angle.cos() * k, angle.sin() * k);
        let aff = Aff3([
            cs,
            -sn,
            cx - (cs * scx - sn * scy),
            sn,
            cs,
            cy - (sn * scx + cs * scy),
        ]);
        let layer = render_photo_layer(img, mask.rect, &aff);
        Some(PreparedPhoto { layer, mask })
    }

    pub fn draw_prepared_photo(&mut self, prepared: &PreparedPhoto) {
        self.img
            .draw_image(prepared.mask.rect, &prepared.layer, &prepared.mask);
    }

    pub fn photo(&mut self, src: &Photo, clip: &Shape, frame: (Rect, f64)) {
        if let Some(prepared) = self.prepare_photo(src, clip, frame) {
            self.draw_prepared_photo(&prepared);
        }
    }

    pub fn photo_affine(&mut self, img: &Image, clip: &Shape, aff: &Aff3) {
        if let Some(m) = self.mask(clip, 0.0) {
            let layer = render_photo_layer(img, m.rect, aff);
            self.img.draw_image(m.rect, &layer, &m);
        }
    }

    pub fn vignette(&mut self, clip: &Shape, v: Vignette) {
        let Some(mut m) = self.mask(clip, 0.0) else {
            return;
        };
        let s = self.s;
        let r = m.rect;
        for (x, y) in r.points() {
            let i = m.offset(x, y);
            if m.pix[i] == 0 {
                continue;
            }
            let dist = (f64::from(x) / s - v.center.x).hypot(f64::from(y) / s - v.center.y);
            let t = ((dist - v.r0) / (v.r1 - v.r0)).min(1.0);
            m.pix[i] = if t <= 0.0 {
                0
            } else {
                alpha_byte(v.tint.alpha * t * t * (3.0 - 2.0 * t) * f64::from(m.pix[i]) / 255.0)
            };
        }
        self.img.draw_uniform(r, hex(v.tint.v).wide(), &m);
    }

    pub fn medallion(&mut self, photo: Option<&Photo>, md: Medallion) {
        let clip = circle(md.cx, md.cy, md.r);
        let Some(photo) = photo else {
            self.fill(&clip, hex(md.tint.v));
            return;
        };
        let b = Rect::new(md.cx - md.r, md.cy - md.r, 2.0 * md.r, 2.0 * md.r);
        self.photo(photo, &clip, (b, md.angle));
        self.vignette(
            &clip,
            Vignette {
                center: Pt { x: md.cx, y: md.cy },
                r0: md.r * 0.74,
                r1: md.r * 1.04,
                tint: md.tint,
            },
        );
    }

    pub fn downscale(&self, w: usize, h: usize) -> Image {
        downscale(&self.img, w, h)
    }
}
