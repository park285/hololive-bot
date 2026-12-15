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

use libjpeg_turbo_rs::{JpegError, PixelFormat, Subsampling, compress};

use self::image::Image;

pub const MAX_CONCURRENT_RENDERS: usize = 2;

pub fn encode_jpeg(img: &Image, quality: u8) -> Result<Vec<u8>, JpegError> {
    compress(
        &img.pix,
        img.width(),
        img.height(),
        PixelFormat::Rgba,
        quality,
        Subsampling::S420,
    )
}
