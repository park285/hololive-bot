use std::f64::consts::PI;

use super::num::{float, trunc};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pt {
    pub x: f64,
    pub y: f64,
}

pub const fn pt(x: f64, y: f64) -> Pt {
    Pt { x, y }
}

#[derive(Clone, Debug, Default)]
pub struct Subpath {
    pub pts: Vec<Pt>,
    pub closed: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Shape {
    pub subs: Vec<Subpath>,
}

#[derive(Clone, Copy, Debug)]
pub struct Arc {
    pub cx: f64,
    pub cy: f64,
    pub rx: f64,
    pub ry: f64,
    pub a0: f64,
    pub a1: f64,
}

pub fn curve_steps(length: f64) -> usize {
    let n = trunc(length * 0.6) + 3;
    usize::try_from(n.clamp(4, 72)).unwrap_or(4)
}

impl Shape {
    pub fn move_to(&mut self, x: f64, y: f64) {
        self.subs.push(Subpath {
            pts: vec![pt(x, y)],
            closed: false,
        });
    }

    fn last(&mut self) -> &mut Subpath {
        if self.subs.is_empty() {
            self.subs.push(Subpath::default());
        }
        let n = self.subs.len() - 1;
        &mut self.subs[n]
    }

    fn pen(&mut self) -> Pt {
        self.last().pts.last().copied().unwrap_or_default()
    }

    pub fn line_to(&mut self, x: f64, y: f64) {
        self.last().pts.push(pt(x, y));
    }

    pub fn quad_to(&mut self, c: Pt, e: Pt) {
        let p = self.pen();
        let n = curve_steps((c.x - p.x).hypot(c.y - p.y) + (e.x - c.x).hypot(e.y - c.y));
        for i in 1..=n {
            let t = float(i) / float(n);
            let u = 1.0 - t;
            self.line_to(
                u * u * p.x + 2.0 * u * t * c.x + t * t * e.x,
                u * u * p.y + 2.0 * u * t * c.y + t * t * e.y,
            );
        }
    }

    pub fn cube_to(&mut self, c1: Pt, c2: Pt, e: Pt) {
        let p = self.pen();
        let n = curve_steps(
            (c1.x - p.x).hypot(c1.y - p.y)
                + (c2.x - c1.x).hypot(c2.y - c1.y)
                + (e.x - c2.x).hypot(e.y - c2.y),
        );
        for i in 1..=n {
            let t = float(i) / float(n);
            let u = 1.0 - t;
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            self.line_to(
                a * p.x + b * c1.x + c * c2.x + d * e.x,
                a * p.y + b * c1.y + c * c2.y + d * e.y,
            );
        }
    }

    pub fn arc(&mut self, a: Arc) {
        let n = curve_steps((a.a1 - a.a0).abs() * a.rx.max(a.ry));
        for i in 0..=n {
            let ang = a.a0 + (a.a1 - a.a0) * float(i) / float(n);
            let (x, y) = (a.cx + a.rx * ang.cos(), a.cy + a.ry * ang.sin());
            if i == 0 && (self.subs.is_empty() || self.last().pts.is_empty()) {
                self.move_to(x, y);
                continue;
            }
            self.line_to(x, y);
        }
    }

    pub fn close(&mut self) {
        self.last().closed = true;
    }

    pub fn add(&mut self, o: Self) {
        self.subs.extend(o.subs);
    }

    pub fn bounds(&self) -> (f64, f64, f64, f64) {
        let mut b = (
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        );
        for p in self.subs.iter().flat_map(|s| s.pts.iter()) {
            b = (b.0.min(p.x), b.1.min(p.y), b.2.max(p.x), b.3.max(p.y));
        }
        b
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub xx: f64,
    pub xy: f64,
    pub tx: f64,
    pub yx: f64,
    pub yy: f64,
    pub ty: f64,
}

pub const fn mv(tx: f64, ty: f64) -> Affine {
    Affine {
        xx: 1.0,
        xy: 0.0,
        tx,
        yx: 0.0,
        yy: 1.0,
        ty,
    }
}

pub const fn scl(sx: f64, sy: f64) -> Affine {
    Affine {
        xx: sx,
        xy: 0.0,
        tx: 0.0,
        yx: 0.0,
        yy: sy,
        ty: 0.0,
    }
}

pub fn rot(a: f64) -> Affine {
    let (s, c) = a.sin_cos();
    Affine {
        xx: c,
        xy: -s,
        tx: 0.0,
        yx: s,
        yy: c,
        ty: 0.0,
    }
}

impl Affine {
    pub const fn from_rows([xx, xy, tx]: [f64; 3], [yx, yy, ty]: [f64; 3]) -> Self {
        Self {
            xx,
            xy,
            tx,
            yx,
            yy,
            ty,
        }
    }

