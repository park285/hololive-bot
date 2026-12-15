use std::f64::consts::{PI, SQRT_2};

use crate::draw::canvas::{Canvas, Linear, drop, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{
    Affine, Arc, Pt, Rect, Shape, Subpath, circle, dash, deg, ellipse, line, mv, place, poly, pt,
    rect, rot, rot_at, xf,
};
use crate::draw::num::float;

#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub x: f64,
    pub y: f64,
    pub size: f64,
    pub angle: f64,
}

pub const fn pose(x: f64, y: f64, size: f64, angle: f64) -> Pose {
    Pose { x, y, size, angle }
}

impl Pose {
    pub fn affine(self) -> Affine {
        place(self.x, self.y, self.size, self.angle)
    }
}

const fn mid(a: Pt, b: Pt) -> Pt {
    pt(f64::midpoint(a.x, b.x), f64::midpoint(a.y, b.y))
}

pub fn puffy_star(c: Pt, radii: (f64, f64), angle: f64) -> Shape {
    let (ro, ri) = radii;
    let pts: Vec<Pt> = (0..10u8)
        .map(|i| {
            let r = if i % 2 == 1 { ri } else { ro };
            let a = angle - PI / 2.0 + f64::from(i) * PI / 5.0;
            pt(c.x + r * a.cos(), c.y + r * a.sin())
        })
        .collect();
    let mut s = Shape::default();
    let start = mid(pts[9], pts[0]);
    s.move_to(start.x, start.y);
    for i in 0..10 {
        s.quad_to(pts[i], mid(pts[i], pts[(i + 1) % 10]));
    }
    s.close();
    s
}

pub fn sparkle(cx: f64, cy: f64, r: f64) -> Shape {
    let k = r * 0.2;
    let mut s = Shape::default();
    s.move_to(cx, cy - r);
    s.quad_to(pt(cx + k, cy - k), pt(cx + r, cy));
    s.quad_to(pt(cx + k, cy + k), pt(cx, cy + r));
    s.quad_to(pt(cx - k, cy + k), pt(cx - r, cy));
    s.quad_to(pt(cx - k, cy - k), pt(cx, cy - r));
    s.close();
    s
}

pub fn heart(cx: f64, cy: f64, r: f64) -> Shape {
    let mut s = Shape::default();
    s.move_to(cx, cy + r * 0.80);
    s.cube_to(
        pt(cx - r * 0.14, cy + r * 0.60),
        pt(cx - r * 1.02, cy + r * 0.18),
        pt(cx - r * 1.02, cy - r * 0.30),
    );
    s.cube_to(
        pt(cx - r * 1.02, cy - r * 0.78),
        pt(cx - r * 0.40, cy - r * 0.92),
        pt(cx, cy - r * 0.40),
    );
    s.cube_to(
        pt(cx + r * 0.40, cy - r * 0.92),
        pt(cx + r * 1.02, cy - r * 0.78),
        pt(cx + r * 1.02, cy - r * 0.30),
    );
    s.cube_to(
        pt(cx + r * 1.02, cy + r * 0.18),
        pt(cx + r * 0.14, cy + r * 0.60),
        pt(cx, cy + r * 0.80),
    );
    s.close();
    s
}

pub fn scallop(c: Pt, r: f64, amp: f64, n: usize) -> Shape {
    let steps = n * 16;
    let pts = (0..steps)
        .map(|i| {
            let a = 2.0 * PI * float(i) / float(steps);
            let rr = r + amp * (float(n) * a).cos();
            pt(c.x + rr * a.cos(), c.y + rr * a.sin())
        })
        .collect();
    Shape {
        subs: vec![Subpath { closed: true, pts }],
    }
}

fn path(start: (f64, f64), cubes: &[[f64; 6]]) -> Shape {
    let mut s = Shape::default();
    s.move_to(start.0, start.1);
    for c in cubes {
        s.cube_to(pt(c[0], c[1]), pt(c[2], c[3]), pt(c[4], c[5]));
    }
    s.close();
    s
}

fn flame_unit() -> Shape {
    path(
        (0.0, 50.0),
        &[
            [-30.0, 50.0, -50.0, 32.0, -50.0, 6.0],
            [-50.0, -12.0, -42.0, -22.0, -40.0, -40.0],
            [-32.0, -30.0, -27.0, -22.0, -21.0, -10.0],
            [-20.0, -34.0, -10.0, -52.0, 6.0, -70.0],
            [4.0, -50.0, 14.0, -32.0, 23.0, -16.0],
            [29.0, -24.0, 34.0, -32.0, 36.0, -46.0],
            [44.0, -30.0, 50.0, -12.0, 50.0, 6.0],
            [50.0, 32.0, 30.0, 50.0, 0.0, 50.0],
        ],
    )
}

