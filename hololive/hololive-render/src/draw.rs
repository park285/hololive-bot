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

mod blend;
pub mod canvas;
pub mod color;
pub mod geom;
pub mod image;
pub mod num;
mod outline_cache;
pub mod resample;
pub mod text;
pub mod unicode;

use png::{BitDepth, ColorType, Compression, Encoder, EncodingError};

use self::image::Image;

pub const MAX_CONCURRENT_RENDERS: usize = 2;

pub fn encode_png(img: &Image) -> Result<Vec<u8>, EncodingError> {
    let mut out = Vec::with_capacity(768 << 10);
    let mut enc = Encoder::new(
        &mut out,
        u32::try_from(img.width()).expect("image width fits PNG"),
        u32::try_from(img.height()).expect("image height fits PNG"),
    );
    enc.set_color(ColorType::Rgba);
    enc.set_depth(BitDepth::Eight);
    enc.set_compression(Compression::Fast);
    enc.set_filter(png::Filter::Paeth);
    let mut writer = enc.write_header()?;
    writer.write_image_data(&img.pixels)?;
    writer.finish()?;
    Ok(out)
}
