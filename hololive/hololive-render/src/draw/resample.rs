use super::image::{IRect, Image};
use super::num::{ceil, float, floor, index, trunc};

const SUPPORT: f64 = 2.0;

fn catmull_rom(t: f64) -> f64 {
    if t < 1.0 {
        (1.5 * t - 2.5) * t * t + 1.0
    } else {
        ((-0.5 * t + 2.5) * t - 4.0) * t + 2.0
    }
}

struct Source {
    i: usize,
    j: usize,
    inv: f64,
    inv_ffff: f64,
}

struct Contrib {
    coord: usize,
    weight: f64,
}

struct Distrib {
    sources: Vec<Source>,
    contribs: Vec<Contrib>,
}

fn distrib(dw: i32, sw: i32) -> Distrib {
    let scale = f64::from(sw) / f64::from(dw);
    let (half, arg_scale) = if scale > 1.0 {
        (SUPPORT * scale, 1.0 / scale)
    } else {
        (SUPPORT, 1.0)
    };
    let mut sources = Vec::with_capacity(index(dw));
    let mut contribs = Vec::new();
    for x in 0..dw {
        let center = (f64::from(x) + 0.5) * scale - 0.5;
        let i = floor(center - half).max(0);
        let mut j = ceil(center + half);
        if j > sw {
            j = sw.max(i);
        }
        let start = contribs.len();
        let mut total = 0.0;
        for coord in i..j {
            let t = ((center - f64::from(coord)) * arg_scale).abs();
            if t >= SUPPORT {
                continue;
            }
            let weight = catmull_rom(t);
            if weight == 0.0 {
                continue;
            }
            total += weight;
            contribs.push(Contrib {
                coord: index(coord),
                weight,
            });
        }
        let inv = 1.0 / total;
        sources.push(Source {
            i: start,
            j: contribs.len(),
            inv,
            inv_ffff: inv / 65535.0,
        });
    }
    Distrib { sources, contribs }
}

fn fill_horizontal_row(src: &Image, hz: &Distrib, y: usize, out: &mut [[f64; 4]]) {
    let row = &src.pix[y * src.stride()..];
    for (dst, s) in out.iter_mut().zip(&hz.sources) {
        let mut p = [0.0; 4];
        for c in &hz.contribs[s.i..s.j] {
            let o = c.coord * 4;
            for (k, v) in p.iter_mut().enumerate() {
                *v += f64::from(u32::from(row[o + k]) * 0x101) * c.weight;
            }
        }
        *dst = p.map(|v| v * s.inv_ffff);
    }
}

fn ring_capacity(vt: &Distrib) -> usize {
    vt.sources
        .iter()
        .filter_map(|s| {
            let span = &vt.contribs[s.i..s.j];
            Some(span.last()?.coord - span.first()?.coord + 1)
        })
        .max()
        .unwrap_or(1)
}

fn ftou(f: f64) -> u8 {
    let i = trunc(65535.0 * f + 0.5).clamp(0, 0xffff);
    u16::try_from(i).unwrap_or(0).to_be_bytes()[0]
}

fn store(d: &mut [u8], p: [f64; 4], inv: f64) {
    let pa = p[3];
    for (k, c) in d.iter_mut().take(4).enumerate() {
        *c = ftou(p[k].min(pa) * inv);
    }
}

fn accumulate_row(row_acc: &mut [[f64; 4]], ring_row: &[[f64; 4]], weight: f64) {
    for (acc, px) in row_acc.iter_mut().zip(ring_row) {
        acc[0] += px[0] * weight;
        acc[1] += px[1] * weight;
        acc[2] += px[2] * weight;
        acc[3] += px[3] * weight;
    }
}