fn flame_core() -> Shape {
    path(
        (2.0, 40.0),
        &[
            [-16.0, 40.0, -25.0, 26.0, -23.0, 10.0],
            [-21.0, -4.0, -8.0, -12.0, 0.0, -30.0],
            [7.0, -12.0, 24.0, -2.0, 24.0, 13.0],
            [24.0, 28.0, 16.0, 40.0, 2.0, 40.0],
        ],
    )
}

pub fn draw_flame(c: &mut Canvas<'_>, p: Pose, ink: Rgba, line_w: f64) {
    let m = place(p.x, p.y, p.size / 120.0, p.angle);
    let body = xf(&flame_unit(), m);
    if line_w > 0.0 {
        c.stroke(&body, line_w * 2.0, ink);
    }
    let (_, y0, _, y1) = body.bounds();
    let stops = [
        stop(0.0, hex(0xC9F1FF)),
        stop(0.55, hex(0x6CC8FB)),
        stop(1.0, hex(0x3D9BF2)),
    ];
    c.fill_linear(
        &body,
        &Linear {
            from: pt(0.0, y0),
            to: pt(0.0, y1),
            stops: &stops,
        },
    );
    c.fill(&xf(&flame_core(), m), rgba(0xFFFFFF, 0.82));
}

pub fn paw_unit() -> Shape {
    let mut s = path(
        (0.0, 36.0),
        &[
            [-22.0, 44.0, -42.0, 26.0, -36.0, 6.0],
            [-30.0, -12.0, -12.0, -18.0, 0.0, -18.0],
            [12.0, -18.0, 30.0, -12.0, 36.0, 6.0],
            [42.0, 26.0, 22.0, 44.0, 0.0, 36.0],
        ],
    );
    for t in [
        [-38.0, -22.0, -24.0],
        [-14.0, -44.0, -8.0],
        [14.0, -44.0, 8.0],
        [38.0, -22.0, 24.0],
    ] {
        s.add(xf(
            &ellipse(0.0, 0.0, 11.5, 16.0),
            rot(deg(t[2])).then(mv(t[0], t[1])),
        ));
    }
    s
}

pub fn shield_unit() -> Shape {
    path(
        (0.0, -60.0),
        &[
            [-10.0, -50.0, -24.0, -46.0, -40.0, -54.0],
            [-44.0, -40.0, -50.0, -30.0, -50.0, -12.0],
            [-50.0, 24.0, -28.0, 48.0, 0.0, 62.0],
            [28.0, 48.0, 50.0, 24.0, 50.0, -12.0],
            [50.0, -30.0, 44.0, -40.0, 40.0, -54.0],
            [24.0, -46.0, 10.0, -50.0, 0.0, -60.0],
        ],
    )
}

fn perforated_edge(s: &mut Shape, m: Affine, edge: (f64, usize), r: f64) {
    let (length, n) = edge;
    let step = length / float(n);
    for i in 0..n {
        let cx = step * (float(i) + 0.5);
        let a = m.pt(cx - r, 0.0);
        if s.subs.is_empty() {
            s.move_to(a.x, a.y);
        } else {
            s.line_to(a.x, a.y);
        }
        for k in 1..=10u8 {
            let t = PI - PI * f64::from(k) / 10.0;
            let p = m.pt(cx + r * t.cos(), r * t.sin());
            s.line_to(p.x, p.y);
        }
    }
    let e = m.pt(length, 0.0);
    s.line_to(e.x, e.y);
}

pub fn perforated(size: (f64, f64), r: f64, n: (usize, usize)) -> Shape {
    let ((w, h), (nx, ny)) = (size, n);
    let mut s = Shape::default();
    perforated_edge(&mut s, mv(-w / 2.0, -h / 2.0), (w, nx), r);
    perforated_edge(
        &mut s,
        rot(PI / 2.0).then(mv(w / 2.0, -h / 2.0)),
        (h, ny),
        r,
    );
    perforated_edge(&mut s, rot(PI).then(mv(w / 2.0, h / 2.0)), (w, nx), r);
    perforated_edge(
        &mut s,
        rot(3.0 * PI / 2.0).then(mv(-w / 2.0, h / 2.0)),
        (h, ny),
        r,
    );
    s.close();
    s
}