    #[must_use]
    pub const fn inverse(self) -> Self {
        let xx = self.yy;
        let xy = -self.xy;
        let tx = self.ty * self.xy - self.yy * self.tx;
        let yx = -self.yx;
        let yy = self.xx;
        let ty = self.yx * self.tx - self.ty * self.xx;
        let det = xx * yy - yx * xy;
        Self::from_rows(
            [xx / det, xy / det, tx / det],
            [yx / det, yy / det, ty / det],
        )
    }

    pub const fn is_positive_axis_aligned(self) -> bool {
        self.xy == 0.0 && self.yx == 0.0 && self.xx > 0.0 && self.yy > 0.0
    }

    #[expect(
        clippy::suspicious_operation_groupings,
        reason = "row-by-column product of two affine matrices"
    )]
    #[must_use]
    pub fn then(self, n: Self) -> Self {
        let m = self;
        Self {
            xx: n.xx * m.xx + n.xy * m.yx,
            xy: n.xx * m.xy + n.xy * m.yy,
            tx: n.xx * m.tx + n.xy * m.ty + n.tx,
            yx: n.yx * m.xx + n.yy * m.yx,
            yy: n.yx * m.xy + n.yy * m.yy,
            ty: n.yx * m.tx + n.yy * m.ty + n.ty,
        }
    }

    pub fn pt(self, x: f64, y: f64) -> Pt {
        pt(
            self.xx * x + self.xy * y + self.tx,
            self.yx * x + self.yy * y + self.ty,
        )
    }
}

pub fn rot_at(a: f64, cx: f64, cy: f64) -> Affine {
    mv(-cx, -cy).then(rot(a)).then(mv(cx, cy))
}

pub fn place(cx: f64, cy: f64, scale: f64, angle: f64) -> Affine {
    scl(scale, scale).then(rot(angle)).then(mv(cx, cy))
}

pub fn xf(s: &Shape, m: Affine) -> Shape {
    Shape {
        subs: s
            .subs
            .iter()
            .map(|sb| Subpath {
                pts: sb.pts.iter().map(|p| m.pt(p.x, p.y)).collect(),
                closed: sb.closed,
            })
            .collect(),
    }
}

pub fn deg(d: f64) -> f64 {
    d * PI / 180.0
}

pub fn closed_points(sb: &Subpath) -> Vec<Pt> {
    let mut pts = sb.pts.clone();
    if sb.closed && sb.pts.len() > 1 {
        pts.push(sb.pts[0]);
    }
    pts
}

fn ring(h: f64) -> Vec<Pt> {
    let n = usize::try_from((trunc(h * 4.0) + 8).clamp(10, 48)).unwrap_or(10);
    (0..n)
        .map(|i| {
            let a = 2.0 * PI * float(i) / float(n);
            pt(h * a.cos(), h * a.sin())
        })
        .collect()
}

fn segment_quads(pts: &[Pt], h: f64, o: &mut Shape) {
    for w in pts.windows(2) {
        let (p, q) = (w[0], w[1]);
        let l = (q.x - p.x).hypot(q.y - p.y);
        if l < 1e-6 {
            continue;
        }
        let (nx, ny) = (-(q.y - p.y) / l * h, (q.x - p.x) / l * h);
        o.subs.push(Subpath {
            closed: true,
            pts: vec![
                pt(p.x - nx, p.y - ny),
                pt(q.x - nx, q.y - ny),
                pt(q.x + nx, q.y + ny),
                pt(p.x + nx, p.y + ny),
            ],
        });
    }
}

pub fn outline(s: &Shape, w: f64, butt: bool) -> Shape {
    let h = w / 2.0;
    let ring = ring(h);
    let mut o = Shape::default();
    for sb in &s.subs {
        let pts = closed_points(sb);
        segment_quads(&pts, h, &mut o);
        let last = pts.len().saturating_sub(1);
        for (i, p) in pts.iter().enumerate() {
            let end = i == 0 || i == last;
            if (sb.closed && i == last) || (butt && !sb.closed && end) {
                continue;
            }
            o.subs.push(Subpath {
                closed: true,
                pts: ring.iter().map(|d| pt(p.x + d.x, p.y + d.y)).collect(),
            });
        }
    }
    o
}

