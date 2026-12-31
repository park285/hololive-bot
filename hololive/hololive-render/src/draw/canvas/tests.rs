use std::sync::Arc;

use super::{
    AlphaMask, Canvas, Image, PixelRect, Scratch, fill_coverage, hex, index, mv, outline,
    rasterize, xf,
};
use crate::draw::color::rgba;
use crate::draw::geom::{Shape, circle, rect};
use crate::draw::num::{ceil, floor, trunc};
use crate::draw::text::{Fallback, FontSet, Fonts};

pub(super) struct Lcg(pub(super) u64);

impl Lcg {
    pub(super) fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        f64::from(u32::try_from(self.0 >> 40).expect("24 bits")) / f64::from(1_u32 << 24)
    }

    pub(super) fn below(&mut self, n: u32) -> usize {
        usize::try_from(trunc(self.next() * f64::from(n))).expect("non-negative sample")
    }
}

pub(super) fn padded(s: &Shape, scale: f64, pad: i32) -> PixelRect {
    let (x0, y0, x1, y1) = s.bounds();
    PixelRect::from_corners(
        floor(x0 * scale) - 1 - pad,
        floor(y0 * scale) - 1 - pad,
        ceil(x1 * scale) + 1 + pad,
        ceil(y1 * scale) + 1 + pad,
    )
}

pub(super) fn reference(s: &Shape, scale: f64, r: PixelRect) -> (Vec<u8>, Vec<u8>) {
    let (mut fast, mut expected) = (vec![7; 3], Vec::new());
    fill_coverage(scale, s, r, &mut fast);
    expected.resize(fast.len(), 0);
    rasterize(scale, s, r, &mut expected);
    (fast, expected)
}

#[test]
fn repeating_tile_preserves_a_clipped_origin_and_partial_rows() {
    let set = FontSet::load().expect("fonts");
    let fonts = Fonts::new(&set, Fallback::ScheduleCard);
    let mut c = Canvas::new(20, 20, 2.0, &fonts);
    c.img = Image::new(PixelRect::new(-3, 5, 16, 18));
    c.tile((3.0, 2.0), |tile| {
        assert_eq!(tile.img.rect, PixelRect::new(-3, 5, 3, 9));
        for (i, px) in tile
            .img
            .pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            *px = [u8::try_from(i).expect("tile index"), 0, 0, 255];
        }
    });
    for (i, px) in c.img.pixels.as_chunks::<4>().0.iter().enumerate() {
        let expected = (i / 19 % 4) * 6 + i % 19 % 6;
        assert_eq!(usize::from(px[0]), expected);
    }
}

fn concentric(x: f64, y: f64, radius: f64) -> Shape {
    let mut curves = circle(x, y, radius);
    curves.subs.extend(circle(x, y, radius * 0.8).subs);
    curves
}

#[test]
fn curved_strokes_share_coverage_across_colors_but_respect_width_and_scale() {
    let set = FontSet::load().expect("fonts");
    let fonts = Fonts::new(&set, Fallback::ScheduleCard);
    let mut cached = Canvas::new(64, 64, 2.0, &fonts);
    let mut direct = Canvas::new(64, 64, 2.0, &fonts);
    let shape = concentric(21.5, 22.25, 15.75);
    let mask = cached.stroke_mask(&shape, 2.0).expect("curve");
    for color in [hex(0x0000_CAFE), rgba(0x0099_5577, 0.4)] {
        cached.stroke(&shape, 2.0, color);
        direct.fill(&outline(&shape, 2.0, false), color);
        assert_eq!(cached.img, direct.img);
    }
    let hit = direct.stroke_mask(&shape, 2.0).expect("same curve");
    assert!(Arc::ptr_eq(&mask, &hit));
    let wide = direct.stroke_mask(&shape, 3.0).expect("wider curve");
    assert!(!Arc::ptr_eq(&mask, &wide));
    let small = Canvas::new(64, 64, 1.0, &fonts);
    let scaled = small.stroke_mask(&shape, 2.0).expect("smaller scale");
    assert!(!Arc::ptr_eq(&mask, &scaled));
}

