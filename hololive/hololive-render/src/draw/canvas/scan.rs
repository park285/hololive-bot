use super::super::geom::{Pt, Shape};
use super::super::num::{index, narrow};
use crate::draw::image::PixelRect;

#[cfg(test)]
mod tests;

const NEARLY_ZERO: f32 = 1.0 / 4096.0;
const MAX_UNTILED_SIDE: usize = 8191;
const NONE: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Edge {
    x: i32,
    dx: i32,
    first_y: i32,
    last_y: i32,
    winding: i32,
    prev: u32,
    next: u32,
}

enum Combine {
    No,
    Partial,
    Total,
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "tiny-skia converts scaled f32 coordinates to FDot6 with a saturating cast"
)]
fn fdot6(v: f32) -> i32 {
    (v * 256.0) as i32
}

#[expect(
    clippy::cast_precision_loss,
    reason = "mask sides are bounded by MAX_UNTILED_SIDE"
)]
const fn side(n: usize) -> f32 {
    n as f32
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "tiny-skia keeps the low 32 bits of the FDot16 product"
)]
fn fdot16_mul(a: i32, b: i32) -> i32 {
    ((i64::from(a) * i64::from(b)) >> 16) as i32
}

fn fdot6_div(a: i32, b: i32) -> i32 {
    if i16::try_from(a).is_ok() {
        a.wrapping_shl(16) / b
    } else {
        let v = (i64::from(a) << 16) / i64::from(b);
        i32::try_from(v.clamp(i64::from(i32::MIN), i64::from(i32::MAX))).unwrap_or_default()
    }
}

impl Edge {
    fn line(p0: [f32; 2], p1: [f32; 2]) -> Option<Self> {
        let (a, b) = (p0.map(fdot6), p1.map(fdot6));
        let (winding, [x0, y0], [x1, y1]) = if a[1] > b[1] { (-1, b, a) } else { (1, a, b) };
        let top = (y0 + 32) >> 6;
        let bottom = (y1 + 32) >> 6;
        if top == bottom {
            return None;
        }
        let slope = fdot6_div(x1 - x0, y1 - y0);
        let dy = top.wrapping_shl(6) + 32 - y0;
        Some(Self {
            x: (x0 + fdot16_mul(slope, dy)).wrapping_shl(10),
            dx: slope,
            first_y: top,
            last_y: bottom - 1,
            winding,
            prev: NONE,
            next: NONE,
        })
    }

    const fn sentinel(x: i32, first_y: i32) -> Self {
        Self {
            x,
            dx: 0,
            first_y,
            last_y: 0,
            winding: 0,
            prev: NONE,
            next: NONE,
        }
    }

    const fn combine(&mut self, edge: &Self) -> Combine {
        if self.dx != 0 || edge.x != self.x {
            return Combine::No;
        }
        if edge.winding == self.winding {
            return if edge.last_y + 1 == self.first_y {
                self.first_y = edge.first_y;
                Combine::Partial
            } else if edge.first_y == self.last_y + 1 {
                self.last_y = edge.last_y;
                Combine::Partial
            } else {
                Combine::No
            };
        }
        if edge.first_y == self.first_y {
            return if edge.last_y == self.last_y {
                Combine::Total
            } else if edge.last_y < self.last_y {
                self.first_y = edge.last_y + 1;
                Combine::Partial
            } else {
                self.first_y = self.last_y + 1;
                self.last_y = edge.last_y;
                self.winding = edge.winding;
                Combine::Partial
            };
        }
        if edge.last_y == self.last_y {
            if edge.first_y > self.first_y {
                self.last_y = edge.first_y - 1;
            } else {
                self.last_y = self.first_y - 1;
                self.first_y = edge.first_y;
                self.winding = edge.winding;
            }
            return Combine::Partial;
        }
        Combine::No
    }
}

fn push(edges: &mut Vec<Edge>, p0: [f32; 2], p1: [f32; 2]) {
    let Some(edge) = Edge::line(p0, p1) else {
        return;
    };
    let combine = match edges.last_mut() {
        Some(last) if edge.dx == 0 => last.combine(&edge),
        _ => Combine::No,
    };
    match combine {
        Combine::Total => {
            edges.pop();
        }
        Combine::Partial => {}
        Combine::No => edges.push(edge),
    }
}

struct List(Vec<Edge>);

impl List {
    fn at(&self, i: u32) -> &Edge {
        &self.0[i as usize]
    }