#[derive(Clone, Copy)]
pub struct EnvelopeStyle {
    pub fill: Rgba,
    pub ink: Rgba,
    pub seal: Rgba,
    pub line_w: f64,
}

pub fn draw_envelope(c: &mut Canvas<'_>, p: Pose, st: EnvelopeStyle) {
    let w = p.size;
    let h = w * 0.68;
    let m = place(p.x, p.y, 1.0, p.angle);
    let body = xf(&Rect::new(-w / 2.0, -h / 2.0, w, h).rrect(w * 0.06), m);
    c.fill(&body, st.fill);
    c.stroke(&body, st.line_w, st.ink);
    let lw = st.line_w;
    let flap = line(&[
        -w / 2.0 + lw,
        -h / 2.0 + lw,
        0.0,
        h * 0.08,
        w / 2.0 - lw,
        -h / 2.0 + lw,
    ]);
    c.stroke(&xf(&flap, m), lw, st.ink);
    c.fill(&xf(&heart(0.0, h * 0.10, w * 0.11), m), st.seal);
}

pub fn stripes(c: &mut Canvas<'_>, b: Rect, band: (f64, f64, f64), col: Rgba) {
    let (width, gap, angle) = band;
    let d = b.w.hypot(b.h);
    let m = rot_at(angle, b.cx(), b.cy());
    let mut t = -d;
    while t < d {
        c.fill(&xf(&rect(b.cx() + t, b.cy() - d, width, 2.0 * d), m), col);
        t += width + gap;
    }
}

pub fn dots(c: &mut Canvas<'_>, b: Rect, grid: (f64, f64), col: Rgba) {
    let (step, r) = grid;
    let mut s = Shape::default();
    let (mut j, mut yy) = (0u32, b.y);
    while yy < b.bottom() + step {
        let off = if j % 2 == 1 { step / 2.0 } else { 0.0 };
        let mut xx = b.x + off;
        while xx < b.right() + step {
            s.add(circle(xx, yy, r));
            xx += step;
        }
        j += 1;
        yy += step * 0.866;
    }
    c.fill(&s, col);
}

pub fn checker(c: &mut Canvas<'_>, b: Rect, cell: f64, col: Rgba) {
    let mut s = Shape::default();
    let (mut j, mut yy) = (0u32, b.y);
    while yy < b.bottom() {
        let (mut i, mut xx) = (0u32, b.x);
        while xx < b.right() {
            if (i + j) % 2 == 0 {
                s.add(rect(xx, yy, cell, cell));
            }
            i += 1;
            xx += cell;
        }
        j += 1;
        yy += cell;
    }
    c.fill(&s, col);
}

pub fn seigaiha(c: &mut Canvas<'_>, b: Rect, wave: (f64, f64), inks: (Rgba, Rgba)) {
    let (r, _) = wave;
    c.tile((2.0 * r, r), |tile| wave_tile(tile, b, wave, inks));
}

fn wave_tile(c: &mut Canvas<'_>, b: Rect, wave: (f64, f64), inks: (Rgba, Rgba)) {
    let ((r, lw), (bg, ink)) = (wave, inks);
    let bottom = f64::from(c.img.rect.y1) / c.s;
    let right = f64::from(c.img.rect.x1) / c.s;
    let (mut j, mut yy) = (0u32, b.y);
    while yy < bottom + r * 1.5 {
        let off = if j % 2 == 1 { r } else { 0.0 };
        let mut xx = b.x - r + off;
        while xx < right + r {
            c.fill(&circle(xx, yy, r), bg);
            for k in [1.0, 0.68, 0.36] {
                c.stroke(&circle(xx, yy, r * k - lw / 2.0), lw, ink);
            }
            xx += 2.0 * r;
        }
        j += 1;
        yy += r * 0.5;
    }
}

fn washi_shape(w: f64, h: f64) -> Shape {
    const TEETH: u8 = 5;
    let mut s = Shape::default();
    s.move_to(-w / 2.0, -h / 2.0);
    s.line_to(w / 2.0, -h / 2.0);
    for i in 1..=TEETH * 2 {
        let x = if i % 2 == 1 {
            w / 2.0 - h * 0.09
        } else {
            w / 2.0
        };
        s.line_to(x, -h / 2.0 + h * f64::from(i) / f64::from(TEETH * 2));
    }
    s.line_to(-w / 2.0, h / 2.0);
    for i in 1..=TEETH * 2 {
        let x = if i % 2 == 1 {
            -w / 2.0 + h * 0.09
        } else {
            -w / 2.0
        };
        s.line_to(x, h / 2.0 - h * f64::from(i) / f64::from(TEETH * 2));
    }
    s.close();
    s
}