pub fn downscale(src: &Image, w: usize, h: usize) -> Image {
    let mut dst = Image::sized(w, h);
    let hz = distrib(dst.rect.dx(), src.rect.dx());
    let vt = distrib(dst.rect.dy(), src.rect.dy());
    let ring_rows = ring_capacity(&vt);
    let mut ring = vec![[0.0; 4]; ring_rows * w];
    let mut row_acc = vec![[0.0; 4]; w];
    let mut computed_until = 0usize;
    let dst_stride = dst.stride();
    for (dy, s) in vt.sources.iter().enumerate() {
        let span = &vt.contribs[s.i..s.j];
        if let (Some(first), Some(last)) = (span.first(), span.last()) {
            computed_until = computed_until.max(first.coord);
            while computed_until <= last.coord {
                let slot = computed_until % ring_rows;
                let out_row = &mut ring[slot * w..(slot + 1) * w];
                fill_horizontal_row(src, &hz, computed_until, out_row);
                computed_until += 1;
            }
        }
        row_acc.fill([0.0; 4]);
        for c in span {
            let src_slot = (c.coord % ring_rows) * w;
            accumulate_row(&mut row_acc, &ring[src_slot..src_slot + w], c.weight);
        }
        let dst_row = &mut dst.pix[dy * dst_stride..dy * dst_stride + w * 4];
        for (px_out, p) in dst_row.as_chunks_mut::<4>().0.iter_mut().zip(&row_acc) {
            store(px_out, *p, s.inv);
        }
    }
    dst
}

fn sample(src: &Image, sx: i32, sy: i32) -> [f64; 4] {
    let o = index(sy) * src.stride() + index(sx) * 4;
    [0, 1, 2, 3].map(|k| f64::from(u32::from(src.pix[o + k]) * 0x101))
}

fn lerp(a: [f64; 4], b: [f64; 4], f0: f64, f1: f64) -> [f64; 4] {
    [0, 1, 2, 3].map(|k| f1 * a[k] + f0 * b[k])
}

struct Axis {
    s0: i32,
    s1: i32,
    f0: f64,
    f1: f64,
}

fn axis(d: i32, scale: f64, n: i32) -> Axis {
    let s = (f64::from(d) + 0.5) * scale - 0.5;
    let s0 = trunc(s);
    let f0 = s - f64::from(s0);
    if s < 0.0 {
        Axis {
            s0: 0,
            s1: 0,
            f0: 0.0,
            f1: 1.0,
        }
    } else if s0 + 1 > n - 1 {
        Axis {
            s0: n - 1,
            s1: n - 1,
            f0: 1.0,
            f1: 0.0,
        }
    } else {
        Axis {
            s0,
            s1: s0 + 1,
            f0,
            f1: 1.0 - f0,
        }
    }
}

pub fn approx_bilinear(dst: &mut Image, src: &Image) {
    let (sw, sh) = (src.rect.dx(), src.rect.dy());
    let (dw, dh) = (dst.rect.dx(), dst.rect.dy());
    let yscale = f64::from(sh) / f64::from(dh);
    let xscale = f64::from(sw) / f64::from(dw);
    let stride = dst.stride();
    for dy in 0..dh {
        let ay = axis(dy, yscale, sh);
        for dx in 0..dw {
            let ax = axis(dx, xscale, sw);
            let top = lerp(
                sample(src, ax.s0, ay.s0),
                sample(src, ax.s1, ay.s0),
                ax.f0,
                ax.f1,
            );
            let bot = lerp(
                sample(src, ax.s0, ay.s1),
                sample(src, ax.s1, ay.s1),
                ax.f0,
                ax.f1,
            );
            let p = lerp(top, bot, ay.f0, ay.f1);
            let o = index(dy) * stride + index(dx) * 4;
            for (k, c) in dst.pix[o..o + 4].iter_mut().enumerate() {
                *c = u32::try_from(trunc(p[k]).max(0)).unwrap_or(0).to_be_bytes()[2];
            }
        }
    }
}

#[derive(Clone, Copy)]
pub struct Aff3(pub [f64; 6]);

fn transform_rect(m: &Aff3, sr: IRect) -> IRect {
    let m = m.0;
    let corners = [
        (sr.x0, sr.y0),
        (sr.x1, sr.y0),
        (sr.x0, sr.y1),
        (sr.x1, sr.y1),
    ];
    let mut dr = IRect::default();
    for (i, &(px, py)) in corners.iter().enumerate() {
        let (sx, sy) = (f64::from(px), f64::from(py));
        let dx = floor(m[0] * sx + m[1] * sy + m[2]);
        let dy = floor(m[3] * sx + m[4] * sy + m[5]);
        if i == 0 {
            dr = IRect::new(dx, dy, dx + 1, dy + 1);
            continue;
        }
        dr.x0 = dr.x0.min(dx);
        dr.x1 = dr.x1.max(dx + 1);
        dr.y0 = dr.y0.min(dy);
        dr.y1 = dr.y1.max(dy + 1);
    }
    dr
}

