use std::sync::Arc;

use super::{Glyph, Label, LabelKey, Seg, Txt, center};
use crate::draw::canvas::Canvas;
use crate::draw::color::Rgba;
use crate::draw::geom::{Affine, Pt, Shape, pt, xf};
use crate::draw::image::AlphaMask;

fn append_glyph(out: &mut Shape, g: &Glyph, origin: Pt, size: f64) {
    let px = |p: Pt| pt(origin.x + p.x * size, origin.y + p.y * size);
    for seg in &g.segs {
        match *seg {
            Seg::Move(p) => {
                if !out.subs.is_empty() {
                    out.close();
                }
                let q = px(p);
                out.move_to(q.x, q.y);
            }
            Seg::Line(p) => {
                let q = px(p);
                out.line_to(q.x, q.y);
            }
            Seg::Quad(c, e) => out.quad_to(px(c), px(e)),
            Seg::Cube(c1, c2, e) => out.cube_to(px(c1), px(c2), px(e)),
        }
    }
}

impl Canvas<'_> {
    pub fn text_shape(&self, l: Label<'_>) -> Shape {
        let f = self.f;
        let mut x = l.left_x(f);
        let mut out = Shape::default();
        for c in l.s.chars() {
            let g = f.glyph(l.t.face, c);
            append_glyph(&mut out, &g, pt(x, l.y), l.t.size);
            x += g.adv * l.t.size + l.t.track;
        }
        if !out.subs.is_empty() {
            out.close();
        }
        out
    }

    pub fn text(&mut self, l: Label<'_>, col: Rgba) {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(drawn) = &mut self.drawn_text {
            let width = self.f.width(l.t, l.s);
            let left = l.left_x(self.f);
            drawn.push(crate::draw::canvas::DrawnText {
                value: l.s.to_owned(),
                left,
                right: left + width,
                y: l.y,
            });
        }
        let key = LabelKey {
            face: l.t.face,
            fallback: self.f.fallback,
            value: l.s.into(),
            align: l.al,
            position: [l.x.to_bits(), l.y.to_bits()],
            size: l.t.size.to_bits(),
            tracking: l.t.track.to_bits(),
            scale: self.s.to_bits(),
            clip: self.img.rect,
        };
        let alpha = self.f.set.labels.get_or_insert_weighted(
            key,
            |a| size_of::<LabelKey>() + l.s.len() + size_of::<AlphaMask>() + a.pixels.capacity(),
            || Arc::new(self.text_mask(&self.text_shape(l))),
        );
        self.stamp(&alpha, (0.0, 0.0), col);
    }

    pub fn transformed_text(&mut self, l: Label<'_>, transform: Affine, col: Rgba) {
        let shape = xf(&self.text_shape(l), transform);
        let alpha = self.text_mask(&shape);
        self.stamp(&alpha, (0.0, 0.0), col);
    }

    pub fn text_mid(&mut self, l: Label<'_>, col: Rgba) {
        let y = l.y + self.f.mid(l.t);
        self.text(Label { y, ..l }, col);
    }

    pub fn text_mid_shape(&self, t: Txt, s: &str) -> Shape {
        self.text_shape(center(t, s, 0.0, self.f.mid(t)))
    }
}
