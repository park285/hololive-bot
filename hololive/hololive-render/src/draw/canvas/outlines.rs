use std::sync::Arc;

use cache::concurrent::ConcurrentSieveCache;
use cache::sieve::Limits;

use super::{
    Alpha, AlphaRef, Canvas, Drop, IRect, Rgba, Shape, fill_coverage, index, outline, trunc,
};

const MAX_STROKE_AREA: usize = 300 << 10;
const MIN_STROKE_POINTS: usize = 80;

#[derive(PartialEq, Eq, Hash)]
struct Contour {
    closed: bool,
    points: Box<[[u64; 2]]>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct OutlineKey {
    scale: u64,
    width: u64,
    contours: Arc<[Contour]>,
}

type Masks = ConcurrentSieveCache<OutlineKey, Arc<Alpha>>;

pub(in crate::draw) struct OutlineCache {
    titles: Masks,
    strokes: Masks,
}

impl OutlineCache {
    pub(in crate::draw) fn new() -> Self {
        Self {
            titles: Masks::new(Limits::with_bytes(32, 12 << 20)),
            strokes: Masks::new(Limits::with_bytes(192, 16 << 20)),
        }
    }
}

impl Canvas<'_> {
    pub fn text_outline(&self, shape: &Shape, width: f64) -> Arc<Alpha> {
        self.cached_outline(shape, width, &self.f.outlines().titles)
    }

    pub(super) fn stroke_mask(&self, shape: &Shape, width: f64) -> Option<Arc<Alpha>> {
        let points = shape.subs.iter().map(|path| path.pts.len()).sum::<usize>();
        if points < MIN_STROKE_POINTS {
            return None;
        }
        let r = self.device_bounds(shape, width / 2.0);
        if r.empty()
            || r.intersect(self.img.rect) != r
            || index(r.dx()) * index(r.dy()) > MAX_STROKE_AREA
        {
            return None;
        }
        Some(self.cached_outline(shape, width, &self.f.outlines().strokes))
    }

    fn cached_outline(&self, shape: &Shape, width: f64, masks: &Masks) -> Arc<Alpha> {
        let contours: Arc<[_]> = shape
            .subs
            .iter()
            .map(|path| Contour {
                closed: path.closed,
                points: path
                    .pts
                    .iter()
                    .map(|p| [p.x.to_bits(), p.y.to_bits()])
                    .collect(),
            })
            .collect();
        let bytes = size_of_val(&*contours)
            + contours
                .iter()
                .map(|c| size_of_val(&*c.points))
                .sum::<usize>();
        let key = OutlineKey {
            scale: self.s.to_bits(),
            width: width.to_bits(),
            contours,
        };
        masks.get_or_insert_weighted(
            key,
            |alpha| bytes + alpha.pix.capacity(),
            || {
                let border = outline(shape, width, false);
                let rect = self.device_bounds(&border, 0.0);
                let mut pix = Vec::new();
                if !rect.empty() {
                    fill_coverage(self.s, &border, rect, &mut pix);
                }
                Arc::new(Alpha { rect, pix })
            },
        )
    }

    pub fn stamp(&mut self, alpha: &Alpha, offset: (f64, f64), col: Rgba) {
        let rect = alpha
            .rect
            .offset_by(trunc(offset.0 * self.s), trunc(offset.1 * self.s));
        let mask = AlphaRef {
            rect,
            pix: &alpha.pix,
        };
        self.img
            .draw_uniform(rect.intersect(self.img.rect), col.wide(), mask);
    }

    pub fn outline_shadow(&mut self, alpha: &Alpha, d: Drop) {
        let src = alpha
            .rect
            .offset_by(trunc(d.dx * self.s), trunc(d.dy * self.s));
        let pad = trunc(d.blur * 2.0 * self.s);
        let r = IRect::new(src.x0 - pad, src.y0 - pad, src.x1 + pad, src.y1 + pad)
            .intersect(self.img.rect);
        let visible = src.intersect(r);
        if visible.empty() {
            return;
        }
        let stride = index(r.dx());
        self.scratch.mask.clear();
        self.scratch.mask.resize(stride * index(r.dy()), 0);
        let w = index(visible.dx());
        for y in visible.y0..visible.y1 {
            let from = index(y - src.y0) * index(src.dx()) + index(visible.x0 - src.x0);
            let to = index(y - r.y0) * stride + index(visible.x0 - r.x0);
            self.scratch.mask[to..to + w].copy_from_slice(&alpha.pix[from..from + w]);
        }
        self.blur_shadow(r, d);
    }
}