fn invert(m: &Aff3) -> Aff3 {
    let m = m.0;
    let m00 = m[4];
    let m01 = -m[1];
    let m02 = m[5] * m[1] - m[4] * m[2];
    let m10 = -m[3];
    let m11 = m[0];
    let m12 = m[3] * m[2] - m[5] * m[0];
    let det = m00 * m11 - m10 * m01;
    Aff3([
        m00 / det,
        m01 / det,
        m02 / det,
        m10 / det,
        m11 / det,
        m12 / det,
    ])
}

struct Kernel1 {
    lo: i32,
    weights: Vec<f64>,
}

impl Kernel1 {
    const fn new() -> Self {
        Self {
            lo: 0,
            weights: Vec::new(),
        }
    }

    fn fill(&mut self, s: f64, scale: f64, bounds: (i32, i32)) {
        let (lo, hi) = bounds;
        let (half, arg) = if scale > 1.0 {
            (SUPPORT * scale, 1.0 / scale)
        } else {
            (SUPPORT, 1.0)
        };
        let i = floor(s - half).max(lo);
        let j = ceil(s + half).min(hi);
        self.lo = i;
        self.weights.clear();
        self.weights.extend((i..j).map(|k| {
            let t = ((s - f64::from(k)) * arg).abs();
            if t < SUPPORT { catmull_rom(t) } else { 0.0 }
        }));
        let total: f64 = self.weights.iter().sum();
        for w in &mut self.weights {
            *w /= total;
        }
    }
}

fn convolve(src: &Image, kx: &Kernel1, ky: &Kernel1) -> [f64; 4] {
    let mut p = [0.0; 4];
    for (yi, &yw) in ky.weights.iter().enumerate() {
        if yw == 0.0 {
            continue;
        }
        let y = ky.lo + trunc(float(yi));
        for (xi, &xw) in kx.weights.iter().enumerate() {
            let w = xw * yw;
            if w == 0.0 {
                continue;
            }
            let o = src.offset(kx.lo + trunc(float(xi)), y);
            for (k, v) in p.iter_mut().enumerate() {
                *v += f64::from(u32::from(src.pix[o + k]) * 0x101) * w;
            }
        }
    }
    p
}

fn fffftou(f: f64) -> u8 {
    let i = trunc(f + 0.5).clamp(0, 0xffff);
    u16::try_from(i).unwrap_or(0).to_be_bytes()[0]
}

struct ColPlan {
    cols: Vec<ColKernel>,
    weights: Vec<f64>,
}

struct RowPlan {
    rows: Vec<RowKernel>,
    weights: Vec<f64>,
    ring_rows: usize,
}

fn transform_row_fast(src: &Image, sy: i32, plan: &ColPlan, out: &mut [[f64; 4]]) {
    let base = src.offset(0, sy);
    let pix = &src.pix;
    for (dst, col) in out.iter_mut().zip(&plan.cols) {
        if !col.active {
            continue;
        }
        let mut p = [0.0; 4];
        let mut o = base + index(col.x_lo - src.rect.x0) * 4;
        for &w in &plan.weights[col.w0..col.w1] {
            p[0] += f64::from(pix[o]) * w;
            p[1] += f64::from(pix[o + 1]) * w;
            p[2] += f64::from(pix[o + 2]) * w;
            p[3] += f64::from(pix[o + 3]) * w;
            o += 4;
        }
        *dst = p;
    }
}

struct ColKernel {
    active: bool,
    x_lo: i32,
    w0: usize,
    w1: usize,
}

struct RowKernel {
    active: bool,
    y_lo: i32,
    w0: usize,
    w1: usize,
}

