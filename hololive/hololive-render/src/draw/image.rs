use super::blend::{draw_image_row, draw_uniform_row, fill_row};
use super::color::Rgba;
use super::num::{index, int};

mod backdrop;
pub use backdrop::Backdrop;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PixelRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl PixelRect {
    pub const fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self { x0, y0, x1, y1 }
    }

    pub const fn from_corners(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        let (x0, x1) = if x0 > x1 { (x1, x0) } else { (x0, x1) };
        let (y0, y1) = if y0 > y1 { (y1, y0) } else { (y0, y1) };
        Self { x0, y0, x1, y1 }
    }

    pub const fn width(self) -> i32 {
        self.x1 - self.x0
    }

    pub const fn height(self) -> i32 {
        self.y1 - self.y0
    }

    pub const fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    pub fn intersect(self, o: Self) -> Self {
        let r = Self::new(
            self.x0.max(o.x0),
            self.y0.max(o.y0),
            self.x1.min(o.x1),
            self.y1.min(o.y1),
        );
        if r.is_empty() { Self::default() } else { r }
    }

    pub const fn contains(self, x: i32, y: i32) -> bool {
        self.x0 <= x && x < self.x1 && self.y0 <= y && y < self.y1
    }

    pub const fn offset_by(self, dx: i32, dy: i32) -> Self {
        Self::new(self.x0 + dx, self.y0 + dy, self.x1 + dx, self.y1 + dy)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Image {
    pub rect: PixelRect,
    pub pixels: Vec<u8>,
}

impl Image {
    pub fn new(rect: PixelRect) -> Self {
        if rect.is_empty() {
            return Self {
                rect,
                pixels: Vec::new(),
            };
        }
        let len = buffer_len(rect);
        Self {
            rect,
            pixels: vec![0; len],
        }
    }

    pub fn with_buffer(rect: PixelRect, mut pixels: Vec<u8>) -> Self {
        if rect.is_empty() {
            pixels.clear();
            return Self { rect, pixels };
        }
        let len = buffer_len(rect);
        pixels.resize(len, 0);
        pixels.fill(0);
        Self { rect, pixels }
    }

    pub fn into_buffer(self) -> Vec<u8> {
        self.pixels
    }

    pub fn sized(w: usize, h: usize) -> Self {
        Self::new(PixelRect::new(0, 0, int(w), int(h)))
    }

    pub const fn stride(&self) -> usize {
        index(self.rect.width()) * 4
    }

    pub const fn offset(&self, x: i32, y: i32) -> usize {
        index(y - self.rect.y0) * self.stride() + index(x - self.rect.x0) * 4
    }

    pub const fn width(&self) -> usize {
        index(self.rect.width())
    }

    pub const fn height(&self) -> usize {
        index(self.rect.height())
    }
}

fn buffer_len(rect: PixelRect) -> usize {
    rect.x1
        .checked_sub(rect.x0)
        .and_then(|w| usize::try_from(w).ok())
        .and_then(|w| {
            rect.y1
                .checked_sub(rect.y0)
                .and_then(|h| usize::try_from(h).ok())
                .and_then(|h| w.checked_mul(h))
        })
        .and_then(|px| px.checked_mul(4))
        .expect("image dimensions overflow buffer length")
}

#[derive(Clone, Debug, Default)]
pub struct AlphaMask {
    pub rect: PixelRect,
    pub pixels: Vec<u8>,
}

#[derive(Clone, Copy)]
pub struct MaskView<'a> {
    pub rect: PixelRect,
    pub pixels: &'a [u8],
}

impl<'a> MaskView<'a> {
    fn row_in(self, rect: PixelRect, y: i32) -> &'a [u8] {
        let start =
            index(y - self.rect.y0) * index(self.rect.width()) + index(rect.x0 - self.rect.x0);
        &self.pixels[start..start + index(rect.width())]
    }
}

impl Image {
    fn row_range(&self, rect: PixelRect, y: i32) -> std::ops::Range<usize> {
        let start = self.offset(rect.x0, y);
        start..start + index(rect.width()) * 4
    }

    pub fn row_in(&self, rect: PixelRect, y: i32) -> &[[u8; 4]] {
        self.pixels[self.row_range(rect, y)].as_chunks::<4>().0
    }

    pub fn row_in_mut(&mut self, rect: PixelRect, y: i32) -> &mut [[u8; 4]] {
        let range = self.row_range(rect, y);
        self.pixels[range].as_chunks_mut::<4>().0
    }

    pub fn draw_uniform(&mut self, rect: PixelRect, color: Rgba, mask: MaskView<'_>) {
        if rect.is_empty() {
            return;
        }
        for y in rect.y0..rect.y1 {
            draw_uniform_row(self.row_in_mut(rect, y), mask.row_in(rect, y), color);
        }
    }

    pub fn draw_image(&mut self, rect: PixelRect, src: &Self, mask: MaskView<'_>) {
        if rect.is_empty() {
            return;
        }
        for y in rect.y0..rect.y1 {
            draw_image_row(
                self.row_in_mut(rect, y),
                src.row_in(rect, y),
                mask.row_in(rect, y),
            );
        }
    }

    pub fn fill_over(&mut self, rect: PixelRect, color: Rgba) {
        let rect = rect.intersect(self.rect);
        for y in rect.y0..rect.y1 {
            fill_row(self.row_in_mut(rect, y), color.channels());
        }
    }
}
