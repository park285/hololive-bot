use crate::draw::{
    geom::Pt,
    image::{Image, MaskView, PixelRect},
    num::index,
};

#[derive(Default)]
pub(super) struct Scratch {
    pub(super) mask: Vec<u8>,
    layer: Vec<u8>,
    radial_x: Vec<f64>,
}

impl Scratch {
    pub(super) fn take_layer(&mut self, rect: PixelRect) -> Image {
        Image::with_buffer(rect, std::mem::take(&mut self.layer))
    }

    pub(super) fn composite(&mut self, dst: &mut Image, layer: Image) {
        let rect = layer.rect;
        dst.draw_image(
            rect,
            &layer,
            MaskView {
                rect,
                pixels: &self.mask,
            },
        );
        self.layer = layer.into_buffer();
    }

    pub(super) fn retain_larger_mask(&mut self, nested: Self) {
        if nested.mask.capacity() > self.mask.capacity() {
            self.mask = nested.mask;
        }
    }

    pub(super) fn radial(
        &mut self,
        rect: PixelRect,
        origin: (Pt, f64),
        alpha: impl Fn(f64, u8) -> u8,
    ) {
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
