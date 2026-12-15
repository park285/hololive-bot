use super::{HalfScale, IRect, Image, approx_bilinear, bilinear, downscale, downscale_general};
use crate::draw::num::int;

fn pixels(w: usize, h: usize) -> Image {
    let mut image = Image::new(IRect::new(7, -5, 7 + int(w), int(h) - 5));
    let mut seed = 312_427_u32;
    for px in image.pix.as_chunks_mut::<4>().0 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let [r, g, b, a] = seed.to_be_bytes();
        *px = [r.min(a), g.min(a), b.min(a), a];
    }
    image
}

#[test]
fn half_scale_matches_catmull_rom_across_edges_and_reused_rows() {
    let mut scratch = HalfScale::default();
    for (w, h) in [(4, 4), (5, 8), (31, 23), (17, 29), (4, 19), (128, 73)] {
        let src = pixels(w * 2, h * 2);
        let mut output = Image::sized(w, h);
        output.pix.fill(0xff);
        downscale(&src, &mut output, &mut scratch);
        let mut expected = Image::sized(w, h);
        downscale_general(&src, &mut expected);
        for (i, (&a, &b)) in output.pix.iter().zip(&expected.pix).enumerate() {
            assert!(
                a == b || (a, b) == (128, 127),
                "{w}x{h} byte {i}: {a} vs {b}"
            );
        }
        for &[r, g, b, a] in output.pix.as_chunks::<4>().0 {
            assert!(r <= a && g <= a && b <= a);
        }
    }
}

#[test]
fn half_scale_preserves_constants_and_rounds_half_up() {
    let mut src = Image::sized(26, 30);
    let mut dst = Image::sized(13, 15);
    let mut scratch = HalfScale::default();
    for color in [[0; 4], [39, 81, 127, 137], [255; 4]] {
        src.pix.as_chunks_mut::<4>().0.fill(color);
        downscale(&src, &mut dst, &mut scratch);
        assert!(dst.pix.as_chunks::<4>().0.iter().all(|&px| px == color));
    }
    for pair in src.pix.as_chunks_mut::<8>().0 {
        pair[..4].fill(0);
    }
    downscale(&src, &mut dst, &mut scratch);
    assert_eq!(&dst.pix[dst.offset(6, 7)..][..4], &[128; 4]);
}

#[test]
fn other_ratios_and_small_images_use_the_full_filter() {
    let src = pixels(12, 6);
    for (w, h) in [(6, 3), (7, 3), (1, 1), (12, 6), (9, 8)] {
        let mut output = Image::sized(w, h);
        downscale(&src, &mut output, &mut HalfScale::default());
        let mut expected = Image::sized(w, h);
        downscale_general(&src, &mut expected);
        assert_eq!(output, expected);
    }
}

#[test]
fn doubled_bilinear_matches_the_general_filter_on_every_channel() {
    for (w, h) in [(1, 1), (1, 7), (7, 1), (2, 2), (13, 31), (105, 82)] {
        let src = pixels(w, h);
        let mut output = Image::sized(2 * w, 2 * h);
        output.pix.fill(0xff);
        let mut expected = Image::sized(2 * w, 2 * h);
        approx_bilinear(&mut output, &src);
        bilinear::interpolate_image(&mut expected, &src);
        assert_eq!(output.pix, expected.pix);
    }
}

#[test]
fn translated_source_origins_preserve_the_same_photo_transform() {
    use super::{Aff3, transform};
    let mut source = pixels(13, 19);
    let mut translated = Image::sized(26, 38);
    transform(
        &mut translated,
        &Aff3([2.0, 0.0, -14.0, 0.0, 2.0, 10.0]),
        &source,
    );
    source.rect = IRect::new(0, 0, 13, 19);
    let mut origin = Image::sized(26, 38);
    transform(&mut origin, &Aff3([2.0, 0.0, 0.0, 0.0, 2.0, 0.0]), &source);
    assert_eq!(translated, origin);
}

#[test]
fn four_tap_photo_filter_matches_normalized_cubic_weights() {
    use super::{Kernel1, convolve, interior_sample};

    let src = pixels(42, 34);
    let mut col = Kernel1::new();
    let mut row = Kernel1::new();
    for i in 0..=128 {
        let (x, y) = (9.0 + f64::from(i) / 7.0, -3.0 + f64::from(i) / 12.0);
        col.fill(x, 0.7, (src.rect.x0, src.rect.x1));
        row.fill(y, 0.8, (src.rect.y0, src.rect.y1));
        let expected = convolve(&src, (col.lo, row.lo), &col.weights, &row.weights);
        let actual = interior_sample(&src, x, y).expect("interior");
        assert_eq!(actual.map(f64::to_bits), expected.map(f64::to_bits));
    }
    assert!(interior_sample(&src, 7.0, -5.0).is_none());
}
