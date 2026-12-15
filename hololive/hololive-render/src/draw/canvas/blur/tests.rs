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
