use image_webp::WebPEncoder;
use libjpeg_turbo_rs::{PixelFormat, Subsampling, compress};

pub fn sample(width: u32, height: u32) -> Vec<u8> {
    (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            let r = u8::try_from(x * 255 / width.max(2)).expect("red");
            let g = u8::try_from(y * 255 / height.max(2)).expect("green");
            [r, g, 128, u8::try_from(64 + (x + y) % 128).expect("alpha")]
        })
        .collect()
}

pub fn opaque(rgba: &[u8]) -> Vec<u8> {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect()
}

pub fn jpeg_bytes(width: u16, height: u16) -> Vec<u8> {
    let rgb = opaque(&sample(u32::from(width), u32::from(height)));
    compress(
        &rgb,
        usize::from(width),
        usize::from(height),
        PixelFormat::Rgb,
        95,
        Subsampling::S444,
    )
    .expect("encode jpeg")
}

pub fn png_bytes(width: u32, height: u32, data: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    if let Some(data) = data {
        writer.write_image_data(data).expect("png data");
    }
    drop(writer);
    out
}

pub fn webp_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    WebPEncoder::new(&mut out)
        .encode(
            &sample(width, height),
            width,
            height,
            image_webp::ColorType::Rgba8,
        )
        .expect("encode webp");
    out
}
