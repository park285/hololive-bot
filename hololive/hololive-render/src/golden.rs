use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;

use crate::draw::image::Image;
use crate::draw::num::float;

struct Tolerance {
    threshold: u8,
    max_fraction: f64,
    max_diff: u8,
}

const fn tolerance(k: usize) -> Tolerance {
    match k {
        1 => Tolerance {
            threshold: 32,
            max_fraction: 0.002,
            max_diff: 192,
        },
        2 => Tolerance {
            threshold: 24,
            max_fraction: 0.001,
            max_diff: 96,
        },
        _ => Tolerance {
            threshold: 16,
            max_fraction: 0.0005,
            max_diff: 48,
        },
    }
}

struct Golden {
    rgb: Vec<u8>,
    width: usize,
    height: usize,
}

fn golden(dir: &str, name: &str) -> Golden {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("{dir}/{name}.png"));
    let file = File::open(&path).unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
    let mut reader = png::Decoder::new(BufReader::new(file))
        .read_info()
        .expect("png header");
    let mut rgb = vec![0; reader.output_buffer_size().expect("png size")];
    let info = reader.next_frame(&mut rgb).expect("png frame");
    assert_eq!(info.color_type, png::ColorType::Rgb);
    rgb.truncate(info.buffer_size());
    Golden {
        rgb,
        width: usize::try_from(info.width).expect("width"),
        height: usize::try_from(info.height).expect("height"),
    }
}

fn box_sum(img: &Image, at: (usize, usize), ch: usize, k: usize) -> u32 {
    let (ox, oy) = at;
    let w = img.width();
    (oy * k..oy * k + k)
        .map(|y| {
            let row = &img.pixels[(y * w + ox * k) * 4..(y * w + ox * k + k) * 4];
            row.iter()
                .skip(ch)
                .step_by(4)
                .map(|&v| u32::from(v))
                .sum::<u32>()
        })
        .sum()
}

fn box_down(img: &Image, k: usize) -> Vec<u8> {
    let (w, h) = (img.width(), img.height());
    let n = u32::try_from(k * k).expect("box area");
    let mut out = Vec::with_capacity((w / k) * (h / k) * 3);
    for (ox, oy) in (0..h / k).flat_map(|oy| (0..w / k).map(move |ox| (ox, oy))) {
        for ch in 0..3 {
            let sum = box_sum(img, (ox, oy), ch, k);
            out.push(u8::try_from((sum + n / 2) / n).expect("average fits a byte"));
        }
    }
    out
}

pub fn compare(dir: &str, name: &str, img: &Image) {
    assert!(
        img.pixels.iter().skip(3).step_by(4).all(|&a| a == 255),
        "{name}: card must be opaque"
    );
    let g = golden(dir, name);
    let k = img.width() / g.width;
    assert_eq!(
        (g.width * k, g.height * k),
        (img.width(), img.height()),
        "{name}: golden size"
    );
    let tol = tolerance(k);
    let ours = box_down(img, k);
    let (mut over, mut worst) = (0usize, 0u8);
    for (a, b) in ours.chunks(3).zip(g.rgb.chunks(3)) {
        let d = a
            .iter()
            .zip(b)
            .map(|(x, y)| x.abs_diff(*y))
            .max()
            .unwrap_or(0);
        worst = worst.max(d);
        over += usize::from(d > tol.threshold);
    }
    let fraction = float(over) / float(ours.len() / 3);
    assert!(
        fraction <= tol.max_fraction && worst <= tol.max_diff,
        "{name} at 1/{k}: {:.4}% of pixels differ by more than {} (allowed {:.4}%), worst {worst} (allowed {})",
        fraction * 100.0,
        tol.threshold,
        tol.max_fraction * 100.0,
        tol.max_diff
    );
}

pub fn compare_text(dir: &str, name: &str, img: &Image, at: (usize, usize)) {
    let (x, y) = at;
    let g = golden(dir, name);
    assert_eq!(
        (img.width(), img.height()),
        (crate::OUTPUT_WIDTH, crate::OUTPUT_HEIGHT)
    );
    assert!(x + g.width <= img.width() && y + g.height <= img.height());
    for (dy, expected) in g.rgb.chunks_exact(g.width * 3).enumerate() {
        let start = (img.width() * (y + dy) + x) * 4;
        let row = &img.pixels[start..start + g.width * 4];
        let pixels = row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(expected.as_chunks::<3>().0);
        for (dx, (actual, want)) in pixels.enumerate() {
            assert_eq!(&actual[..3], want, "{name} at ({}, {})", x + dx, y + dy);
        }
    }
}

pub fn decode_page(data: &[u8]) -> Image {
    let mut reader = png::Decoder::new(std::io::Cursor::new(data))
        .read_info()
        .expect("PNG header");
    let mut image = Image::sized(crate::OUTPUT_WIDTH, crate::OUTPUT_HEIGHT);
    let info = reader.next_frame(&mut image.pixels).expect("PNG frame");
    assert_eq!((info.width, info.height), (2880, 3840));
    assert_eq!(info.color_type, png::ColorType::Rgba);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    assert_eq!(info.buffer_size(), image.pixels.len());
    assert!(image.pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    image
}
