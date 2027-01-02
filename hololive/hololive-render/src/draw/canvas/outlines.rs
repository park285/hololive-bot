use std::sync::Arc;

use super::super::outline_cache::{Masks, OutlineKey};

use super::{AlphaMask, Canvas, MaskView, Rgba, Shape, fill_coverage, index, outline, trunc};

const MAX_STROKE_AREA: usize = 300 << 10;
const MIN_STROKE_POINTS: usize = 80;

impl Canvas<'_> {
    pub fn text_outline(&self, shape: &Shape, width: f64) -> Arc<AlphaMask> {
        self.cached_outline(shape, width, &self.f.outlines().titles)
    }

    pub(super) fn stroke_mask(&self, shape: &Shape, width: f64) -> Option<Arc<AlphaMask>> {
        let points = shape.subs.iter().map(|path| path.pts.len()).sum::<usize>();
        if points < MIN_STROKE_POINTS {
            return None;
        }
        let r = self.device_bounds(shape, width / 2.0);
        if r.is_empty()
            || r.intersect(self.img.rect) != r
            || index(r.width()) * index(r.height()) > MAX_STROKE_AREA
        {
            return None;
        }
        Some(self.cached_outline(shape, width, &self.f.outlines().strokes))
    }

    fn cached_outline(&self, shape: &Shape, width: f64, masks: &Masks) -> Arc<AlphaMask> {
        let (key, bytes) = OutlineKey::capture(shape, self.s, width);
        masks.get_or_insert_weighted(
            key,
            |alpha| bytes + alpha.pixels.capacity(),
            || {
                let border = outline(shape, width, false);
                let rect = self.device_bounds(&border, 0.0);
                let mut pixels = Vec::new();
                if !rect.is_empty() {
                    fill_coverage(self.s, &border, rect, &mut pixels);
                }
                Arc::new(AlphaMask { rect, pixels })
            },
        )
    }

    pub fn stamp(&mut self, alpha: &AlphaMask, offset: (f64, f64), col: Rgba) {
        let rect = alpha
            .rect
            .offset_by(trunc(offset.0 * self.s), trunc(offset.1 * self.s));
        let mask = MaskView {
            rect,
            pixels: &alpha.pixels,
        };
        self.img
            .draw_uniform(rect.intersect(self.img.rect), col, mask);
    }
}