#[derive(Clone, Copy)]
pub struct Tape {
    pub m: Affine,
    pub w: f64,
    pub h: f64,
    pub base: Rgba,
}

pub fn washi(c: &mut Canvas<'_>, t: Tape, pattern: impl FnOnce(&mut Canvas<'_>, Affine)) {
    let tape = xf(&washi_shape(t.w, t.h), t.m);
    c.shadow(&tape, drop(0.0, 1.5, 3.0, rgba(0x7A4B50, 0.16)));
    c.clip(&tape, 0.9, |l| {
        l.fill(&tape, t.base);
        pattern(l, t.m);
    });
}

#[derive(Clone, Copy)]
pub struct SaturnStyle {
    pub body: Rgba,
    pub band: Rgba,
    pub ring: Rgba,
    pub ink: Rgba,
}

pub fn draw_saturn(c: &mut Canvas<'_>, p: Pose, st: SaturnStyle) {
    let (cx, cy, r) = (p.x, p.y, p.size);
    let m = place(cx, cy, 1.0, p.angle);
    let arc = |a0: f64, a1: f64| {
        let mut s = Shape::default();
        s.arc(Arc {
            cx: 0.0,
            cy: 0.0,
            rx: r * 1.75,
            ry: r * 0.5,
            a0,
            a1,
        });
        xf(&s, m)
    };
    let (back, front) = (arc(PI, 2.0 * PI), arc(0.0, PI));
    c.stroke_butt(&back, r * 0.30, st.ink);
    c.stroke_butt(&back, r * 0.18, st.ring);
    let planet = circle(cx, cy, r);
    c.fill(&circle(cx, cy, r + r * 0.07), st.ink);
    c.clip(&planet, 1.0, |l| {
        l.fill(&planet, st.body);
        for (y, h, rad) in [
            (-r * 0.50, r * 0.22, r * 0.11),
            (r * 0.02, r * 0.16, r * 0.08),
            (r * 0.44, r * 0.12, r * 0.06),
        ] {
            l.fill(
                &xf(&Rect::new(-r * 1.3, y, r * 2.6, h).rrect(rad), m),
                st.band,
            );
        }
    });
    c.stroke_butt(&front, r * 0.30, st.ink);
    c.stroke_butt(&front, r * 0.18, st.ring);
}

struct RocketParts {
    body: Shape,
    nose: Shape,
    fin_l: Shape,
    fin_r: Shape,
    fire: Shape,
    fire_in: Shape,
    nozzle: Shape,
}

fn fin(sign: f64) -> Shape {
    let mut s = Shape::default();
    s.move_to(sign * 22.0, 4.0);
    s.cube_to(
        pt(sign * 38.0, 14.0),
        pt(sign * 44.0, 32.0),
        pt(sign * 41.0, 50.0),
    );
    s.line_to(sign * 20.0, 34.0);
    s.close();
    s
}

fn rocket_cap(tip: f64, ctl: [f64; 4], base: f64) -> Shape {
    let mut s = Shape::default();
    s.move_to(0.0, tip);
    s.cube_to(pt(ctl[0], ctl[1]), pt(ctl[2], ctl[3]), pt(21.0, base));
    s.line_to(-21.0, base);
    s.cube_to(pt(-ctl[2], ctl[3]), pt(-ctl[0], ctl[1]), pt(0.0, tip));
    s.close();
    s
}

fn rocket_parts() -> RocketParts {
    RocketParts {
        body: rocket_cap(-62.0, [22.0, -42.0, 27.0, -6.0], 34.0),
        nose: rocket_cap(-62.0, [10.0, -53.0, 17.0, -43.0], -30.0),
        fin_l: fin(-1.0),
        fin_r: fin(1.0),
        fire: path(
            (-13.0, 40.0),
            &[
                [-16.0, 56.0, -5.0, 62.0, 0.0, 78.0],
                [5.0, 62.0, 16.0, 56.0, 13.0, 40.0],
            ],
        ),
        fire_in: path(
            (-6.0, 40.0),
            &[
                [-8.0, 50.0, -2.0, 54.0, 0.0, 62.0],
                [2.0, 54.0, 8.0, 50.0, 6.0, 40.0],
            ],
        ),
        nozzle: Rect::new(-13.0, 33.0, 26.0, 9.0).rrect(3.0),
    }
}

