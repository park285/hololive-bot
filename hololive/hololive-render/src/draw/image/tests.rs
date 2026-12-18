use super::{Image, MaskView, PixelRect};
use crate::draw::color::{Rgba, hex, normalize_blend, rgba};

fn expected(dst: [u8; 4], color: Rgba, coverage: u8) -> [u8; 4] {
    let src = color.channels().map(|c| u32::from(c) * 257);
    let ma = u64::from(coverage) * 257;
    let remaining = 65535 - u64::from(src[3]) * ma / 65535;
    std::array::from_fn(|k| {
        let mixed = u64::from(dst[k]) * 257 * remaining + u64::from(src[k]) * ma;
        u8::try_from((mixed / 65535) >> 8).expect("premultiplied channels fit")
    })
}

#[test]
fn mask_blocks_and_tails_preserve_wide_alpha_compositing() {
    let rect = PixelRect::new(11, -3, 11 + 291, -2);
    let coverages: Vec<_> = [0; 16]
        .into_iter()
        .chain([255; 16])
        .chain(0..=255)
        .chain([255, 130, 0])
        .collect();
    let mask = MaskView {
        rect,
        pixels: &coverages,
    };
    let background = [17, 127, 209, 218];
    for color in [hex(0x0038_A5E1), rgba(0x0038_A5E1, 0.37), rgba(0, 0.0)] {
        let mut dst = Image::new(rect);
        dst.pixels.as_chunks_mut::<4>().0.fill(background);
        let mut other = dst.clone();
        let mut source = Image::new(rect);
        source
            .pixels
            .as_chunks_mut::<4>()
            .0
            .fill([color.r, color.g, color.b, color.a]);
        dst.draw_uniform(rect, color, mask);
        other.draw_image(rect, &source, mask);
        assert_eq!(dst, other);
        for (&pixel, &coverage) in dst.pixels.as_chunks::<4>().0.iter().zip(&coverages) {
            assert_eq!(pixel, expected(background, color, coverage));
        }
    }
}

#[test]
fn backdrop_keeps_long_runs_and_row_boundaries_exact() {
    let mut source = Image::sized(513, 257);
    let head = source.offset(0, 1);
    source.pixels[head..head + 4].copy_from_slice(&[10, 25, 33, 50]);
    source.pixels[head + 4..].fill(255);
    let mut restored = Image::sized(source.width(), source.height());
    restored.pixels.fill(17);
    super::Backdrop::capture(&source).paint(&mut restored);
    assert_eq!(source, restored);
}

#[test]
fn integer_blend_matches_the_wide_division_for_every_possible_sum() {
    for sum in 0_u16..=255 * 255 {
        let expected = (u32::from(sum) * 257 / 255).to_be_bytes()[2];
        assert_eq!(normalize_blend(sum), expected, "sum {sum}");
    }
}

#[test]
fn flat_masks_keep_all_alpha_levels_and_tail_pixels_in_sync() {
    let rect = PixelRect::new(-3, 1, 256, 2);
    let mut dst = Image::new(rect);
    let mask = MaskView {
        rect,
        pixels: &[255; 259],
    };
    for alpha in 0..=255_u8 {
        let color = rgba(0x00F8_8013, f64::from(alpha) / 255.0);
        for (i, p) in dst.pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *p = [i.to_le_bytes()[0], 73, 99, 255];
        }
        let mut filled = dst.clone();
        dst.draw_uniform(rect, color, mask);
        filled.fill_over(rect, color);
        assert_eq!(dst, filled);
        for (i, p) in dst.pixels.as_chunks::<4>().0.iter().enumerate() {
            let src = [i.to_le_bytes()[0], 73, 99, 255];
            assert_eq!(*p, expected(src, color, 255));
        }
    }
}

#[test]
fn cropped_rows_respect_independent_origins_and_strides() {
    let rect = PixelRect::new(-2, 4, 2, 6);
    let mut dst = Image::new(PixelRect::new(-3, 3, 3, 7));
    let mut src = Image::new(PixelRect::new(-4, 2, 4, 6));
    let mask = MaskView {
        rect: PixelRect::new(-2, 4, 3, 6),
        pixels: &[255, 0, 255, 0, 0, 0, 255, 0, 255, 0],
    };
    let mut uniform = dst.clone();
    let color = hex(0x0012_3456);
    src.fill_over(rect, color);
    dst.draw_image(rect, &src, mask);
    uniform.draw_uniform(rect, color, mask);
    assert_eq!(dst, uniform);
    for (i, pixel) in dst.pixels.as_chunks::<4>().0.iter().enumerate() {
        let want = if matches!(i, 7 | 9 | 14 | 16) {
            color.channels()
        } else {
            [0; 4]
        };
        assert_eq!(*pixel, want, "pixel {i}");
    }
}