struct Dasher {
    o: Shape,
    drawing: bool,
    left: f64,
    on: f64,
    off: f64,
}

impl Dasher {
    fn segment(&mut self, p: Pt, q: Pt) {
        let l = (q.x - p.x).hypot(q.y - p.y);
        let mut pos = 0.0;
        while l - pos > self.left {
            pos += self.left;
            let (x, y) = (p.x + (q.x - p.x) * pos / l, p.y + (q.y - p.y) * pos / l);
            if self.drawing {
                self.o.line_to(x, y);
                self.left = self.off;
            } else {
                self.o.move_to(x, y);
                self.left = self.on;
            }
            self.drawing = !self.drawing;
        }
        self.left -= l - pos;
        if self.drawing {
            self.o.line_to(q.x, q.y);
        }
    }
}

pub fn dash(s: &Shape, on: f64, off: f64) -> Shape {
    let mut d = Dasher {
        o: Shape::default(),
        drawing: true,
        left: on,
        on,
        off,
    };
    for sb in &s.subs {
        let pts = closed_points(sb);
        d.drawing = true;
        d.left = on;
        if let Some(first) = pts.first() {
            d.o.move_to(first.x, first.y);
        }
        for w in pts.windows(2) {
            d.segment(w[0], w[1]);
        }
    }
    d.o
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn cx(self) -> f64 {
        self.x + self.w / 2.0
    }

    pub fn cy(self) -> f64 {
        self.y + self.h / 2.0
    }

    pub fn right(self) -> f64 {
        self.x + self.w
    }

    pub fn bottom(self) -> f64 {
        self.y + self.h
    }

    pub fn shape(self) -> Shape {
        Shape {
            subs: vec![Subpath {
                closed: true,
                pts: vec![
                    pt(self.x, self.y),
                    pt(self.x + self.w, self.y),
                    pt(self.x + self.w, self.y + self.h),
                    pt(self.x, self.y + self.h),
                ],
            }],
        }
    }

    pub fn rrect(self, r: f64) -> Shape {
        let Self { x, y, w, h } = self;
        let r = r.min(w / 2.0).min(h / 2.0);
        if r <= 0.0 {
            return self.shape();
        }
        let mut s = Shape::default();
        let corner = |cx: f64, cy: f64, a0: f64, a1: f64| Arc {
            cx,
            cy,
            rx: r,
            ry: r,
            a0,
            a1,
        };
        s.move_to(x + r, y);
        s.line_to(x + w - r, y);
        s.arc(corner(x + w - r, y + r, -PI / 2.0, 0.0));
        s.line_to(x + w, y + h - r);
        s.arc(corner(x + w - r, y + h - r, 0.0, PI / 2.0));
        s.line_to(x + r, y + h);
        s.arc(corner(x + r, y + h - r, PI / 2.0, PI));
        s.line_to(x, y + r);
        s.arc(corner(x + r, y + r, PI, 3.0 * PI / 2.0));
        s.close();
        s
    }

    #[must_use]
    pub fn inset(self, d: f64) -> Self {
        Self::new(self.x + d, self.y + d, self.w - 2.0 * d, self.h - 2.0 * d)
    }
}

pub fn rect(x: f64, y: f64, w: f64, h: f64) -> Shape {
    Rect::new(x, y, w, h).shape()
}

pub fn ellipse(cx: f64, cy: f64, rx: f64, ry: f64) -> Shape {
    let n = curve_steps(2.0 * PI * rx.max(ry));
    let pts = (0..n)
        .map(|i| {
            let a = 2.0 * PI * float(i) / float(n);
            pt(cx + rx * a.cos(), cy + ry * a.sin())
        })
        .collect();
    Shape {
        subs: vec![Subpath { closed: true, pts }],
    }
}

pub fn circle(cx: f64, cy: f64, r: f64) -> Shape {
    ellipse(cx, cy, r, r)
}

pub fn poly(xy: &[f64]) -> Shape {
    Shape {
        subs: vec![Subpath {
            closed: true,
            pts: xy
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[x, y]| pt(x, y))
                .collect(),
        }],
    }
}

pub fn line(xy: &[f64]) -> Shape {
    let mut s = poly(xy);
    s.subs[0].closed = false;
    s
}