pub fn draw_rocket(c: &mut Canvas<'_>, p: Pose, ink: Rgba) {
    let m = p.affine();
    let scale = p.size;
    let parts = rocket_parts();
    let mut sil = Shape::default();
    for part in [
        &parts.body,
        &parts.fin_l,
        &parts.fin_r,
        &parts.fire,
        &parts.nozzle,
    ] {
        sil.add(part.clone());
    }
    let sil = xf(&sil, m);
    c.shadow(
        &sil,
        drop(0.0, 3.0 * scale, 5.0 * scale, rgba(0x5C63C8, 0.35)),
    );
    c.stroke(&sil, 13.0 * scale, ink);
    c.stroke(&sil, 8.0 * scale, hex(0xFFFFFF));
    let fills = [
        (&parts.fire, hex(0xFFA9D2)),
        (&parts.fire_in, hex(0xFFF06A)),
        (&parts.fin_l, hex(0x8FB6FF)),
        (&parts.fin_r, hex(0x8FB6FF)),
        (&parts.nozzle, hex(0xC7CBF5)),
        (&parts.body, hex(0xFFFFFF)),
        (&parts.nose, hex(0xFFA9D2)),
    ];
    for (s, col) in fills {
        c.fill(&xf(s, m), col);
    }
    c.fill(&xf(&circle(0.0, -8.0, 12.5), m), ink);
    c.fill(&xf(&circle(0.0, -8.0, 9.0), m), hex(0x7FD4FF));
    c.fill(&xf(&circle(-3.0, -11.0, 3.0), m), rgba(0xFFFFFF, 0.9));
}

#[derive(Clone, Copy)]
pub struct BellInks {
    pub gold: Rgba,
    pub shade: Rgba,
    pub ink: Rgba,
}

fn bell_body() -> Shape {
    let mut body = Shape::default();
    body.move_to(0.0, -20.0);
    body.cube_to(pt(-15.0, -20.0), pt(-21.0, -8.0), pt(-23.0, 8.0));
    body.line_to(-28.0, 15.0);
    body.quad_to(pt(0.0, 21.0), pt(28.0, 15.0));
    body.line_to(23.0, 8.0);
    body.cube_to(pt(21.0, -8.0), pt(15.0, -20.0), pt(0.0, -20.0));
    body.close();
    body
}

pub fn draw_bell(c: &mut Canvas<'_>, p: Pose, k: BellInks) {
    let (cx, cy, s) = (p.x, p.y, p.size);
    let m = p.affine();
    for (y, r, w) in [(-24.0, 5.5, 2.2), (19.0, 6.5, 2.0)] {
        let ring = xf(&circle(0.0, y, r), m);
        c.fill(&ring, k.shade);
        c.stroke(&ring, w * s, k.ink);
    }
    let tb = xf(&bell_body(), m);
    c.stroke(&tb, 4.4 * s, k.ink);
    let stops = [
        stop(0.0, hex(0xFFF0B5)),
        stop(0.55, k.gold),
        stop(1.0, k.shade),
    ];
    let g = Linear {
        from: pt(cx - 24.0 * s, cy - 20.0 * s),
        to: pt(cx + 24.0 * s, cy + 20.0 * s),
        stops: &stops,
    };
    c.fill_linear(&tb, &g);
    c.fill(
        &xf(&Rect::new(-14.0, -4.0, 7.0, 14.0).rrect(3.5), m),
        rgba(0xFFFFFF, 0.52),
    );
}

const GOAT_LEGS: [(f64, f64); 7] = [
    (-22.0, 27.0),
    (-15.0, 27.0),
    (-14.0, 14.0),
    (10.0, 14.0),
    (11.0, 27.0),
    (18.0, 27.0),
    (18.0, 8.0),
];

pub fn goat_silhouette() -> Shape {
    let mut s = Shape::default();
    s.move_to(-22.0, 12.0);
    for (x, y) in GOAT_LEGS {
        s.line_to(x, y);
    }
    s.cube_to(pt(23.0, 3.0), pt(25.0, -5.0), pt(23.0, -12.0));
    s.line_to(28.0, -17.0);
    s.line_to(23.0, -19.0);
    s.cube_to(pt(22.0, -26.0), pt(17.0, -30.0), pt(10.0, -28.0));
    s.line_to(14.0, -18.0);
    s.cube_to(pt(9.0, -15.0), pt(7.0, -10.0), pt(8.0, -4.0));
    s.cube_to(pt(-2.0, -6.0), pt(-15.0, -6.0), pt(-24.0, -1.0));
    s.line_to(-30.0, -7.0);
    s.line_to(-27.0, 4.0);
    s.cube_to(pt(-26.0, 8.0), pt(-24.0, 10.0), pt(-22.0, 12.0));
    s.close();
    s
}

