use thiserror::Error;

use crate::decode::Rgba8;
use crate::draw::color::normalize_blend;
use crate::draw::image::{Image, PixelRect};

const MAX_PHOTO_DIMENSION: u16 = 4096;
const MAX_PHOTO_PIXELS: usize = 4096 * 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Photo {
    img: Image,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("photo has {actual} bytes, want {expected}")]
pub struct PhotoSizeError {
    pub expected: usize,
    pub actual: usize,
}

fn validate_size(width: u16, height: u16, actual: usize) -> Result<(), PhotoSizeError> {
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
            actual,
        });
    };
    if actual != expected {
        return Err(PhotoSizeError { expected, actual });
    }
    Ok(())
}

fn premultiply(pixel: &mut [u8; 4]) {
    let alpha = u16::from(pixel[3]);
    for channel in &mut pixel[..3] {
        *channel = normalize_blend(u16::from(*channel) * alpha);
    }
}

impl TryFrom<Rgba8> for Photo {
    type Error = PhotoSizeError;

    fn try_from(input: Rgba8) -> Result<Self, Self::Error> {
        let Rgba8 {
            width,
            height,
            pixels,
        } = input;
        validate_size(width, height, pixels.len())?;
        Ok(Self::from_validated(width, height, pixels))
    }
}

impl Photo {
    pub fn from_rgba8(width: u16, height: u16, rgba: &[u8]) -> Result<Self, PhotoSizeError> {
        validate_size(width, height, rgba.len())?;
        Ok(Self::from_validated(width, height, rgba.to_vec()))
    }

    fn from_validated(width: u16, height: u16, mut pixels: Vec<u8>) -> Self {
        for pixel in pixels.as_chunks_mut::<4>().0 {
            premultiply(pixel);
        }
        let rect = PixelRect::new(0, 0, i32::from(width), i32::from(height));
        Self {
            img: Image { rect, pixels },
        }
    }

    pub(crate) const fn image(&self) -> &Image {
        &self.img
    }

    pub(crate) const fn size(&self) -> (i32, i32) {
        (self.img.rect.width(), self.img.rect.height())
    }

    pub(crate) fn rgba16(&self, x: i32, y: i32) -> [u32; 4] {
        let o = self.img.offset(self.img.rect.x0 + x, self.img.rect.y0 + y);
        let p = &self.img.pixels[o..o + 4];
        [p[0], p[1], p[2], p[3]].map(|v| u32::from(v) * 0x101)
    }

    pub(crate) const fn usable(&self) -> bool {
        !self.img.rect.is_empty()
    }
}

#[cfg(test)]
mod tests;