#[test]
fn clipped_simple_and_large_strokes_skip_the_cache() {
    let set = FontSet::load().expect("fonts");
    let fonts = Fonts::new(&set, Fallback::ScheduleCard);
    let cached = Canvas::new(64, 64, 2.0, &fonts);
    assert!(
        cached
            .stroke_mask(&concentric(5.0, 5.0, 16.0), 2.0)
            .is_none()
    );
    assert!(cached.stroke_mask(&rect(1.0, 1.0, 8.0, 8.0), 1.0).is_none());
    let big = Canvas::new(700, 700, 1.0, &fonts);
    assert!(
        big.stroke_mask(&concentric(350.0, 350.0, 300.0), 1.0)
            .is_none()
    );
}

#[test]
fn translated_outline_is_clipped_at_the_destination_and_reused_by_shape() {
    let set = FontSet::load().expect("fonts");
    let fonts = Fonts::new(&set, Fallback::ScheduleCard);
    let mut cached = Canvas::new(24, 24, 2.0, &fonts);
    let mut direct = Canvas::new(24, 24, 2.0, &fonts);
    let shape = rect(-4.0, 3.0, 19.0, 16.0);
    let mask = cached.text_outline(&shape, 2.0);
    assert!(Arc::ptr_eq(&mask, &direct.text_outline(&shape, 2.0)));
    assert!(!Arc::ptr_eq(&mask, &direct.text_outline(&shape, 3.0)));
    let shifted = xf(&shape, mv(8.0, 1.0));
    assert!(!Arc::ptr_eq(&mask, &direct.text_outline(&shifted, 2.0)));
    let color = rgba(0x0033_55EE, 0.4);
    cached.stamp(&mask, (8.0, 1.0), color);
    direct.shadow(&outline(&shape, 2.0, false), (8.0, 1.0), color);
    assert_eq!(cached.img, direct.img);
    cached.stamp(&mask, (8.0, 1.0), hex(0x0000_CAFE));
    direct.stroke(&shifted, 2.0, hex(0x0000_CAFE));
    assert_eq!(cached.img, direct.img);
}

#[test]
fn shadow_matches_the_translated_shape_without_a_halo() {
    let set = FontSet::load().expect("fonts");
    let fonts = Fonts::new(&set, Fallback::Calendar);
    let mut actual = Canvas::new(40, 36, 1.75, &fonts);
    let mut direct = Canvas::new(40, 36, 1.75, &fonts);
    let color = rgba(0x0014_2038, 0.14);
    actual.shadow(&rect(5.0, 7.0, 12.0, 8.0), (2.5, 3.0), color);
    actual.shadow(&circle(36.5, 33.0, 6.0), (2.5, 3.0), color);
    direct.fill(&rect(7.5, 10.0, 12.0, 8.0), color);
    direct.fill(&circle(39.0, 36.0, 6.0), color);
    assert_eq!(actual.img, direct.img);
}

#[test]
fn fractional_pattern_periods_repeat_on_pixel_boundaries() {
    let set = FontSet::load().expect("fonts");
    let fonts = Fonts::new(&set, Fallback::ScheduleCard);
    let mut c = Canvas::card(&fonts);
    c.tile((40.0, 1.0 / c.s), |tile| {
        assert_eq!((tile.img.width(), tile.img.height()), (320, 3));
        tile.img.pixels.fill(255);
    });
    assert!(c.img.pixels.iter().all(|value| *value == 255));
    c.tile((56.0, 56.0), |tile| {
        assert_eq!((tile.img.width(), tile.img.height()), (448, 448));
    });
}