pub fn draw_leaf_sprig(c: &mut Canvas<'_>, at: Pt, flip: bool, col: Rgba) {
    let (cx, cy) = (at.x, at.y);
    let dir = if flip { -1.0 } else { 1.0 };
    c.stroke(&line(&[cx, cy, cx + dir * 26.0, cy - 6.0]), 2.0, col);
    for lf in [
        [8.0, -2.0, -32.0, 7.5],
        [16.0, -4.0, 36.0, 6.8],
        [24.0, -6.0, -22.0, 6.2],
    ] {
        let (lx, ly) = (cx + dir * lf[0], cy + lf[1]);
        let ang = deg(lf[2]) * dir;
        c.fill(
            &xf(
                &ellipse(0.0, 0.0, lf[3], lf[3] * 0.48),
                place(lx, ly, 1.0, ang),
            ),
            col,
        );
    }
}

pub fn rounded_diamond(cx: f64, cy: f64, r: f64, corner: f64) -> Shape {
    let side = r * SQRT_2;
    xf(
        &Rect::new(-side / 2.0, -side / 2.0, side, side).rrect(corner),
        place(cx, cy, 1.0, PI / 4.0),
    )
}

pub fn crescent(cx: f64, cy: f64, r: f64, angle: f64) -> Shape {
    let d = r * 0.48;
    let rin = r * 0.86;
    let xi = (r * r - rin * rin + d * d) / (2.0 * d);
    let yi = (r * r - xi * xi).max(0.0).sqrt();
    let a_out0 = yi.atan2(xi);
    let a_out1 = 2.0 * PI - a_out0;
    let a_in_top = (-yi).atan2(xi - d) + 2.0 * PI;
    let a_in_bot = yi.atan2(xi - d);
    let mut s = Shape::default();
    s.arc(Arc {
        cx: 0.0,
        cy: 0.0,
        rx: r,
        ry: r,
        a0: a_out0,
        a1: a_out1,
    });
    for i in 1..=28u8 {
        let a = a_in_top + (a_in_bot - a_in_top) * f64::from(i) / 28.0;
        s.line_to(d + rin * a.cos(), rin * a.sin());
    }
    s.close();
    xf(&s, place(cx, cy, 1.0, angle))
}

pub fn bookmark_ribbon(b: Rect, notch: f64) -> Shape {
    let (x, y, w, h) = (b.x, b.y, b.w, b.h);
    poly(&[
        x,
        y,
        x + w,
        y,
        x + w,
        y + h,
        x + w / 2.0,
        y + h - notch,
        x,
        y + h,
    ])
}

pub fn wafu_cloud_line(cx: f64, cy: f64, w: f64, h: f64) -> Shape {
    let r = h * 0.28;
    let mut s = Rect::new(cx - w * 0.50, cy - h * 0.48, w * 0.66, r * 2.0).rrect(r);
    s.add(Rect::new(cx - w * 0.26, cy - r, w * 0.76, r * 2.0).rrect(r));
    s.add(Rect::new(cx - w * 0.42, cy + h * 0.48 - r * 2.0, w * 0.62, r * 2.0).rrect(r));
    s
}

pub fn goat_postmark(c: &mut Canvas<'_>, at: Pt, r: f64, col: Rgba) {
    let (cx, cy) = (at.x, at.y);
    c.stroke(&circle(cx, cy, r), 2.1, col);
    c.stroke_butt(&dash(&circle(cx, cy, r * 0.80), 4.0, 4.0), 1.4, col);
    c.fill(
        &xf(&goat_silhouette(), place(cx, cy + 1.0, r * 0.017, 0.0)),
        col,
    );
    for i in -1..=1i8 {
        let wy = cy + f64::from(i) * r * 0.30;
        let mut w = Shape::default();
        w.move_to(cx + r + 5.0, wy);
        w.quad_to(pt(cx + r + 14.0, wy - 3.5), pt(cx + r + 23.0, wy));
        w.quad_to(pt(cx + r + 32.0, wy + 3.5), pt(cx + r + 41.0, wy));
        c.stroke(&w, 1.7, col);
    }
}
