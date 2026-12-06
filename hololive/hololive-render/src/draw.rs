#![expect(
    clippy::suboptimal_flops,
    reason = "raster and curve accumulation uses explicit multiplications and additions for predictable rounding"
)]
#![expect(
    clippy::many_single_char_names,
    reason = "geometry keeps conventional x, y, w, h, r, s, t coordinate names"
)]
#![expect(
    clippy::while_float,
    reason = "curve and pattern stepping accumulates float deltas across geometry loops"
)]

pub mod canvas;
pub mod color;
pub mod geom;
pub mod image;
pub mod num;
pub mod resample;
pub mod text;
pub mod unicode;

use jpeg_encoder::{ColorType, Encoder, EncodingError, SamplingFactor};

pub fn encode_jpeg(
    rgba: &[u8],
    size: (u16, u16),
    quality: u8,
    capacity: usize,
) -> Result<Vec<u8>, EncodingError> {
    let mut out = Vec::with_capacity(capacity);
    let mut enc = Encoder::new(&mut out, quality);
    enc.set_sampling_factor(SamplingFactor::F_2_2);
    enc.encode(rgba, size.0, size.1, ColorType::Rgba)?;
    Ok(out)
}
