use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;

use super::{cases, renderer};
use crate::schedulecard::image::Image;
use crate::schedulecard::num::float;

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

fn golden(name: &str) -> Golden {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(format!("src/schedulecard/tests/golden/{name}.png"));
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
            let row = &img.pix[(y * w + ox * k) * 4..(y * w + ox * k + k) * 4];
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

fn compare(name: &str, img: &Image) {
    assert!(
        img.pix.iter().skip(3).step_by(4).all(|&a| a == 255),
        "{name}: card must be opaque"
    );
    let g = golden(name);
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

fn classic(name: &str) {
    let case = cases::find(name);
    let img = renderer()
        .paint_classic(&cases::card(&case), case.format)
        .expect("paint");
    compare(name, &img);
}

macro_rules! classic_goldens {
    ($($test:ident => $name:literal),* $(,)?) => {
        $(
            #[test]
            fn $test() {
                classic($name);
            }
        )*
    };
}

classic_goldens! {
    fallback_16x9 => "fallback-16x9",
    fallback_4x3 => "fallback-4x3",
    fallback_3x4 => "fallback-3x4",
    tsuzuri_16x9 => "tsuzuri-16x9",
    tsuzuri_4x3 => "tsuzuri-4x3",
    tsuzuri_3x4 => "tsuzuri-3x4",
    kyoko_16x9 => "kyoko-16x9",
    kyoko_4x3 => "kyoko-4x3",
    kyoko_3x4 => "kyoko-3x4",
    sopia_4x3 => "sopia-4x3",
    sopia_3x4 => "sopia-3x4",
    mela_16x9 => "mela-16x9",
    mela_4x3 => "mela-4x3",
    mela_3x4 => "mela-3x4",
    tsuzuri_postage_diary => "tsuzuri-postage-diary",
    tsuzuri_airmail_envelope => "tsuzuri-airmail-envelope",
    tsuzuri_royal_post_uniform => "tsuzuri-royal-post-uniform",
    kyoko_polished_light => "kyoko-polished-light",
    kyoko_polished_dark => "kyoko-polished-dark",
    sopia_pastel_orbit => "sopia-pastel-orbit",
    sopia_deep_space_hud => "sopia-deep-space-hud",
    sopia_cyber_science_pop => "sopia-cyber-science-pop",
    mela_aqua_matsuri => "mela-aqua-matsuri",
    mela_hikeshi_night => "mela-hikeshi-night",
    mela_dual_tone_shrine => "mela-dual-tone-shrine",
    empty_fallback_16x9 => "empty-fallback-16x9",
    empty_mela_hikeshi => "empty-mela-hikeshi",
    overflow_kyoko_4x3 => "overflow-kyoko-4x3",
    overflow_tsuzuri_airmail => "overflow-tsuzuri-airmail",
    overflow_sopia_16x9 => "overflow-sopia-16x9",
    overflow_mela_3x4 => "overflow-mela-3x4",
}

#[test]
fn orbit_busy_pages() {
    let case = cases::find("orbit-busy");
    let pages = renderer()
        .paint_orbit(&cases::card(&case), case.format)
        .expect("paint");
    assert_eq!(pages.len(), 2);
    for (i, page) in pages.iter().enumerate() {
        compare(&format!("orbit-busy-p{}", i + 1), page);
    }
}
