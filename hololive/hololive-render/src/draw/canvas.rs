use tiny_skia::{FillRule, IntSize, Mask, PathBuilder, Transform};

use super::color::{Rgba, hex};
use super::geom::{Pt, Rect, Shape, circle, mv, outline, pt, xf};
use super::image::{AlphaMask, Image, MaskView, PixelRect};
use super::num::{byte, ceil, floor, index, narrow, trunc};
use super::resample::{Aff3, transform};
use super::text::Fonts;
use crate::Photo;

mod outlines;
mod scan;

#[cfg(test)]
mod tests;

pub(super) use outlines::OutlineCache;

#[derive(Default)]
struct Scratch {
    mask: Vec<u8>,
    layer: Vec<u8>,
    radial_x: Vec<f64>,
}

impl Scratch {
    fn radial(&mut self, rect: PixelRect, origin: (Pt, f64), alpha: impl Fn(f64, u8) -> u8) {
        let (center, scale) = origin;
        let square = |pos: i32, offset: f64| (f64::from(pos) / scale - offset).powi(2);
        self.radial_x.clear();
        self.radial_x
            .extend((rect.x0..rect.x1).map(|x| square(x, center.x)));
        let width = self.radial_x.len();
        self.mask.resize(width * index(rect.height()), 0);
        for (y, row) in (rect.y0..rect.y1).zip(self.mask.chunks_exact_mut(width)) {
            let dy = square(y, center.y);
            for (px, &dx) in row.iter_mut().zip(&self.radial_x) {
                *px = alpha(dx + dy, *px);
            }
        }
    }
}

pub struct Canvas<'a> {
    pub img: Image,
    pub s: f64,
    pub f: &'a Fonts<'a>,
    pub w: f64,
    pub h: f64,
    scratch: Scratch,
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

fn fill_coverage(scale: f64, s: &Shape, r: PixelRect, buf: &mut Vec<u8>) {
    let (w, h) = (index(r.width()), index(r.height()));
    let need = w * h;
    buf.clear();
    buf.resize(need, 0);
    match scan::fill(scale, s, r, buf) {
        scan::Scan::Drawn => {}
        scan::Scan::Unsupported => rasterize(scale, s, r, buf),
    }
}

fn downsample_text(samples: &[u8], stride: usize) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(samples.len() / 4);
    for rows in samples.chunks_exact(2 * stride) {
        let (top, bottom) = rows.split_at(stride);
        let pairs = top.as_chunks::<2>().0.iter().zip(bottom.as_chunks::<2>().0);
        pixels.extend(pairs.map(|(&[a, b], &[c, d])| {
            let sum = u16::from(a) + u16::from(b) + u16::from(c) + u16::from(d);
            u8::try_from((sum + 2) / 4).expect("average of four bytes")
        }));
    }
    pixels
}

fn rasterize(scale: f64, s: &Shape, r: PixelRect, buf: &mut Vec<u8>) {
    let (w, h) = (index(r.width()), index(r.height()));
    let (ox, oy) = (f64::from(r.x0), f64::from(r.y0));
    let mut pb = PathBuilder::new();
    for sb in s.subs.iter().filter(|sb| sb.pts.len() >= 2) {
        let mut pts = sb
            .pts
            .iter()
            .map(|p| (narrow(p.x * scale - ox), narrow(p.y * scale - oy)));
        if let Some((x, y)) = pts.next() {
            pb.move_to(x, y);
        }
        for (x, y) in pts {
            pb.line_to(x, y);
        }
        pb.close();
    }
    let Some(path) = pb.finish() else {
        return;
    };
    let Some(size) = u32::try_from(w)
        .ok()
        .zip(u32::try_from(h).ok())
        .and_then(|(wu, hu)| IntSize::from_wh(wu, hu))
    else {
        return;
    };
    let owned = std::mem::take(buf);
    if let Some(mut m) = Mask::from_vec(owned, size) {
        m.fill_path(&path, FillRule::Winding, true, Transform::identity());
        *buf = m.take();
    }
}

fn render_photo_layer(img: &Image, mask_rect: PixelRect, aff: &Aff3, pixels: Vec<u8>) -> Image {
    let mut layer = Image::with_buffer(mask_rect, pixels);
    transform(&mut layer, aff, img);
    layer
}

fn aligned_rect(s: &Shape, scale: f64) -> Option<PixelRect> {
    let [path] = s.subs.as_slice() else {
        return None;
    };
    let [a, b, c, d] = path.pts.as_slice() else {
        return None;
    };
    if !path.closed || *b != pt(c.x, a.y) || *d != pt(a.x, c.y) {
        return None;
    }
    let coords = [a.x, a.y, c.x, c.y].map(|v| v * scale);
    if coords.into_iter().any(|v| v.fract() != 0.0) {
        return None;
    }
    let [x0, y0, x1, y1] = coords.map(trunc);
    Some(PixelRect::from_corners(x0, y0, x1, y1))
}

impl<'a> Canvas<'a> {
    pub const CARD_WIDTH: f64 = 1080.0;
    pub const CARD_HEIGHT: f64 = 1440.0;

