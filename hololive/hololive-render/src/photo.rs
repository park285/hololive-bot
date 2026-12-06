use std::fmt;

use crate::draw::image::{IRect, Image};

const MAX_PHOTO_DIMENSION: u16 = 4096;
const MAX_PHOTO_PIXELS: usize = 4096 * 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Photo {
    img: Image,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhotoSizeError {
    pub expected: usize,
    pub actual: usize,
}

impl fmt::Display for PhotoSizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "photo has {} bytes, want {}", self.actual, self.expected)
    }
}

impl std::error::Error for PhotoSizeError {}

impl Photo {
    pub fn from_rgba8(width: u16, height: u16, rgba: &[u8]) -> Result<Self, PhotoSizeError> {
        let max_bytes = MAX_PHOTO_PIXELS * 4;
        let expected = usize::from(width)
            .checked_mul(usize::from(height))
            .and_then(|px| px.checked_mul(4));
        let Some(expected) = expected.filter(|&n| {
            width <= MAX_PHOTO_DIMENSION && height <= MAX_PHOTO_DIMENSION && n <= max_bytes
        }) else {
            let cap = usize::from(width.min(MAX_PHOTO_DIMENSION))
                * usize::from(height.min(MAX_PHOTO_DIMENSION))
                * 4;
            return Err(PhotoSizeError {
                expected: cap.min(max_bytes),
                actual: rgba.len(),
            });
        };
        if rgba.len() != expected {
            return Err(PhotoSizeError {
                expected,
                actual: rgba.len(),
            });
        }
        let mut img = Image::new(IRect::new(0, 0, i32::from(width), i32::from(height)));
        for (dst, src) in img
            .pix
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(rgba.as_chunks::<4>().0)
        {
            let a = u32::from(src[3]) * 0x101;
            for k in 0..3 {
                let v = u32::from(src[k]) * 0x101 * a / 0xffff;
                dst[k] = v.to_be_bytes()[2];
            }
            dst[3] = src[3];
        }
        Ok(Self { img })
    }

    pub(crate) const fn image(&self) -> &Image {
        &self.img
    }

    pub(crate) const fn size(&self) -> (i32, i32) {
        (self.img.rect.dx(), self.img.rect.dy())
    }

    pub(crate) fn rgba16(&self, x: i32, y: i32) -> [u32; 4] {
        let o = self.img.offset(self.img.rect.x0 + x, self.img.rect.y0 + y);
        let p = &self.img.pix[o..o + 4];
        [p[0], p[1], p[2], p[3]].map(|v| u32::from(v) * 0x101)
    }

    pub(crate) const fn usable(&self) -> bool {
        !self.img.rect.empty()
    }
}