    fn at_mut(&mut self, i: u32) -> &mut Edge {
        &mut self.0[i as usize]
    }

    fn remove(&mut self, i: u32) {
        let (prev, next) = (self.at(i).prev, self.at(i).next);
        self.at_mut(prev).next = next;
        self.at_mut(next).prev = prev;
    }

    fn insert_after(&mut self, i: u32, after: u32) {
        let next = self.at(after).next;
        let edge = self.at_mut(i);
        edge.prev = after;
        edge.next = next;
        self.at_mut(next).prev = i;
        self.at_mut(after).next = i;
    }

    fn backward_insert(&mut self, i: u32) {
        let x = self.at(i).x;
        let mut prev = self.at(i).prev;
        while prev != 0 && self.at(prev).x > x {
            prev = self.at(prev).prev;
        }
        if self.at(prev).next != i {
            self.remove(i);
            self.insert_after(i, prev);
        }
    }

    fn insert_start(&self, mut prev: u32, x: i32) -> u32 {
        while self.at(prev).prev != NONE {
            prev = self.at(prev).prev;
            if self.at(prev).x <= x {
                break;
            }
        }
        prev
    }

    fn slot(&self, mut start: u32, new: u32) -> (u32, bool) {
        loop {
            let after = self.at(start).next;
            if after == new {
                return (start, true);
            }
            if self.at(after).x >= self.at(new).x {
                return (start, false);
            }
            start = after;
        }
    }

    fn insert_new(&mut self, mut new: u32, y: i32) {
        if self.at(new).first_y != y {
            return;
        }
        let prev = self.at(new).prev;
        if self.at(prev).x <= self.at(new).x {
            return;
        }
        let mut start = self.insert_start(prev, self.at(new).x);
        while self.at(new).first_y == y {
            let next = self.at(new).next;
            let (after, linked) = self.slot(start, new);
            if !linked {
                self.remove(new);
                self.insert_after(new, after);
            }
            start = new;
            new = next;
        }
    }

    fn step(&mut self, i: u32, y: i32, prev_x: i32) -> i32 {
        let edge = *self.at(i);
        if edge.last_y == y {
            self.remove(i);
            return prev_x;
        }
        let x = edge.x.wrapping_add(edge.dx);
        self.at_mut(i).x = x;
        if x < prev_x {
            self.backward_insert(i);
            return prev_x;
        }
        x
    }
}

struct Rows<'a> {
    buf: &'a mut [u8],
    stride: usize,
    left: usize,
    width: usize,
    super_left: u32,
}

const fn runs(x: u32, stop: u32) -> (u32, u32, u32) {
    let (fb, fe) = (x & 3, stop & 3);
    match (stop >> 2) - (x >> 2) {
        0 => (fe - fb, 0, 0),
        d if fb == 0 => (0, d, fe),
        d => (4 - fb, d - 1, fe),
    }
}

fn add(row: &mut [u8], at: usize, partial: u32) -> Option<()> {
    if partial != 0 {
        let p = row.get_mut(at)?;
        *p = p.saturating_add(u8::try_from(partial << 4).ok()?);
    }
    Some(())
}

impl Rows<'_> {
    fn blit(&mut self, x: u32, y: u32, width: u32) -> Option<()> {
        let x = x.checked_sub(self.super_left)?;
        let (fb, n, fe) = runs(x, x.checked_add(width)?);
        let full = 64 - u8::from(y & 3 == 3);
        let start = (y >> 2) as usize * self.stride + self.left;
        let row = &mut self.buf[start..start + self.width];
        let first = (x >> 2) as usize;
        let body = first + usize::from(fb != 0);
        let end = body + n as usize;
        add(row, first, fb)?;
        for p in row.get_mut(body..end)? {
            *p = p.saturating_add(full);
        }
        add(row, end, fe)
    }

    fn span(&mut self, left: u32, y: u32, right: u32) -> Option<()> {
        match right.checked_sub(left)? {
            0 => Some(()),
            width => self.blit(left, y, width),
        }
    }
}

fn walk_row(list: &mut List, rows: &mut Rows<'_>, y: i32, right: u32) -> Option<u32> {
    let sub = u32::try_from(y).ok()?;
    let (mut winding, mut left) = (0, 0);
    let mut prev_x = list.at(0).x;
    let mut i = list.at(0).next;
    while list.at(i).first_y <= y {
        let edge = *list.at(i);
        let x = u32::try_from(edge.x.wrapping_add(0x8000) >> 16).ok()?;
        if winding == 0 {
            left = x;
        }
        winding += edge.winding;
        if winding == 0 {
            rows.span(left, sub, x)?;
        }
        prev_x = list.step(i, y, prev_x);
        i = edge.next;
    }
    if winding != 0 {
        rows.span(left, sub, right)?;
    }
    Some(i)
}

