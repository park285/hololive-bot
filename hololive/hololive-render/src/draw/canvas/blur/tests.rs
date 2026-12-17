use super::super::tests::Lcg;
use super::{Blur, MAX_NARROW_RADIUS, narrow_average};

fn average(pix: &[u8], w: usize, rad: usize, vertical: bool) -> Vec<u8> {
    let h = pix.len() / w;
    let diameter = 2 * rad + 1;
    (0..pix.len())
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let sum: usize = (0..diameter)
                .map(|k| {
                    let at = if vertical {
                        (y + k).saturating_sub(rad).min(h - 1) * w + x
                    } else {
                        y * w + (x + k).saturating_sub(rad).min(w - 1)
                    };
                    usize::from(pix[at])
                })
                .sum();
            u8::try_from(sum / diameter).expect("average fits in one byte")
        })
        .collect()
}

fn check_mask(blur: &mut Blur, pixels: &mut [u8], width: usize, radius: usize) {
    let mut expected = pixels.to_vec();
    for vertical in [false, false, false, true, true, true] {
        expected = average(&expected, width, radius, vertical);
    }
    blur.apply(pixels, width, radius);
    let height = pixels.len() / width;
    assert_eq!(
        pixels,
        expected.as_slice(),
        "{width}x{height} radius {radius}"
    );
}

#[test]
fn narrow_averages_match_division_for_every_mask_sum() {
    for radius in 1..=MAX_NARROW_RADIUS {
        let div = u16::try_from(2 * radius + 1).expect("narrow divisor");
        let average = narrow_average(radius);
        for sum in 0..=255 * div {
            assert_eq!(u16::from(average(sum)), sum / div, "{sum} / {div}");
        }
    }
}

#[test]
fn repeated_columns_and_rows_preserve_the_full_six_pass_blur() {
    let mut blur = Blur::default();
    for (width, height, radius, xs, ys) in [
        (23, 7, 2, 3..16, 0..0),
        (23, 7, 2, 3..17, 0..0),
        (97, 31, 4, 5..77, 0..0),
        (83, 54, 3, 0..83, 11..49),
        (79, 64, 4, 15..74, 3..51),
        (63, 40, 3, 6..63, 0..40),
        (49, 1, 2, 0..49, 0..0),
    ] {
        let mut pixels: Vec<_> = (0..width * height)
            .map(|i| {
                let (x, y) = (i % width, i / width);
                let x = if xs.contains(&x) { xs.start } else { x };
                let y = if ys.contains(&y) { ys.start } else { y };
                (x * 19_usize + y * 47).to_le_bytes()[0]
            })
            .collect();
        check_mask(&mut blur, &mut pixels, width, radius);
    }
}

#[test]
fn division_paths_handle_radii_wider_than_the_mask() {
    let mut blur = Blur::default();
    for radius in [0, MAX_NARROW_RADIUS, MAX_NARROW_RADIUS + 1, 128, 2100] {
        let mut pixels: Vec<_> = (0..36_u8).map(|i| i.wrapping_mul(37)).collect();
        check_mask(&mut blur, &mut pixels, 6, radius);
    }
}

#[test]
fn repeated_rows_preserve_the_full_six_pass_blur() {
    let mut blur = Blur::default();
    for (w, h, r, top, bottom) in [
        (31, 97, 4, 5, 77),
        (7, 16, 2, 2, 15),
        (13, 15, 2, 1, 15),
        (9, 19, 3, 0, 19),
        (3, 23, 1, 0, 13),
        (1, 1, 3, 0, 1),
        (15, 11, 2, 0, 0),
    ] {
        let mut pixels: Vec<_> = (0..w * h)
            .map(|i| {
                let y = if (top..bottom).contains(&(i / w)) {
                    top
                } else {
                    i / w
                };
                (i % w * 19_usize + y * 47).to_le_bytes()[0]
            })
            .collect();
        check_mask(&mut blur, &mut pixels, w, r);
    }
}

#[test]
fn random_masks_match_the_reference_six_pass_blur() {
    let mut rng = Lcg(0xb1_u64 << 7);
    let mut blur = Blur::default();
    for i in 0..400 {
        let (w, h) = (1 + rng.below(70), 1 + rng.below(70));
        let r = [1, 2, 3, 5, 9, 17][i % 6];
        let sparse = i % 3 == 0;
        let mut pixels: Vec<u8> = (0..w * h)
            .map(|_| {
                if sparse && rng.next() < 0.8 {
                    0
                } else {
                    u8::try_from(rng.below(256)).expect("byte")
                }
            })
            .collect();
        if i % 4 == 0 && h > 8 {
            let row = pixels[w * 2..w * 3].to_vec();
            for y in 2..h - 2 {
                pixels[y * w..(y + 1) * w].copy_from_slice(&row);
            }
        }
        check_mask(&mut blur, &mut pixels, w, r);
    }
}

#[test]
fn boundary_radii_match_the_reference_six_pass_blur() {
    let mut rng = Lcg(0x5eed_u64 << 9);
    let mut blur = Blur::default();
    for radius in [
        0,
        1,
        2,
        23,
        24,
        25,
        MAX_NARROW_RADIUS - 1,
        MAX_NARROW_RADIUS,
        MAX_NARROW_RADIUS + 1,
        128,
    ] {
        let run = 6 * radius;
        for (width, height) in [
            (1, 1),
            (2, 3),
            (radius.max(1), 3),
            (2 * radius + 1, 2),
            (2 * radius + 2, 3),
            (run + 1, 2),
            (run + 2, 2),
        ] {
            let mut random: Vec<u8> = (0..width * height)
                .map(|_| u8::try_from(rng.below(256)).expect("byte"))
                .collect();
            check_mask(&mut blur, &mut random, width, radius);
            let mut saturated = vec![u8::MAX; width * height];
            check_mask(&mut blur, &mut saturated, width, radius);
            let mut edged: Vec<u8> = (0..width * height)
                .map(|i| if i % width == 0 { 0 } else { u8::MAX })
                .collect();
            check_mask(&mut blur, &mut edged, width, radius);
        }
    }
}
