mod mime;

#[cfg(test)]
mod tests;

use std::error::Error;
use std::fmt;
use std::io::Cursor;

use image_webp::WebPDecoder;
use png::Transformations;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

pub use mime::MediaTypeError;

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

    pub fn from_content_type(raw: &str) -> Result<Self, ContentTypeError> {
        let media_type = mime::media_type(raw).map_err(ContentTypeError::Malformed)?;
        let media_type = media_type.to_lowercase().trim().to_owned();
        [Self::Jpeg, Self::Png, Self::Webp]
            .into_iter()
            .find(|f| f.content_type() == media_type)
            .ok_or(ContentTypeError::NotAllowed(media_type))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ContentTypeError {
    Malformed(MediaTypeError),
    NotAllowed(String),
}

impl fmt::Display for ContentTypeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(_) => f.write_str("parse calendar photo content type"),
            Self::NotAllowed(media_type) => {
                write!(
                    f,
                    "calendar photo content type {media_type:?} is not allowed"
                )
            }
        }
    }
}

impl Error for ContentTypeError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Malformed(e) => Some(e),
            Self::NotAllowed(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rgba8 {
    pub width: u16,
    pub height: u16,
    pub pixels: Vec<u8>,
}

type Cause = Box<dyn Error + Send + Sync>;

#[derive(Debug)]
pub enum DecodeError {
    TooLarge { len: usize },
    Header(Cause),
    InvalidDimensions { width: u32, height: u32 },
    DimensionsExceed { width: u32, height: u32 },
    PixelsExceed { pixels: u64 },
    Animated,
    Pixels(Cause),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { len } => {
                write!(
                    f,
                    "calendar photo of {len} bytes exceeds {MAX_ENCODED_BYTES} bytes"
                )
            }
            Self::Header(_) => f.write_str("decode calendar photo config"),
            Self::InvalidDimensions { width, height } => {
                write!(f, "calendar photo has invalid dimensions {width}x{height}")
            }
            Self::DimensionsExceed { width, height } => write!(
                f,
                "calendar photo dimensions {width}x{height} exceed {MAX_DIMENSION}"
            ),
            Self::PixelsExceed { pixels } => {
                write!(
                    f,
                    "calendar photo pixel count {pixels} exceeds {MAX_PIXELS}"
                )
            }
            Self::Animated => f.write_str("animated calendar photo is not supported"),
            Self::Pixels(_) => f.write_str("decode calendar photo pixels"),
        }
    }
}

impl Error for DecodeError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Header(e) | Self::Pixels(e) => Some(e.as_ref()),
            _ => None,
        }
    }
}

#[derive(Debug)]
enum Malformed {
    CanvasOverflow,
    MissingHeader,
    UnexpectedLayout,
}

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::CanvasOverflow => "webp canvas pixel count overflows",
            Self::MissingHeader => "jpeg header carries no frame",
            Self::UnexpectedLayout => "decoder returned an unexpected pixel layout",
        })
    }
}

impl Error for Malformed {}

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

fn rgba(size: (u16, u16), raw: &[u8], channels: usize) -> Result<Rgba8, DecodeError> {
    let expected = usize::from(size.0) * usize::from(size.1) * channels;
    if raw.len() < expected {
        return Err(pixels(Malformed::UnexpectedLayout));
    }
    let mut out = Vec::with_capacity(usize::from(size.0) * usize::from(size.1) * 4);
    for px in raw[..expected].chunks_exact(channels) {
        out.extend_from_slice(&match *px {
            [g] => [g, g, g, 255],
            [g, a] => [g, g, g, a],
            [r, g, b] => [r, g, b, 255],
            [r, g, b, a] => [r, g, b, a],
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
    rgba(size, &raw, 4)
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
    rgba(size, &raw, frame.color_type.samples())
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
    rgba(size, &raw, if decoder.has_alpha() { 4 } else { 3 })
}
