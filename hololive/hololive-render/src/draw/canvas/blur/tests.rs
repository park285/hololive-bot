use super::super::tests::Lcg;
use super::Blur;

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
        let mut expected = pixels.clone();
        for vertical in [false, false, false, true, true, true] {
            expected = average(&expected, w, r, vertical);
        }
        blur.apply(&mut pixels, w, r);
        assert_eq!(pixels, expected, "{w}x{h} radius {r}");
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
        let mut expected = pixels.clone();
        for vertical in [false, false, false, true, true, true] {
            expected = average(&expected, w, r, vertical);
        }
        blur.apply(&mut pixels, w, r);
        assert_eq!(pixels, expected, "{w}x{h} radius {r}");
    }
    let mut wide: Vec<u8> = (0..36_u8).map(|i| i.wrapping_mul(37)).collect();
    let mut expected = wide.clone();
    for vertical in [false, false, false, true, true, true] {
        expected = average(&expected, 6, 2100, vertical);
    }
    blur.apply(&mut wide, 6, 2100);
    assert_eq!(wide, expected);
}