    pub fn card(f: &'a Fonts<'a>) -> Self {
        Self {
            img: Image::sized(crate::OUTPUT_WIDTH, crate::OUTPUT_HEIGHT),
            s: super::num::float(crate::OUTPUT_WIDTH) / Self::CARD_WIDTH,
            f,
            w: Self::CARD_WIDTH,
            h: Self::CARD_HEIGHT,
            scratch: Scratch::default(),
        }
    }

    #[cfg(test)]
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
            scratch: Scratch::default(),
        }
    }

    fn device_bounds(&self, s: &Shape, pad: f64) -> PixelRect {
        let (x0, y0, x1, y1) = s.bounds();
        if x0.is_infinite() || (x0 + y0 + x1 + y1).is_nan() {
            return PixelRect::default();
        }
        PixelRect::from_corners(
            floor((x0 - pad) * self.s) - 1,
            floor((y0 - pad) * self.s) - 1,
            ceil((x1 + pad) * self.s) + 1,
            ceil((y1 + pad) * self.s) + 1,
        )
    }

    fn dev_rect(&self, s: &Shape) -> PixelRect {
        self.device_bounds(s, 0.0).intersect(self.img.rect)
    }

    fn mask_into(&mut self, s: &Shape) -> Option<PixelRect> {
        let r = self.dev_rect(s);
        if r.is_empty() {
            return None;
        }
        fill_coverage(self.s, s, r, &mut self.scratch.mask);
        Some(r)
    }

    pub(super) fn text_mask(&mut self, shape: &Shape) -> AlphaMask {
        let rect = self.dev_rect(shape);
        if rect.is_empty() {
            return AlphaMask {
                rect,
                pixels: Vec::new(),
            };
        }
        let high = PixelRect::new(rect.x0 * 2, rect.y0 * 2, rect.x1 * 2, rect.y1 * 2);
        let samples = &mut self.scratch.mask;
        fill_coverage(self.s * 2.0, shape, high, samples);
        let pixels = downsample_text(samples, index(high.width()));
        AlphaMask { rect, pixels }
    }

    pub fn fill(&mut self, s: &Shape, col: Rgba) {
        if let Some(r) = aligned_rect(s, self.s) {
            self.img.fill_over(r, col.wide());
            return;
        }
        if let Some(r) = self.mask_into(s) {
            self.img.draw_uniform(
                r,
                col.wide(),
                MaskView {
                    rect: r,
                    pixels: &self.scratch.mask,
                },
            );
        }
    }

    pub fn tile(&mut self, period: (f64, f64), paint: impl FnOnce(&mut Self)) {
        let r = self.img.rect;
        if r.is_empty() {
            return;
        }
        let count = (1..=25)
            .find(|&n| {
                let whole = |p: f64| {
                    let exact = p * self.s * f64::from(n);
                    (exact - exact.round()).abs() < 1e-8
                };
                whole(period.0) && whole(period.1)
            })
            .expect("tile period at supported resolution");
        let w = trunc((period.0 * self.s * f64::from(count)).round()).min(r.width());
        let h = trunc((period.1 * self.s * f64::from(count)).round()).min(r.height());
        if w <= 0 || h <= 0 {
            return;
        }
        let mut tile = Self {
            img: Image::new(PixelRect::new(r.x0, r.y0, r.x0 + w, r.y0 + h)),
            s: self.s,
            f: self.f,
            w: self.w,
            h: self.h,
            scratch: Scratch::default(),
        };
        paint(&mut tile);
        let stride = self.img.stride();
        let rows = tile.img.pixels.chunks_exact(tile.img.stride()).cycle();
        for (out, src) in self.img.pixels.chunks_exact_mut(stride).zip(rows) {
            for chunk in out.chunks_mut(src.len()) {
                chunk.copy_from_slice(&src[..chunk.len()]);
            }
        }
    }

    pub fn stroke(&mut self, s: &Shape, w: f64, col: Rgba) {
        if let Some(mask) = self.stroke_mask(s, w) {
            self.stamp(&mask, (0.0, 0.0), col);
        } else {
            self.fill(&outline(s, w, false), col);
        }
    }

    pub fn stroke_butt(&mut self, s: &Shape, w: f64, col: Rgba) {
        self.fill(&outline(s, w, true), col);
    }

    pub fn fill_linear(&mut self, s: &Shape, g: &Linear<'_>) {
        if g.stops.is_empty() {
            return;
        }
        let lut: [Rgba; 256] = std::array::from_fn(|i| {
            grad_at(g.stops, f64::from(u8::try_from(i).unwrap_or(0)) / 255.0)
        });
        let (x0s, y0s) = (g.from.x * self.s, g.from.y * self.s);
        let (dx, dy) = ((g.to.x - g.from.x) * self.s, (g.to.y - g.from.y) * self.s);
        let den = (dx * dx + dy * dy).max(1e-9);
        if dx == 0.0
            && let Some(r) = aligned_rect(s, self.s)
        {
            let r = r.intersect(self.img.rect);
            for y in r.y0..r.y1 {
                let t = (f64::from(y) - y0s) * dy / den;
                let color = lut[index(trunc(t * 255.0 + 0.5).clamp(0, 255))];
                self.img
                    .fill_over(PixelRect::new(r.x0, y, r.x1, y + 1), color.wide());
            }
            return;
        }
        let Some(r) = self.mask_into(s) else {
            return;
        };
        let mut layer = Image::with_buffer(r, std::mem::take(&mut self.scratch.layer));
        let t_step = dx / den;
        let start_dx = f64::from(r.x0) - x0s;
        for y in r.y0..r.y1 {
            let t0 = (start_dx * dx + (f64::from(y) - y0s) * dy) / den;
            for x in 0..r.width() {
                let i = trunc((t0 + f64::from(x) * t_step) * 255.0 + 0.5).clamp(0, 255);
                let c = lut[index(i)];
                let o = layer.offset(r.x0 + x, y);
                layer.pixels[o..o + 4].copy_from_slice(&[c.r, c.g, c.b, c.a]);
            }
        }
        self.img.draw_image(
            r,
            &layer,
            MaskView {
                rect: r,
                pixels: &self.scratch.mask,
            },
        );
        self.scratch.layer = layer.into_buffer();
    }

    pub fn glow(&mut self, c: Pt, radius: f64, tint: Tint) {
        let s = self.s;
        let r = PixelRect::from_corners(
            trunc((c.x - radius) * s),
            trunc((c.y - radius) * s),
            trunc((c.x + radius) * s) + 1,
            trunc((c.y + radius) * s) + 1,
        )
        .intersect(self.img.rect);
        if r.is_empty() {
            return;
        }
        self.scratch.radial(r, (c, s), |dist_squared, _| {
            if dist_squared >= radius * radius {
                return 0;
            }
            let t = 1.0 - dist_squared.sqrt() / radius;
            alpha_byte(tint.alpha * t * t * (3.0 - 2.0 * t))
        });
        self.img.draw_uniform(
            r,
            hex(tint.v).wide(),
            MaskView {
                rect: r,
                pixels: &self.scratch.mask,
            },
        );
    }

    pub fn shadow(&mut self, s: &Shape, offset: (f64, f64), col: Rgba) {
        self.fill(&xf(s, mv(offset.0, offset.1)), col);
    }

    pub fn clip(&mut self, s: &Shape, opacity: f64, paint: impl FnOnce(&mut Self)) {
        let Some(r) = self.mask_into(s) else {
            return;
        };
        let mut mask_pix = std::mem::take(&mut self.scratch.mask);
        let mut layer = Canvas {
            img: Image::with_buffer(r, std::mem::take(&mut self.scratch.layer)),
            s: self.s,
            f: self.f,
            w: self.w,
            h: self.h,
            scratch: Scratch::default(),
        };
        paint(&mut layer);
        if opacity < 1.0 {
            for v in &mut mask_pix {
                *v = byte(f64::from(*v) * opacity);
            }
        }
        self.img.draw_image(
            r,
            &layer.img,
            MaskView {
                rect: r,
                pixels: &mask_pix,
            },
        );
        self.scratch.layer = layer.img.into_buffer();
        if layer.scratch.mask.capacity() > mask_pix.capacity() {
            self.scratch.mask = layer.scratch.mask;
        } else {
            self.scratch.mask = mask_pix;
        }
    }

    pub fn photo(&mut self, src: &Photo, clip: &Shape, frame: (Rect, f64)) {
        let (b, angle) = frame;
        let img = src.image();
        let (sw, sh) = (f64::from(img.rect.width()), f64::from(img.rect.height()));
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
        self.photo_affine(img, clip, &aff);
    }

    pub fn photo_affine(&mut self, img: &Image, clip: &Shape, aff: &Aff3) {
        if let Some(r) = self.mask_into(clip) {
            let layer = render_photo_layer(img, r, aff, std::mem::take(&mut self.scratch.layer));
            self.img.draw_image(
                r,
                &layer,
                MaskView {
                    rect: r,
                    pixels: &self.scratch.mask,
                },
            );
            self.scratch.layer = layer.into_buffer();
        }
    }

    pub fn vignette(&mut self, clip: &Shape, v: Vignette) {
        let Some(r) = self.mask_into(clip) else {
            return;
        };
        self.scratch
            .radial(r, (v.center, self.s), |dist_squared, mask| {
                if mask == 0 {
                    return 0;
                }
                let t = ((dist_squared.sqrt() - v.r0) / (v.r1 - v.r0)).min(1.0);
                if t <= 0.0 {
                    0
                } else {
                    alpha_byte(v.tint.alpha * t * t * (3.0 - 2.0 * t) * f64::from(mask) / 255.0)
                }
            });
        self.img.draw_uniform(
            r,
            hex(v.tint.v).wide(),
            MaskView {
                rect: r,
                pixels: &self.scratch.mask,
            },
        );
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
}