#[test]
fn cached_labels_follow_position_scale_clip_and_font_but_allow_recoloring() {
    let set = FontSet::load().expect("fonts");
    for family in [Fallback::ScheduleCard, Fallback::Calendar] {
        let fonts = Fonts::new(&set, family);
        for (w, scale) in [(64, 1.6), (220, 1.6), (220, 1.28)] {
            compare_labels(&fonts, w, scale);
        }
    }
}

fn reference_text(c: &Canvas<'_>, shape: &Shape) -> AlphaMask {
    let rect = c.img.rect;
    let high = PixelRect::new(rect.x0 * 2, rect.y0 * 2, rect.x1 * 2, rect.y1 * 2);
    let width = c.img.width();
    let mut samples = vec![0; width * c.img.height() * 4];
    rasterize(c.s * 2.0, shape, high, &mut samples);
    let mut pixels = Vec::new();
    for y in 0..c.img.height() {
        for x in 0..width {
            let i = y * width * 4 + x * 2;
            let sum: u16 = [i, i + 1, i + width * 2, i + width * 2 + 1]
                .map(|j| u16::from(samples[j]))
                .into_iter()
                .sum();
            pixels.push(u8::try_from((sum + 2) / 4).expect("averaged alpha"));
        }
    }
    AlphaMask { rect, pixels }
}

fn compare_labels(fonts: &Fonts<'_>, w: usize, scale: f64) {
    use crate::draw::text::{Face, center, left, tracked};
    let t = tracked(17.5, Face::Bold, 0.0);
    let mut cached = Canvas::new(w, 48, scale, fonts);
    let mut direct = Canvas::new(w, 48, scale, fonts);
    for label in [
        left(t, "가나다 歌枠", 17.0, 30.0),
        left(t, "가나다 歌枠", 17.25, 30.0),
        center(t, "가나다 歌枠", 17.0, 30.0),
        left(tracked(17.5, Face::Bold, 0.5), "가나다 歌枠", 17.0, 30.0),
        left(t, "다른 방송", 17.0, 30.0),
        left(t, "   ", 17.0, 30.0),
        left(t, "가나다", 240.0, 30.0),
    ] {
        let mask = reference_text(&direct, &direct.text_shape(label));
        for color in [hex(0x0055_8844), rgba(0x00FF_AA11, 0.5)] {
            cached.text(label, color);
            direct.stamp(&mask, (0.0, 0.0), color);
            assert_eq!(cached.img, direct.img);
        }
    }
}

#[test]
fn nested_clips_clear_reused_layers_and_keep_the_outer_mask() {
    let set = FontSet::load().expect("fonts");
    let fonts = Fonts::new(&set, Fallback::ScheduleCard);
    let mut reused = Canvas::new(48, 48, 1.0, &fonts);
    let mut fresh = Canvas::new(48, 48, 1.0, &fonts);
    let outer = circle(18.0, 18.0, 13.0);
    let inner = rect(9.0, 10.0, 20.0, 19.0);
    let color = hex(0x0066_33CC);
    reused.clip(&rect(0.0, 0.0, 48.0, 48.0), 0.0, |layer| {
        layer.img.pixels.fill(255);
    });
    reused.clip(&outer, 0.5, |layer| {
        layer.clip(&inner, 1.0, |nested| nested.fill(&inner, color));
    });
    fresh.clip(&outer, 0.5, |layer| layer.fill(&inner, color));
    assert_eq!(reused.img, fresh.img);
    assert!(fresh.img.pixels.iter().any(|&byte| byte != 0));
}

impl<'a> Canvas<'a> {
    pub fn new(w: usize, h: usize, s: f64, f: &'a Fonts<'a>) -> Self {
        Self {
            img: Image::sized(
                index(trunc(super::super::num::float(w) * s)),
                index(trunc(super::super::num::float(h) * s)),
            ),
            s,
            f,
            w: super::super::num::float(w),
            h: super::super::num::float(h),
            scratch: Scratch::default(),
            drawn_text: None,
        }
    }
}
