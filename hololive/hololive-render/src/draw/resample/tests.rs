use super::{Image, PixelRect, approx_bilinear, bilinear};
use crate::draw::num::int;

fn pixels(w: usize, h: usize) -> Image {
    let mut image = Image::new(PixelRect::new(7, -5, 7 + int(w), int(h) - 5));
    let mut seed = 312_427_u32;
    for px in image.pixels.as_chunks_mut::<4>().0 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let [r, g, b, a] = seed.to_be_bytes();
        *px = [r.min(a), g.min(a), b.min(a), a];
    }
    image
}

#[test]
fn doubled_bilinear_matches_the_general_filter_on_every_channel() {
    for (w, h) in [(1, 1), (1, 7), (7, 1), (2, 2), (13, 31), (105, 82)] {
        let src = pixels(w, h);
        let mut output = Image::sized(2 * w, 2 * h);
        output.pixels.fill(0xff);
        let mut expected = Image::sized(2 * w, 2 * h);
        approx_bilinear(&mut output, &src);
        bilinear::interpolate_image(&mut expected, &src);
        assert_eq!(output.pixels, expected.pixels);
    }
}

#[test]
fn translated_source_origins_preserve_the_same_photo_transform() {
    use super::{Affine, transform};
    let mut source = pixels(13, 19);
    let mut translated = Image::sized(26, 38);
    transform(
        &mut translated,
        &Affine::from_rows([2.0, 0.0, -14.0], [0.0, 2.0, 10.0]),
        &source,
    );
    source.rect = PixelRect::new(0, 0, 13, 19);
    let mut origin = Image::sized(26, 38);
    transform(
        &mut origin,
        &Affine::from_rows([2.0, 0.0, 0.0], [0.0, 2.0, 0.0]),
        &source,
    );
    assert_eq!(translated, origin);
}

#[test]
fn four_tap_photo_filter_matches_normalized_cubic_weights() {
    use super::{FilterKernel1D, convolve, interior_sample};

    let src = pixels(42, 34);
    let mut col = FilterKernel1D::new();
    let mut row = FilterKernel1D::new();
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

#[test]
fn shifted_and_rotated_photos_keep_clipped_pixels_untouched() {
    use super::{Affine, transform};

    let mut src = pixels(3, 2);
    src.rect = PixelRect::new(0, 0, 3, 2);
    for (matrix, order) in [
        (
            Affine::from_rows([1.0, 0.0, 1.0], [0.0, 1.0, 1.0]),
            [0, 1, 2, 3, 4, 5],
        ),
        (
            Affine::from_rows([0.0, -1.0, 3.0], [1.0, 0.0, 1.0]),
            [3, 0, 4, 1, 5, 2],
        ),
    ] {
        let mut dst = Image::sized(5, 5);
        dst.pixels.fill(255);
        transform(&mut dst, &matrix, &src);
        let mut expected = Image::sized(5, 5);
        expected.pixels.fill(255);
        let width = if matrix.is_positive_axis_aligned() {
            3
        } else {
            2
        };
        for (i, source) in order.into_iter().enumerate() {
            let offset = (1 + i / width) * 5 + 1 + i % width;
            expected.pixels.as_chunks_mut::<4>().0[offset] = src.pixels.as_chunks::<4>().0[source];
        }
        assert_eq!(dst, expected);
    }
}