fn fill_axis_weights(
    s: f64,
    scale: f64,
    bounds: (i32, i32),
    out_weights: &mut Vec<f64>,
) -> (i32, usize, usize) {
    let (lo, hi) = bounds;
    let (half, arg) = if scale > 1.0 {
        (SUPPORT * scale, 1.0 / scale)
    } else {
        (SUPPORT, 1.0)
    };
    let i = floor(s - half).max(lo);
    let j = ceil(s + half).min(hi);
    let w0 = out_weights.len();
    out_weights.extend((i..j).map(|k| {
        let t = ((s - f64::from(k)) * arg).abs();
        if t < SUPPORT { catmull_rom(t) } else { 0.0 }
    }));
    let w1 = out_weights.len();
    let total: f64 = out_weights[w0..w1].iter().sum();
    for w in &mut out_weights[w0..w1] {
        *w /= total;
    }
    (i, w0, w1)
}

fn build_col_kernels(sr: IRect, adr: IRect, d2s: &[f64; 6], bx: i32) -> ColPlan {
    let xscale = d2s[0].abs();
    let dw = index(adr.dx());
    let mut cols = Vec::with_capacity(dw);
    let mut weights = Vec::new();
    for x in adr.x0..adr.x1 {
        let sx = d2s[0] * (f64::from(x) + 0.5) + d2s[2];
        let ix = trunc(sx) + bx;
        if ix < sr.x0 || ix >= sr.x1 {
            cols.push(ColKernel {
                active: false,
                x_lo: 0,
                w0: 0,
                w1: 0,
            });
            continue;
        }
        let (x_lo, w0, w1) = fill_axis_weights(
            sx + f64::from(bx) - 0.5,
            xscale,
            (sr.x0, sr.x1),
            &mut weights,
        );
        cols.push(ColKernel {
            active: true,
            x_lo,
            w0,
            w1,
        });
    }
    ColPlan { cols, weights }
}

fn build_row_kernels(sr: IRect, adr: IRect, d2s: &[f64; 6], by: i32) -> RowPlan {
    let yscale = d2s[4].abs();
    let dh = index(adr.dy());
    let mut rows = Vec::with_capacity(dh);
    let mut weights = Vec::new();
    let mut ring_rows = 1usize;
    for y in adr.y0..adr.y1 {
        let sy = d2s[4] * (f64::from(y) + 0.5) + d2s[5];
        let iy = trunc(sy) + by;
        if iy < sr.y0 || iy >= sr.y1 {
            rows.push(RowKernel {
                active: false,
                y_lo: 0,
                w0: 0,
                w1: 0,
            });
            continue;
        }
        let (y_lo, w0, w1) = fill_axis_weights(
            sy + f64::from(by) - 0.5,
            yscale,
            (sr.y0, sr.y1),
            &mut weights,
        );
        ring_rows = ring_rows.max(w1 - w0);
        rows.push(RowKernel {
            active: true,
            y_lo,
            w0,
            w1,
        });
    }
    RowPlan {
        rows,
        weights,
        ring_rows,
    }
}

fn store_separable_row(dst_row: &mut [u8], cols: &[ColKernel], row_acc: &[[f64; 4]]) {
    for ((px_out, col), p) in dst_row
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(cols)
        .zip(row_acc)
    {
        if !col.active {
            continue;
        }
        let pa = p[3] * 257.0;
        for (c, &v) in px_out.iter_mut().zip(p) {
            *c = fffftou((v * 257.0).min(pa));
        }
    }
}

struct InvTransform {
    m: [f64; 6],
    bx: i32,
    by: i32,
}

struct SepRing {
    ring: Vec<[f64; 4]>,
    row_acc: Vec<[f64; 4]>,
    next_sy: i32,
    ring_rows: usize,
    sr_y0: i32,
}

impl SepRing {
    fn new(sr_y0: i32, ring_rows: usize, dw: usize) -> Self {
        Self {
            ring: vec![[0.0; 4]; ring_rows * dw],
            row_acc: vec![[0.0; 4]; dw],
            next_sy: sr_y0,
            ring_rows,
            sr_y0,
        }
    }

