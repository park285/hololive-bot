use super::super::super::geom::{Shape, circle, dash, ellipse, outline, poly, rot_at, xf};
use super::super::super::image::PixelRect;
use super::super::super::num::{index, trunc};
use super::super::tests::{Lcg, padded, reference};
use super::{Scan, fill};

const ITERATIONS: usize = 600;

fn scanned(s: &Shape, scale: f64, r: PixelRect) -> bool {
    let mut buf = vec![0; index(r.width()) * index(r.height())];
    matches!(fill(scale, s, r, &mut buf), Scan::Drawn) && buf.iter().any(|&v| v != 0)
}

fn assert_same_as_tiny_skia(s: &Shape, scale: f64, r: PixelRect) {
    let (fast, expected) = reference(s, scale, r);
    assert_eq!(fast, expected, "{scale} {r:?} {:?}", s.subs);
}

fn same_as_tiny_skia(s: &Shape, scale: f64, r: PixelRect) -> bool {
    assert_same_as_tiny_skia(s, scale, r);
    scanned(s, scale, r)
}

fn snap(rng: &mut Lcg, v: f64) -> f64 {
    match rng.below(6) {
        0 => v.round(),
        1 => (v * 3.0).round() / 3.0,
        2 => (v * 4.0).round() / 4.0,
        3 => (v * 256.0).round() / 256.0,
        _ => v,
    }
}

fn coord(rng: &mut Lcg, center: f64, radius: f64) -> f64 {
    let v = center + (rng.next() - 0.5) * radius;
    snap(rng, v)
}

fn polygon(rng: &mut Lcg, center: (f64, f64), radius: f64) -> Shape {
    let mut s = Shape::default();
    for _ in 0..=rng.below(4) {
        let n = 2 + rng.below(40);
        let mut x = coord(rng, center.0, radius);
        let mut y = coord(rng, center.1, radius);
        s.move_to(x, y);
        for _ in 1..n {
            match rng.below(5) {
                0 => y = coord(rng, center.1, radius),
                1 => x = coord(rng, center.0, radius),
                _ => {
                    x = coord(rng, center.0, radius);
                    y = coord(rng, center.1, radius);
                }
            }
            s.line_to(x, y);
        }
    }
    s
}

#[test]
fn random_polygons_match_tiny_skia_coverage_bytes() {
    let mut rng = Lcg(0x5ca1_ab1e);
    let mut scanned = 0;
    for scale in [8.0 / 3.0, 2.0, 1.0, 2.37] {
        for i in 0..ITERATIONS {
            let radius = [0.02, 1.5, 12.0, 90.0, 400.0][i % 5];
            let center = (200.0 + rng.next() * 50.0, 300.0 + rng.next() * 50.0);
            let s = polygon(&mut rng, center, radius);
            let pad = if i % 9 == 0 {
                -3
            } else {
                i32::from(i % 4 == 0) * 2
            };
            scanned += usize::from(same_as_tiny_skia(&s, scale, padded(&s, scale, pad)));
        }
    }
    assert!(scanned > 1800, "{scanned} polygons took the scan path");
}

#[test]
fn vertical_runs_and_retraced_edges_match_tiny_skia_coverage_bytes() {
    let scale = 8.0 / 3.0;
    let shapes = [
        poly(&[10.0, 5.0, 10.0, 9.0, 10.0, 14.0, 20.0, 14.0, 20.0, 5.0]),
        poly(&[10.0, 5.0, 10.0, 14.0, 10.0, 9.0, 20.0, 9.0, 20.0, 5.0]),
        poly(&[10.0, 5.0, 10.0, 14.0, 10.0, 5.0, 20.0, 5.0, 20.0, 14.0]),
        poly(&[10.0, 14.0, 10.0, 5.0, 10.0, 9.0, 20.0, 12.0]),
        poly(&[10.0, 5.0, 10.0, 9.0, 10.0, 7.0, 10.0, 14.0, 20.0, 14.0]),
        poly(&[
            10.0, 5.0, 20.0, 5.0, 20.0, 5.0, 20.0, 14.0, 10.0, 14.0, 10.0, 5.0,
        ]),
        poly(&[10.25, 5.0, 10.25, 14.0, 10.5, 14.0, 10.5, 5.0]),
    ];
    for s in &shapes {
        for dx in [0.0, 0.1, 1.0 / 3.0, 0.375] {
            let moved = xf(s, super::super::super::geom::mv(dx, dx / 2.0));
            assert!(same_as_tiny_skia(&moved, scale, padded(&moved, scale, 0)));
        }
    }
}

#[test]
fn curves_strokes_and_dashes_match_tiny_skia_coverage_bytes() {
    let mut scanned = 0;
    for scale in [8.0 / 3.0, 2.0] {
        let mut shapes = vec![
            circle(40.3, 41.7, 30.25),
            ellipse(90.0, 50.0, 70.5, 12.25),
            outline(&circle(60.0, 60.0, 40.0), 3.5, false),
            outline(&dash(&circle(60.0, 60.0, 40.0), 6.0, 4.0), 1.5, true),
            xf(
                &poly(&[0.0, 0.0, 300.0, 0.0, 300.0, 40.0, 0.0, 40.0]),
                rot_at(0.3, 150.0, 20.0),
            ),
        ];
        let mut many = Shape::default();
        for k in 0..60 {
            many.subs
                .extend(circle(5.0 + f64::from(k) * 7.3, 30.0 + f64::from(k % 7) * 3.1, 4.6).subs);
        }
        shapes.push(many);
        for s in &shapes {
            for pad in [0, 4] {
                scanned += usize::from(same_as_tiny_skia(s, scale, padded(s, scale, pad)));
            }
            let (x0, y0, x1, y1) = s.bounds();
            let clipped = PixelRect::new(
                trunc(x0 * scale) + 3,
                trunc(y0 * scale) + 2,
                trunc(x1 * scale) - 3,
                trunc(y1 * scale) - 1,
            );
            assert_same_as_tiny_skia(s, scale, clipped);
        }
    }
    assert_eq!(scanned, 24);
}

fn sliver(rng: &mut Lcg, i: usize) -> Shape {
    let center = (100.0 + rng.next() * 900.0, 100.0 + rng.next() * 1300.0);
    let reach = match i % 3 {
        0 => (0.3 + rng.next() * 2.0, 200.0 + rng.next() * 1200.0),
        1 => (200.0 + rng.next() * 900.0, 0.3 + rng.next() * 2.0),
        _ => (rng.next() * 300.0, rng.next() * 400.0),
    };
    let mut s = Shape::default();
    let point = |rng: &mut Lcg| {
        (
            center.0 + (rng.next() - 0.5) * reach.0,
            center.1 + (rng.next() - 0.5) * reach.1,
        )
    };
    let (x, y) = point(rng);
    s.move_to(x, y);
    for _ in 0..2 + rng.below(12) {
        let (x, y) = point(rng);
        s.line_to(x, y);
    }
    s
}

#[test]
fn bounds_touching_the_mask_and_long_edges_match_tiny_skia_coverage_bytes() {
    let mut rng = Lcg(0xdead_beef);
    let mut scanned = 0;
    for i in 0..240 {
        let scale = [8.0 / 3.0, 1.0, 2.0, 1.37][i % 4];
        let s = sliver(&mut rng, i);
        scanned += usize::from(same_as_tiny_skia(&s, scale, padded(&s, scale, -1)));
    }
    assert!(scanned > 200, "{scanned} slivers took the scan path");
}
