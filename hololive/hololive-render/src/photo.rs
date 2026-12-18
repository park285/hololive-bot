use thiserror::Error;

use crate::decode::Rgba8;
use crate::draw::color::normalize_blend;
use crate::draw::image::{Image, PixelRect};

const MAX_PHOTO_DIMENSION: u16 = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Photo {
    img: Image,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum PhotoError {
    #[error("photo dimensions {width}x{height} have no pixels")]
    Empty { width: u16, height: u16 },
    #[error("photo dimensions {width}x{height} exceed maximum {max}x{max}")]
    DimensionsTooLarge { width: u16, height: u16, max: u16 },
    #[error("photo has {actual} bytes, want {expected}")]
    InvalidSize { expected: usize, actual: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Premultiplied16 {
    pub r: u16,
    pub g: u16,
    pub b: u16,
    pub a: u16,
}

fn validate_size(width: u16, height: u16, actual: usize) -> Result<(), PhotoError> {
    if width == 0 || height == 0 {
        return Err(PhotoError::Empty { width, height });
    }
    if width > MAX_PHOTO_DIMENSION || height > MAX_PHOTO_DIMENSION {
        return Err(PhotoError::DimensionsTooLarge {
            width,
            height,
            max: MAX_PHOTO_DIMENSION,
        });
    }
    let expected = usize::from(width) * usize::from(height) * 4;
    if actual != expected {
        return Err(PhotoError::InvalidSize { expected, actual });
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
    type Error = PhotoError;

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
    pub fn from_rgba8(width: u16, height: u16, rgba: &[u8]) -> Result<Self, PhotoError> {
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

    pub const fn image(&self) -> &Image {
        &self.img
    }

    pub const fn size(&self) -> (i32, i32) {
        (self.img.rect.width(), self.img.rect.height())
    }

    pub fn premultiplied16(&self, x: i32, y: i32) -> Premultiplied16 {
        let o = self.img.offset(self.img.rect.x0 + x, self.img.rect.y0 + y);
        let wide = |channel: usize| u16::from(self.img.pixels[o + channel]) * 0x101;
        Premultiplied16 {
            r: wide(0),
            g: wide(1),
            b: wide(2),
            a: wide(3),
        }
    }
}

#[cfg(test)]
mod tests;