    fn fill(&mut self, src: &Image, rk: &RowKernel, plan: &ColPlan) {
        let dw = plan.cols.len();
        let span_len = i32::try_from(rk.w1 - rk.w0).unwrap_or(0);
        let last_sy = rk.y_lo + span_len - 1;
        self.next_sy = self.next_sy.max(rk.y_lo);
        while self.next_sy <= last_sy {
            let slot = usize::try_from(self.next_sy - self.sr_y0).unwrap_or(0) % self.ring_rows;
            transform_row_fast(
                src,
                self.next_sy,
                plan,
                &mut self.ring[slot * dw..(slot + 1) * dw],
            );
            self.next_sy += 1;
        }
    }

    fn blend(&mut self, rk: &RowKernel, plan: &RowPlan) {
        let dw = self.row_acc.len();
        self.row_acc.fill([0.0; 4]);
        for (yi, &yw) in plan.weights[rk.w0..rk.w1].iter().enumerate() {
            if yw == 0.0 {
                continue;
            }
            let sy = rk.y_lo + i32::try_from(yi).unwrap_or(0);
            let slot = usize::try_from(sy - self.sr_y0).unwrap_or(0) % self.ring_rows;
            accumulate_row(
                &mut self.row_acc,
                &self.ring[slot * dw..(slot + 1) * dw],
                yw,
            );
        }
    }
}

fn transform_separable(dst: &mut Image, src: &Image, adr: IRect, inv: &InvTransform) {
    let sr = src.rect;
    let col_plan = build_col_kernels(sr, adr, &inv.m, inv.bx);
    let row_plan = build_row_kernels(sr, adr, &inv.m, inv.by);
    let dw = col_plan.cols.len();
    let mut state = SepRing::new(sr.y0, row_plan.ring_rows, dw);
    let stride = dst.stride();
    let mut d_off = dst.offset(adr.x0, adr.y0);
    for rk in &row_plan.rows {
        if rk.active {
            state.fill(src, rk, &col_plan);
            state.blend(rk, &row_plan);
            store_separable_row(
                &mut dst.pix[d_off..d_off + dw * 4],
                &col_plan.cols,
                &state.row_acc,
            );
        }
        d_off += stride;
    }
}

fn transform_2d(dst: &mut Image, src: &Image, adr: IRect, inv: &InvTransform) {
    let sr = src.rect;
    let (m, bx, by) = (&inv.m, inv.bx, inv.by);
    let xscale = m[0].abs().max(m[1].abs());
    let yscale = m[3].abs().max(m[4].abs());
    let mut kx = Kernel1::new();
    let mut ky = Kernel1::new();
    for y in adr.y0..adr.y1 {
        let dyf = f64::from(y) + 0.5;
        for x in adr.x0..adr.x1 {
            let dxf = f64::from(x) + 0.5;
            let sx = m[0] * dxf + m[1] * dyf + m[2];
            let sy = m[3] * dxf + m[4] * dyf + m[5];
            if !sr.contains(trunc(sx) + bx, trunc(sy) + by) {
                continue;
            }
            kx.fill(sx + f64::from(bx) - 0.5, xscale, (sr.x0, sr.x1));
            ky.fill(sy + f64::from(by) - 0.5, yscale, (sr.y0, sr.y1));
            let p = convolve(src, &kx, &ky);
            let pa = p[3];
            let o = dst.offset(x, y);
            for (k, c) in dst.pix[o..o + 4].iter_mut().enumerate() {
                *c = fffftou(p[k].min(pa));
            }
        }
    }
}

pub fn transform(dst: &mut Image, s2d: &Aff3, src: &Image) {
    let sr = src.rect;
    let dr = transform_rect(s2d, sr);
    let adr = dst.rect.intersect(dr);
    if adr.empty() || sr.empty() {
        return;
    }
    let mut d2s = invert(s2d);
    let bias = transform_rect(&d2s, adr);
    let (bx, by) = (bias.x0 - 1, bias.y0 - 1);
    d2s.0[2] -= f64::from(bx);
    d2s.0[5] -= f64::from(by);
    let inv = InvTransform { m: d2s.0, bx, by };
    if inv.m[1] == 0.0 && inv.m[3] == 0.0 && inv.m[0] > 0.0 && inv.m[4] > 0.0 {
        transform_separable(dst, src, adr, &inv);
    } else {
        transform_2d(dst, src, adr, &inv);
    }
}
