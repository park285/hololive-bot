use std::hint::black_box;
use std::time::Instant;

use hololive_render::Photo;
use hololive_render::decode::{Format, decode};

#[path = "../src/decode/tests/fixtures.rs"]
mod fixtures;

const SIDE: u16 = 1024;
const SAMPLES: usize = 15;

fn load(bytes: &[u8], format: Format) -> Photo {
    let rgba = decode(bytes, format).expect("decode photo");
    Photo::try_from(rgba).expect("convert photo")
}

fn measure(name: &str, format: Format, bytes: &[u8]) {
    let start = Instant::now();
    let first = black_box(load(bytes, format));
    let first_us = start.elapsed().as_micros();
    let rgba = decode(bytes, format).expect("reference pixels");
    assert_eq!((rgba.width, rgba.height), (SIDE, SIDE));
    let expected = Photo::from_rgba8(SIDE, SIDE, &rgba.pixels).expect("reference photo");
    assert!(first == expected, "photo mismatch for {name}");
    drop((first, expected, rgba));

    let mut samples = [0; SAMPLES];
    for elapsed in &mut samples {
        let start = Instant::now();
        let photo = black_box(load(black_box(bytes), format));
        *elapsed = start.elapsed().as_micros();
        drop(photo);
    }
    samples.sort_unstable();
    println!(
        "{name},{SIDE},{SIDE},{},{first_us},{}",
        bytes.len(),
        samples[SAMPLES / 2]
    );
}

fn main() {
    let side = u32::from(SIDE);
    println!("format,width,height,encoded_bytes,first_us,median_us");
    measure("jpeg", Format::Jpeg, &fixtures::jpeg_bytes(SIDE, SIDE));
    let png = fixtures::png_bytes(side, side, Some(&fixtures::sample(side, side)));
    measure("png", Format::Png, &png);
    measure("webp", Format::Webp, &fixtures::webp_bytes(side, side));
}
