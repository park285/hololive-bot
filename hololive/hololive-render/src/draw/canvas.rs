use tiny_skia::{FillRule, IntSize, Mask, PathBuilder, Transform};

use super::color::{Rgba, hex};
use super::geom::{Pt, Rect, Shape, circle, mv, outline, xf};
use super::image::{Alpha, AlphaRef, IRect, Image};
use super::num::{byte, ceil, floor, index, narrow, trunc};
use super::resample::{Aff3, downscale, transform};
use super::text::Fonts;
use crate::Photo;

#[derive(Default)]
struct Scratch {
    mask: Vec<u8>,
    layer: Vec<u8>,
    blur_tmp: Vec<u8>,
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
    for _ in 0..3 {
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

fn box_blur(pix: &mut [u8], tmp: &mut Vec<u8>, r: IRect, rad: usize) {
    let (w, h) = (index(r.dx()), index(r.dy()));
    if w == 0 || h == 0 {
        return;
    }
    let d = BlurDiv::new(rad);
    let len = w * h;
    if tmp.len() < len {
        tmp.resize(len, 0);
    }
    for y in 0..h {
        box_horiz_row(&mut pix[y * w..(y + 1) * w], &mut tmp[..w], d);
    }
    let mut col_sum = vec![0_u32; w];
    let dst = &mut tmp[..len];
    box_vert_step(pix, dst, &mut col_sum, d);
    box_vert_step(dst, pix, &mut col_sum, d);
    box_vert_step(pix, dst, &mut col_sum, d);
    pix[..len].copy_from_slice(dst);
}

fn fill_coverage(scale: f64, s: &Shape, r: IRect, buf: &mut Vec<u8>) {
    let (w, h) = (index(r.dx()), index(r.dy()));
    let need = w * h;
    buf.resize(need, 0);
    buf.fill(0);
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

fn render_photo_layer(img: &Image, mask_rect: IRect, aff: &Aff3, pix: Vec<u8>) -> Image {
    let mut layer = Image::with_buffer(mask_rect, pix);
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
            scratch: Scratch::default(),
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

    fn mask_into(&mut self, s: &Shape, pad: f64) -> Option<IRect> {
        let r = self.dev_rect(s, pad);
        if r.empty() {
            return None;
        }
        fill_coverage(self.s, s, r, &mut self.scratch.mask);
        Some(r)
    }

    pub fn fill(&mut self, s: &Shape, col: Rgba) {
        if let Some(r) = self.mask_into(s, 0.0) {
            self.img.draw_uniform(
                r,
                col.wide(),
                AlphaRef {
                    rect: r,
                    pix: &self.scratch.mask,
                },
            );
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
        let Some(r) = self.mask_into(s, 0.0) else {
            return;
        };
        let lut: [Rgba; 256] = std::array::from_fn(|i| {
            grad_at(g.stops, f64::from(u8::try_from(i).unwrap_or(0)) / 255.0)
        });
        let mut layer = Image::with_buffer(r, std::mem::take(&mut self.scratch.layer));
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
        self.img.draw_image(
            r,
            &layer,
            AlphaRef {
                rect: r,
                pix: &self.scratch.mask,
            },
        );
        self.scratch.layer = layer.into_buffer();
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
        let w = index(r.dx());
        let len = w * index(r.dy());
        self.scratch.mask.resize(len, 0);
        self.scratch.mask[..len].fill(0);
        for (x, y) in r.points() {
            let d = (f64::from(x) / s - c.x).hypot(f64::from(y) / s - c.y) / radius;
            if d >= 1.0 {
                continue;
            }
            let t = 1.0 - d;
            let o = index(y - r.y0) * w + index(x - r.x0);
            self.scratch.mask[o] = alpha_byte(tint.alpha * t * t * (3.0 - 2.0 * t));
        }
        self.img.draw_uniform(
            r,
            hex(tint.v).wide(),
            AlphaRef {
                rect: r,
                pix: &self.scratch.mask,
            },
        );
    }

    pub fn shadow(&mut self, s: &Shape, d: Drop) {
        let Some(r) = self.mask_into(&xf(s, mv(d.dx, d.dy)), d.blur * 2.0) else {
            return;
        };
        let rad = index(trunc(d.blur * self.s / 2.0).max(1));
        box_blur(&mut self.scratch.mask, &mut self.scratch.blur_tmp, r, rad);
        self.img.draw_uniform(
            r,
            d.col.wide(),
            AlphaRef {
                rect: r,
                pix: &self.scratch.mask,
            },
        );
    }

    pub fn clip(&mut self, s: &Shape, opacity: f64, paint: impl FnOnce(&mut Self)) {
        let Some(r) = self.mask_into(s, 0.0) else {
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
            AlphaRef {
                rect: r,
                pix: &mask_pix,
            },
        );
        self.scratch.layer = layer.img.into_buffer();
        if layer.scratch.mask.capacity() > mask_pix.capacity() {
            self.scratch.mask = layer.scratch.mask;
        } else {
            self.scratch.mask = mask_pix;
        }
    }

    pub fn prepare_photo(
        &self,
        src: &Photo,
        clip: &Shape,
        frame: (Rect, f64),
    ) -> Option<PreparedPhoto> {
        let r = self.dev_rect(clip, 0.0);
        if r.empty() {
            return None;
        }
        let mut pix = Vec::new();
        fill_coverage(self.s, clip, r, &mut pix);
        let mask = Alpha { rect: r, pix };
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
        let layer = render_photo_layer(img, mask.rect, &aff, Vec::new());
        Some(PreparedPhoto { layer, mask })
    }

    pub fn draw_prepared_photo(&mut self, prepared: &PreparedPhoto) {
        self.img
            .draw_image(prepared.mask.rect, &prepared.layer, prepared.mask.as_ref());
    }

    pub fn photo(&mut self, src: &Photo, clip: &Shape, frame: (Rect, f64)) {
        if let Some(prepared) = self.prepare_photo(src, clip, frame) {
            self.draw_prepared_photo(&prepared);
        }
    }

    pub fn photo_affine(&mut self, img: &Image, clip: &Shape, aff: &Aff3) {
        if let Some(r) = self.mask_into(clip, 0.0) {
            let layer = render_photo_layer(img, r, aff, std::mem::take(&mut self.scratch.layer));
            self.img.draw_image(
                r,
                &layer,
                AlphaRef {
                    rect: r,
                    pix: &self.scratch.mask,
                },
            );
            self.scratch.layer = layer.into_buffer();
        }
    }

    pub fn vignette(&mut self, clip: &Shape, v: Vignette) {
        let Some(r) = self.mask_into(clip, 0.0) else {
            return;
        };
        let s = self.s;
        let w = index(r.dx());
        for (x, y) in r.points() {
            let i = index(y - r.y0) * w + index(x - r.x0);
            if self.scratch.mask[i] == 0 {
                continue;
            }
            let dist = (f64::from(x) / s - v.center.x).hypot(f64::from(y) / s - v.center.y);
            let t = ((dist - v.r0) / (v.r1 - v.r0)).min(1.0);
            self.scratch.mask[i] = if t <= 0.0 {
                0
            } else {
                alpha_byte(
                    v.tint.alpha * t * t * (3.0 - 2.0 * t) * f64::from(self.scratch.mask[i])
                        / 255.0,
                )
            };
        }
        self.img.draw_uniform(
            r,
            hex(v.tint.v).wide(),
            AlphaRef {
                rect: r,
                pix: &self.scratch.mask,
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

    pub fn downscale(&self, w: usize, h: usize) -> Image {
        downscale(&self.img, w, h)
    }
}