fn walk(list: &mut List, rows: &mut Rows<'_>, span: (i32, i32), right: u32) -> Option<()> {
    let mut y = span.0;
    loop {
        let next = walk_row(list, rows, y, right)?;
        y += 1;
        if y >= span.1 {
            return Some(());
        }
        list.insert_new(next, y);
    }
}

pub(super) enum Scan {
    Drawn,
    Unsupported,
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "bounds were checked to lie within the mask, whose sides fit MAX_UNTILED_SIDE"
)]
const fn whole(v: f32) -> usize {
    v as usize
}

fn paths(shape: &Shape) -> impl Iterator<Item = &[Pt]> {
    shape
        .subs
        .iter()
        .map(|path| path.pts.as_slice())
        .filter(|pts| pts.len() >= 2)
}

fn bounds(
    shape: &Shape,
    point: impl Fn(&Pt) -> [f32; 2],
    size: (usize, usize),
) -> Result<[f32; 4], Scan> {
    let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
    for [x, y] in paths(shape).flatten().map(point) {
        if !x.is_finite() || !y.is_finite() {
            return Err(Scan::Unsupported);
        }
        lo = [lo[0].min(x), lo[1].min(y)];
        hi = [hi[0].max(x), hi[1].max(y)];
    }
    if hi[0] - lo[0] <= NEARLY_ZERO || hi[1] - lo[1] <= NEARLY_ZERO {
        return Err(Scan::Drawn);
    }
    let b = [lo[0].floor(), lo[1].floor(), hi[0].ceil(), hi[1].ceil()];
    if b[0] < 0.0 || b[1] < 0.0 || b[2] > side(size.0) || b[3] > side(size.1) {
        return Err(Scan::Unsupported);
    }
    Ok(b)
}

fn edges(shape: &Shape, point: impl Fn(&Pt) -> [f32; 2]) -> Option<List> {
    let mut edges = Vec::new();
    let mut pts = Vec::new();
    for path in paths(shape) {
        pts.clear();
        pts.extend(path.iter().map(&point));
        for &[from, to] in pts.array_windows() {
            push(&mut edges, from, to);
        }
        push(&mut edges, pts[pts.len() - 1], pts[0]);
    }
    if edges.len() < 2 {
        return None;
    }
    edges.sort_by_key(|e| (e.first_y, e.x));
    edges.insert(0, Edge::sentinel(i32::MIN, i32::MIN));
    edges.push(Edge::sentinel(0, i32::MAX));
    let last = u32::try_from(edges.len() - 1).unwrap_or(NONE);
    for (i, e) in (0..).zip(edges.iter_mut()) {
        e.prev = if i == 0 { NONE } else { i - 1 };
        e.next = if i == last { NONE } else { i + 1 };
    }
    Some(List(edges))
}

pub(super) fn fill(scale: f64, shape: &Shape, r: PixelRect, buf: &mut [u8]) -> Scan {
    let size = (index(r.width()), index(r.height()));
    if size.0 > MAX_UNTILED_SIDE || size.1 > MAX_UNTILED_SIDE {
        return Scan::Unsupported;
    }
    let origin = (f64::from(r.x0), f64::from(r.y0));
    let point = |p: &Pt| {
        [
            narrow(p.x * scale - origin.0),
            narrow(p.y * scale - origin.1),
        ]
    };
    let [left, top, right, bottom] = match bounds(shape, point, size) {
        Ok(b) => b,
        Err(scan) => return scan,
    };
    let Some(mut list) = edges(shape, point) else {
        return Scan::Drawn;
    };
    let left = whole(left);
    let mut rows = Rows {
        buf,
        stride: size.0,
        left,
        width: whole(right) - left,
        super_left: u32::try_from(left << 2).unwrap_or(u32::MAX),
    };
    let span = (
        i32::try_from(whole(top) << 2).unwrap_or(i32::MAX),
        i32::try_from(whole(bottom) << 2).unwrap_or(i32::MAX),
    );
    let right = u32::try_from(size.0 << 2).unwrap_or(u32::MAX);
    if walk(&mut list, &mut rows, span, right).is_none() {
        rows.buf.fill(0);
        return Scan::Unsupported;
    }
    Scan::Drawn
}
