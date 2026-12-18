#[cfg(test)]
mod tests;

use std::error::Error;
use std::io::Cursor;

use image_webp::WebPDecoder;
use png::Transformations;
use thiserror::Error as ThisError;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

pub const MAX_ENCODED_BYTES: usize = 2 << 20;
pub const MAX_DIMENSION: u32 = 4096;
pub const MAX_PIXELS: u64 = 8 << 20;

const WEBP_MAX_CANVAS_PIXELS: u64 = 0x7FFF_FFFF;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Jpeg,
    Png,
    Webp,
}

impl Format {
    #[must_use]
    pub const fn content_type(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Webp => "image/webp",
        }
    }

    #[must_use]
    pub fn from_media_type(media: &str) -> Option<Self> {
        [Self::Jpeg, Self::Png, Self::Webp]
            .into_iter()
            .find(|format| format.content_type().eq_ignore_ascii_case(media))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rgba8 {
    pub width: u16,
    pub height: u16,
    pub pixels: Vec<u8>,
}

type Cause = Box<dyn Error + Send + Sync>;

#[derive(Debug, ThisError)]
pub enum DecodeError {
    #[error("calendar photo of {len} bytes exceeds {MAX_ENCODED_BYTES} bytes")]
    TooLarge { len: usize },
    #[error("decode calendar photo config")]
    Header(#[source] Cause),
    #[error("calendar photo has invalid dimensions {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },
    #[error("calendar photo dimensions {width}x{height} exceed {MAX_DIMENSION}")]
    DimensionsExceed { width: u32, height: u32 },
    #[error("calendar photo pixel count {pixels} exceeds {MAX_PIXELS}")]
    PixelsExceed { pixels: u64 },
    #[error("animated calendar photo is not supported")]
    Animated,
    #[error("decode calendar photo pixels")]
    Pixels(#[source] Cause),
}

#[derive(Debug, ThisError)]
enum Malformed {
    #[error("webp canvas pixel count overflows")]
    CanvasOverflow,
    #[error("jpeg header carries no frame")]
    MissingHeader,
    #[error("decoder returned an unexpected pixel layout")]
    UnexpectedLayout,
}

fn header(e: impl Error + Send + Sync + 'static) -> DecodeError {
    DecodeError::Header(Box::new(e))
}

fn pixels(e: impl Error + Send + Sync + 'static) -> DecodeError {
    DecodeError::Pixels(Box::new(e))
}

pub fn decode(data: &[u8], format: Format) -> Result<Rgba8, DecodeError> {
    if data.len() > MAX_ENCODED_BYTES {
        return Err(DecodeError::TooLarge { len: data.len() });
    }
    match format {
        Format::Jpeg => jpeg(data),
        Format::Png => png(data),
        Format::Webp => webp(data),
    }
}

fn validate(width: u32, height: u32) -> Result<(u16, u16), DecodeError> {
    if width == 0 || height == 0 {
        return Err(DecodeError::InvalidDimensions { width, height });
    }
    let exceed = DecodeError::DimensionsExceed { width, height };
    if width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(exceed);
    }
    let pixels = u64::from(width) * u64::from(height);
    if pixels > MAX_PIXELS {
        return Err(DecodeError::PixelsExceed { pixels });
    }
    match (u16::try_from(width), u16::try_from(height)) {
        (Ok(w), Ok(h)) => Ok((w, h)),
        _ => Err(exceed),
    }
}

fn rgba(size: (u16, u16), mut raw: Vec<u8>, channels: usize) -> Result<Rgba8, DecodeError> {
    let expected = usize::from(size.0) * usize::from(size.1) * channels;
    if raw.len() < expected {
        return Err(pixels(Malformed::UnexpectedLayout));
    }
    if channels == 4 {
        raw.truncate(expected);
        return Ok(Rgba8 {
            width: size.0,
            height: size.1,
            pixels: raw,
        });
    }
    let mut out = Vec::with_capacity(usize::from(size.0) * usize::from(size.1) * 4);
    for px in raw[..expected].chunks_exact(channels) {
        out.extend_from_slice(&match *px {
            [g] => [g, g, g, 255],
            [g, a] => [g, g, g, a],
            [r, g, b] => [r, g, b, 255],
            _ => return Err(pixels(Malformed::UnexpectedLayout)),
        });
    }
    Ok(Rgba8 {
        width: size.0,
        height: size.1,
        pixels: out,
    })
}

fn jpeg(data: &[u8]) -> Result<Rgba8, DecodeError> {
    let options = DecoderOptions::default()
        .set_strict_mode(true)
        .set_max_width(usize::from(u16::MAX))
        .set_max_height(usize::from(u16::MAX))
        .jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
    decoder.decode_headers().map_err(header)?;
    let info = decoder
        .info()
        .ok_or_else(|| header(Malformed::MissingHeader))?;
    let size = validate(u32::from(info.width), u32::from(info.height))?;
    let raw = decoder.decode().map_err(pixels)?;
    rgba(size, raw, 4)
}

fn png(data: &[u8]) -> Result<Rgba8, DecodeError> {
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_ignore_text_chunk(true);
    let info = decoder.read_header_info().map_err(header)?;
    let size = validate(info.width, info.height)?;
    decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(pixels)?;
    let len = reader
        .output_buffer_size()
        .ok_or_else(|| pixels(Malformed::UnexpectedLayout))?;
    let mut raw = vec![0; len];
    let frame = reader.next_frame(&mut raw).map_err(pixels)?;
    raw.truncate(frame.buffer_size());
    rgba(size, raw, frame.color_type.samples())
}

fn webp(data: &[u8]) -> Result<Rgba8, DecodeError> {
    let mut decoder = WebPDecoder::new(Cursor::new(data)).map_err(header)?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > WEBP_MAX_CANVAS_PIXELS {
        return Err(header(Malformed::CanvasOverflow));
    }
    let size = validate(width, height)?;
    if decoder.is_animated() {
        return Err(DecodeError::Animated);
    }
    let len = decoder
        .output_buffer_size()
        .ok_or_else(|| pixels(Malformed::UnexpectedLayout))?;
    let mut raw = vec![0; len];
    decoder.read_image(&mut raw).map_err(pixels)?;
    rgba(size, raw, if decoder.has_alpha() { 4 } else { 3 })
}
