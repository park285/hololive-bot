pub mod candy;
pub mod chalkboard;
pub mod dream_spark;
pub mod editorial;
pub mod labcoat;
pub mod morning;

use std::f64::consts::PI;

use hololive_render::Photo;
use hololive_render::draw::canvas::Canvas;
use hololive_render::draw::color::{Rgba, hex, mix, rgba};
use hololive_render::draw::geom::{
    Arc, Pt, Rect, Shape, circle, dash, deg, ellipse, line, place, poly, pt, rect, xf,
};
use hololive_render::draw::num::{float, index, trunc};
use hololive_render::draw::text::{Face, Label, Txt, left, right, txt};

use super::card::Status;
use super::layout::{
    OffInks, RowStyle, Spec, TimeKind, TitleBlock, chip_gap, layout_off, mark_band, strike,
    text_struck, time_label,
};
use super::prepare::{Day, Slot};
use super::shapes::{Pose, heart};
use super::smartrows::{Cell, MeasuredSlot, fit_rows};

pub const HASHTAG: &str = "#こより実験中";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TimeMode {
    TypoOnly,
    Chalk,
    MinimalRule(Rgba),
}

#[derive(Clone, Copy)]
pub enum TagMode {
    Bracket { fg: Rgba },
    BoldText { fg: Rgba, dot: Rgba },
}

#[derive(Clone, Copy)]
pub struct SlotPalette {
    pub ink: Rgba,
    pub sub: Rgba,
    pub muted: Rgba,
    pub time_fg: Rgba,
    pub unsure_fg: Rgba,
    pub unsure_line: Rgba,
    pub changed_bg: Rgba,
    pub changed_fg: Rgba,
    pub time_mode: TimeMode,
    pub tag_mode: TagMode,
    pub mark: Rgba,
    pub sep: Rgba,
    pub sep_solid: bool,
}

#[derive(Clone, Copy)]
pub struct RowCtx {
    pub k: f64,
    pub time_x: f64,
    pub time_w: f64,
    pub title_x: f64,
    pub right: f64,
}

#[derive(Clone, Copy)]
pub struct KokoroInks {
    pub line: Rgba,
    pub body: Rgba,
    pub ear: Rgba,
    pub eye: Rgba,
    pub blush: Rgba,
}

#[derive(Clone, Copy)]
pub struct StickerLayer {
    pub col: Rgba,
    pub stroke: f64,
    pub offset: Pt,
}

pub fn hex_ring(cx: f64, cy: f64, r: f64, rot_deg: f64) -> Shape {
    let mut coords = [0.0; 12];
    for i in 0..6usize {
        let a = deg(rot_deg + float(i) * 60.0);
        coords[i * 2] = cx + r * a.cos();
        coords[i * 2 + 1] = cy + r * a.sin();
    }
    poly(&coords)
}

pub fn benzene_ring(c: &mut Canvas<'_>, p: Pose, col: Rgba, sw: f64) {
    let m = place(p.x, p.y, 1.0, p.angle);
    let r = p.size;
    c.stroke(&xf(&hex_ring(0.0, 0.0, r, 30.0), m), sw, col);
    c.stroke(&xf(&circle(0.0, 0.0, r * 0.56), m), sw * 0.78, col);
}

pub fn chalk_stroke(c: &mut Canvas<'_>, seg: (Pt, Pt), pen: (f64, Rgba)) {
    let ((a, b), (width, col)) = (seg, pen);
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len = dx.hypot(dy);
    if len < 1.0 {
        return;
    }
    let (nx, ny) = (-dy / len, dx / len);
    let count = index(trunc((len / 44.0).clamp(4.0, 26.0).round()));
    let mut main = Shape::default();
    let mut dust = Shape::default();
    let seed = (a.x * 0.13 + a.y * 0.29 + b.x * 0.07).sin();
    for i in 0..=count {
        let t = float(i) / float(count);
        let taper = (t * PI).sin();
        let wob = ((t * 5.7 + seed * 4.0).sin() * 0.65 + (t * 13.3 + seed).cos() * 0.28) * taper;
        let px = a.x + dx * t + nx * wob;
        let py = a.y + dy * t + ny * wob;
        if i == 0 {
            main.move_to(px, py);
            dust.move_to(px + 0.8, py + 0.7);
        } else {
            main.line_to(px, py);
            dust.line_to(px + 0.8, py + 0.7);
        }
    }
    let dust_col = mix(Rgba::default(), col, 0.32);
    c.stroke(&dust, width * 0.65, dust_col);
    c.stroke(&main, width, col);
}

pub fn chalk_wave(c: &mut Canvas<'_>, span: (f64, f64, f64), pen: (f64, Rgba)) {
    let (x0, x1, y) = span;
    let width = (x1 - x0).max(8.0);
    let n = index(trunc((width / 14.0).clamp(3.0, 12.0).round()));
    let step = width / float(n);
    let mut s = Shape::default();
    s.move_to(x0, y);
    for i in 0..n {
        let sx = x0 + float(i) * step;
        let ex = sx + step;
        let dy = if i % 2 == 0 { -2.2 } else { 2.2 };
        s.quad_to(pt(f64::midpoint(sx, ex), y + dy), pt(ex, y));
    }
    c.stroke(&s, pen.0, pen.1);
}

pub fn wave_top(span: (f64, f64, f64), y_wave: f64, amp: f64, periods: usize) -> Shape {
    let (x0, x1, y_top) = span;
    let step = (x1 - x0) / float(periods);
    let mut s = Shape::default();
    s.move_to(x0, y_top);
    s.line_to(x1, y_top);
    s.line_to(x1, y_wave);
    for k in 0..periods {
        let sx = x1 - float(k) * step;
        let ex = sx - step;
        let mx = f64::midpoint(sx, ex);
        let cy = y_wave + if k % 2 == 0 { amp } else { -amp * 0.72 };
        s.quad_to(pt(mx, cy), pt(ex, y_wave));
    }
    s.close();
    s
}

fn tube_body(half_w: f64, top: f64, bot: f64) -> Shape {
    let mut s = Shape::default();
    s.move_to(-half_w, top);
    s.line_to(-half_w, bot);
    s.arc(Arc {
        cx: 0.0,
        cy: bot,
        rx: half_w,
        ry: half_w,
        a0: PI,
        a1: 0.0,
    });
    s.line_to(half_w, top);
    s.close();
    s
}

pub fn isw_test_tube(c: &mut Canvas<'_>, p: Pose, liquid: Rgba, outline: Rgba) {
    let m = p.affine();
    let glass = xf(&tube_body(11.0, -28.0, 22.0), m);
    c.fill(&glass, hex(0xFFFFFF));
    c.fill(&xf(&tube_body(8.5, -2.0, 21.5), m), liquid);
    c.fill(&xf(&circle(-2.5, 14.0, 2.6), m), hex(0xFFFFFF));
    c.fill(&xf(&circle(3.5, 6.0, 1.9), m), hex(0xFFFFFF));
    c.stroke(&glass, 3.6 * p.size, outline);
    let lip = xf(&Rect::new(-15.0, -33.0, 30.0, 5.5).rrect(2.7), m);
    c.fill(&lip, hex(0xFFFFFF));
    c.stroke(&lip, 3.2 * p.size, outline);
    c.fill(&xf(&circle(-2.0, -42.0, 4.2), m), liquid);
    c.fill(&xf(&circle(7.0, -50.0, 2.8), m), rgba(liquid.rgb24(), 0.8));
}

fn round_flask_body() -> Shape {
    let mut s = Shape::default();
    s.move_to(-8.0, -30.0);
    s.line_to(-8.0, -10.0);
    s.arc(Arc {
        cx: 0.0,
        cy: 12.6,
        rx: 24.0,
        ry: 24.0,
        a0: PI + 1.231,
        a1: -1.231,
    });
    s.line_to(8.0, -30.0);
    s.close();
    s
}

fn round_flask_liquid() -> Shape {
    let mut s = Shape::default();
    s.move_to(-20.2, 12.0);
    s.arc(Arc {
        cx: 0.0,
        cy: 12.6,
        rx: 20.5,
        ry: 20.5,
        a0: PI,
        a1: 0.0,
    });
    s.close();
    s
}

pub fn isw_round_flask(c: &mut Canvas<'_>, p: Pose, liquid: Rgba, outline: Rgba) {
    let m = p.affine();
    let body = xf(&round_flask_body(), m);
    c.fill(&body, hex(0xFFFFFF));
    c.fill(&xf(&round_flask_liquid(), m), liquid);
    c.fill(&xf(&circle(-6.0, 21.0, 2.8), m), hex(0xFFFFFF));
    c.fill(&xf(&circle(7.0, 17.0, 2.0), m), hex(0xFFFFFF));
    c.stroke(&body, 3.6 * p.size, outline);
    let lip = xf(&Rect::new(-12.0, -35.0, 24.0, 5.0).rrect(2.5), m);
    c.fill(&lip, hex(0xFFFFFF));
    c.stroke(&lip, 3.0 * p.size, outline);
    c.fill(&xf(&circle(3.0, -44.0, 3.8), m), liquid);
}

fn kokoro_head() -> Shape {
    let mut s = Shape::default();
    s.move_to(-27.0, 3.0);
    s.quad_to(pt(-27.0, -21.0), pt(0.0, -21.0));
    s.quad_to(pt(27.0, -21.0), pt(27.0, 3.0));
    s.quad_to(pt(27.0, 22.0), pt(0.0, 23.0));
    s.quad_to(pt(-27.0, 22.0), pt(-27.0, 3.0));
    s.close();
    s
}

pub fn kokoro(c: &mut Canvas<'_>, p: Pose, inks: KokoroInks) {
    let m = p.affine();
    let ears = [
        poly(&[-22.0, -8.0, -30.0, -37.0, -7.0, -21.0]),
        poly(&[22.0, -8.0, 30.0, -37.0, 7.0, -21.0]),
    ];
    for ear in &ears {
        let sh = xf(ear, m);
        c.fill(&sh, inks.ear);
        c.stroke(&sh, 3.6 * p.size, inks.line);
    }
    let head = xf(&kokoro_head(), m);
    c.fill(&head, inks.body);
    c.stroke(&head, 3.6 * p.size, inks.line);
    kokoro_face(c, m, p.size, inks);
}

fn kokoro_face(
    c: &mut Canvas<'_>,
    m: hololive_render::draw::geom::Affine,
    sz: f64,
    inks: KokoroInks,
) {
    let mut tuft = Shape::default();
    tuft.move_to(-18.0, -13.0);
    tuft.quad_to(pt(0.0, -20.0), pt(18.0, -13.0));
    tuft.quad_to(pt(7.0, -7.0), pt(0.0, -11.0));
    tuft.quad_to(pt(-7.0, -7.0), pt(-18.0, -13.0));
    tuft.close();
    c.fill(&xf(&tuft, m), inks.ear);
    for (ex, hx) in [(-10.0, -11.3), (10.0, 8.7)] {
        c.fill(&xf(&circle(ex, 1.5, 4.0), m), inks.eye);
        c.fill(&xf(&circle(hx, 0.2, 1.4), m), hex(0xFFFFFF));
    }
    for bx in [-17.0, 17.0] {
        c.fill(&xf(&ellipse(bx, 8.5, 3.8, 2.2), m), inks.blush);
    }
    c.fill(
        &xf(&poly(&[0.0, 5.0, -3.2, 8.2, 3.2, 8.2]), m),
        hex(0xFE5586),
    );
    let mut mouth = Shape::default();
    mouth.move_to(-4.8, 12.5);
    mouth.quad_to(pt(0.0, 16.2), pt(4.8, 12.5));
    c.stroke(&xf(&mouth, m), 2.2 * sz, inks.line);
}

pub fn chalk_kokoro(c: &mut Canvas<'_>, p: Pose, col: Rgba, accent: Rgba) {
    let m = p.affine();
    let sw = 3.2 * p.size;
    for ear in [
        line(&[-22.0, -8.0, -30.0, -37.0, -7.0, -21.0]),
        line(&[22.0, -8.0, 30.0, -37.0, 7.0, -21.0]),
    ] {
        c.stroke(&xf(&ear, m), sw, col);
    }
    c.stroke(&xf(&kokoro_head(), m), sw, col);
    for ex in [-10.0, 10.0] {
        c.fill(&xf(&circle(ex, 1.5, 3.1), m), col);
    }
    for bx in [-17.0, 17.0] {
        c.stroke(
            &xf(&line(&[bx - 3.5, 9.5, bx + 2.5, 7.2]), m),
            1.8 * p.size,
            accent,
        );
    }
    c.fill(&xf(&poly(&[0.0, 5.0, -2.8, 7.8, 2.8, 7.8]), m), accent);
    let mut mouth = Shape::default();
    mouth.move_to(-4.8, 12.5);
    mouth.quad_to(pt(0.0, 16.0), pt(4.8, 12.5));
    c.stroke(&xf(&mouth, m), 2.1 * p.size, col);
}

pub fn necktie_charm(c: &mut Canvas<'_>, p: Pose, fill: Rgba, border: Rgba) {
    let m = p.affine();
    let tie = xf(
        &poly(&[
            -12.0, -19.0, 12.0, -19.0, 15.0, 18.0, 0.0, 31.0, -15.0, 18.0,
        ]),
        m,
    );
    c.stroke(&tie, 2.8 * p.size, border);
    c.fill(&tie, fill);
    c.fill(&xf(&heart(0.0, 12.0, 6.8), m), border);
}

pub fn draw_photo_clipped(
    c: &mut Canvas<'_>,
    photo: Option<&Photo>,
    clip: &Shape,
    bounds: Rect,
    fallback_bg: Rgba,
) {
    if let Some(src) = photo {
        c.photo(src, clip, (bounds, 0.0));
        return;
    }
    c.fill(clip, fallback_bg);
    let r = bounds.w.min(bounds.h) * 0.22;
    c.fill(&heart(bounds.cx(), bounds.cy(), r), rgba(0xFFFFFF, 0.45));
}

pub fn draw_sticker_name(
    c: &mut Canvas<'_>,
    label: Label<'_>,
    fill: Rgba,
    layers: &[StickerLayer],
) {
    let base = Label {
        y: label.y + c.f.mid(label.t),
        ..label
    };
    let shape = c.text_shape(base);
    for layer in layers {
        if layer.stroke > 0.0 {
            let mask = c.text_outline(&shape, layer.stroke);
            c.stamp(&mask, (layer.offset.x, layer.offset.y), layer.col);
        }
        if layer.offset != Pt::default() {
            c.text(
                Label {
                    x: base.x + layer.offset.x,
                    y: base.y + layer.offset.y,
                    ..base
                },
                layer.col,
            );
        }
    }
    c.text(base, fill);
}

pub fn fit_name(c: &Canvas<'_>, base: Txt, name: &str, max_w: f64) -> (Txt, String) {
    let fitted = c.f.fit_size(base, name, (max_w, 38.0));
    let shown = c.f.clamp(fitted, name, max_w);
    (fitted, shown)
}

struct DayRows<'a> {
    cells: Vec<Cell<'a>>,
    ctx: RowCtx,
    style: &'a RowStyle,
}

impl<'a> DayRows<'a> {
    fn fit(
        c: &Canvas<'_>,
        days: &'a [Day],
        style: &'a RowStyle,
        time_x: f64,
        right: f64,
        avail: f64,
    ) -> Self {
        let spec = Spec {
            st: style,
            inner_w: right - time_x,
            avail,
            gap: 0.0,
            min_row: 76.0,
            pad: 12.0,
        };
        let fit = fit_rows(c.f, days, &spec);
        Self {
            cells: fit.cells,
            ctx: RowCtx {
                k: fit.k,
                time_x,
                time_w: fit.time_w,
                title_x: fit.title_x,
                right,
            },
            style,
        }
    }

    fn draw_content(
        &self,
        c: &mut Canvas<'_>,
        cell: &Cell<'_>,
        ry: f64,
        pal: &SlotPalette,
        dash_color: Rgba,
        off_row: fn(&mut Canvas<'_>, &Day, RowCtx, f64, Rgba),
    ) {
        let cy = ry + cell.h / 2.0;
        if cell.d.slots.is_empty() {
            empty_dash(c, self.ctx.time_x, cy, dash_color);
        } else if cell.d.off() {
            off_row(c, cell.d, self.ctx, cy, pal.mark);
        } else {
            let sy = ry + (cell.h - cell.content) / 2.0;
            draw_slot_list(c, cell, self.ctx, pal, self.style, sy);
        }
    }
}

pub fn draw_slot_list(
    c: &mut Canvas<'_>,
    cell: &Cell<'_>,
    ctx: RowCtx,
    pal: &SlotPalette,
    rs: &RowStyle,
    mut sy: f64,
) {
    let k = ctx.k;
    for (j, sb) in cell.slots.iter().enumerate() {
        if j > 0 {
            draw_slot_sep(c, ctx, sy - rs.slot_gap * k / 2.0, pal);
        }
        draw_single_slot(c, sb, ctx, sy, pal, rs);
        sy += sb.h + rs.slot_gap * k;
    }
}

fn draw_slot_sep(c: &mut Canvas<'_>, ctx: RowCtx, gy: f64, pal: &SlotPalette) {
    let seg = line(&[ctx.time_x, gy, ctx.right, gy]);
    if pal.sep_solid {
        c.stroke(&seg, 1.3, pal.sep);
    } else {
        c.stroke_butt(&dash(&seg, 4.0, 5.5), 1.2, pal.sep);
    }
}

fn draw_single_slot(
    c: &mut Canvas<'_>,
    sb: &MeasuredSlot<'_>,
    ctx: RowCtx,
    sy: f64,
    pal: &SlotPalette,
    rs: &RowStyle,
) {
    let mid_y = sy + sb.h / 2.0;
    let title_top = mid_y - sb.tb.height() / 2.0;
    draw_time_mark(
        c,
        sb.s,
        TimeColumn::Left(pt(ctx.time_x, mid_y), ctx.time_w),
        pal,
        rs,
        ctx.k,
    );
    draw_title_block(c, &sb.tb, pt(ctx.time_x + ctx.title_x, title_top), pal);
}

#[derive(Clone, Copy)]
enum TimeColumn {
    Left(Pt, f64),
    Right(Pt, f64),
}

impl TimeColumn {
    const fn origin(self) -> Pt {
        match self {
            Self::Left(at, _) | Self::Right(at, _) => at,
        }
    }

    fn right_edge(self) -> f64 {
        match self {
            Self::Left(at, width) | Self::Right(at, width) => at.x + width,
        }
    }

    fn text_x(self, width: f64) -> f64 {
        match self {
            Self::Left(at, _) => at.x,
            Self::Right(..) => self.right_edge() - width,
        }
    }
}

fn draw_time_mark(
    c: &mut Canvas<'_>,
    s: &Slot,
    column: TimeColumn,
    pal: &SlotPalette,
    rs: &RowStyle,
    k: f64,
) {
    let (label, kind) = time_label(s);
    if kind == TimeKind::None {
        return;
    }
    if pal.time_mode == TimeMode::Chalk {
        draw_chalk_time(c, &label, kind, column.origin(), pal, rs, k);
        return;
    }
    draw_typo_time(c, &label, kind, column, pal, rs, k);
    if let TimeMode::MinimalRule(rule_col) = pal.time_mode {
        let rx = column.right_edge() + k;
        c.fill(
            &rect(rx, column.origin().y - 9.0 * k, 1.6, 18.0 * k),
            rule_col,
        );
    }
}

fn draw_typo_time(
    c: &mut Canvas<'_>,
    label: &str,
    kind: TimeKind,
    column: TimeColumn,
    pal: &SlotPalette,
    rs: &RowStyle,
    k: f64,
) {
    let cy = column.origin().y;
    match kind {
        TimeKind::Plain => {
            let t = rs.time.scaled(k);
            let l = match column {
                TimeColumn::Right(..) => right(t, label, column.right_edge(), cy),
                TimeColumn::Left(at, _) => left(t, label, at.x, cy),
            };
            c.text_mid(l, pal.time_fg);
        }
        TimeKind::Unsure => {
            let t = rs.pill.scaled(k);
            let lw = c.f.width(t, label);
            let lx = column.text_x(lw);
            c.text_mid(left(t, label, lx, cy - 1.0 * k), pal.unsure_fg);
            let uy = cy + t.size * 0.54;
            c.stroke_butt(
                &dash(&line(&[lx, uy, lx + lw, uy]), 4.5 * k, 3.5 * k),
                1.8,
                pal.unsure_line,
            );
        }
        TimeKind::Changed => {
            let t = rs.pill.scaled(k);
            let lw = c.f.width(t, label);
            let lx = column.text_x(lw);
            c.text_mid(left(t, label, lx, cy - 1.5 * k), pal.changed_fg);
            let uy = cy + t.size * 0.52;
            c.fill(&rect(lx, uy, lw, 2.4 * k), pal.changed_bg);
        }
        TimeKind::Cancelled => {
            let t = rs.time.scaled(k);
            let lw = c.f.width(t, label);
            let lx = column.text_x(lw);
            text_struck(c, left(t, label, lx, cy), pal.muted);
        }
        TimeKind::None => {}
    }
}

fn draw_chalk_time(
    c: &mut Canvas<'_>,
    label: &str,
    kind: TimeKind,
    Pt { x, y: cy }: Pt,
    pal: &SlotPalette,
    rs: &RowStyle,
    k: f64,
) {
    match kind {
        TimeKind::Plain => {
            c.text_mid(left(rs.time.scaled(k), label, x, cy), pal.time_fg);
        }
        TimeKind::Unsure => {
            let t = rs.pill.scaled(k);
            let lw = c.f.width(t, label);
            c.text_mid(left(t, label, x, cy - 1.5 * k), pal.unsure_fg);
            chalk_wave(
                c,
                (x - 2.0, x + lw + 2.0, cy + t.size * 0.54),
                (1.8, pal.unsure_line),
            );
        }
        TimeKind::Changed => {
            let t = rs.pill.scaled(k);
            let lw = c.f.width(t, label);
            c.text_mid(left(t, label, x, cy - 2.0 * k), pal.changed_fg);
            let y0 = cy + t.size * 0.50;
            chalk_stroke(
                c,
                (pt(x - 2.0, y0), pt(x + lw + 2.0, y0)),
                (2.3, pal.changed_bg),
            );
            chalk_stroke(
                c,
                (pt(x + 2.0, y0 + 4.2 * k), pt(x + lw - 2.0, y0 + 4.2 * k)),
                (1.4, pal.changed_bg),
            );
        }
        TimeKind::Cancelled => {
            let t = rs.time.scaled(k);
            let lw = c.f.width(t, label);
            c.text_mid(left(t, label, x, cy), pal.muted);
            chalk_stroke(
                c,
                (pt(x - 4.0, cy + 3.5 * k), pt(x + lw + 4.0, cy - 3.5 * k)),
                (2.0, pal.muted),
            );
        }
        TimeKind::None => {}
    }
}

pub fn draw_title_block(c: &mut Canvas<'_>, tb: &TitleBlock, at: Pt, pal: &SlotPalette) {
    let main_col = if tb.status == Status::Cancelled {
        pal.muted
    } else {
        pal.ink
    };
    let (x, mut y) = (at.x, at.y);
    let mut last_cy = at.y;
    let sub_mid = c.f.mid(tb.sub_t);
    for (i, line_str) in tb.main.iter().enumerate() {
        last_cy = y + tb.main_lh / 2.0;
        let is_last = i + 1 == tb.main.len();
        draw_main_line(c, tb, line_str, is_last, pt(x, last_cy), main_col, pal);
        y += tb.main_lh;
    }
    for sub_str in &tb.sub {
        last_cy = y + tb.sub_lh / 2.0;
        c.text(left(tb.sub_t, sub_str, x, last_cy + sub_mid - 1.0), pal.sub);
        y += tb.sub_lh;
    }
    if !tb.tags.is_empty() {
        let tag_pt = if tb.tag_row {
            pt(x, y + tb.tag_lh - tb.tag_t.size * 0.75)
        } else {
            pt(x + tb.tag_x, last_cy)
        };
        draw_tag_chips(c, tb.tag_t, &tb.tags, tag_pt, pal);
    }
}

fn draw_main_line(
    c: &mut Canvas<'_>,
    tb: &TitleBlock,
    l: &str,
    last: bool,
    at: Pt,
    main_col: Rgba,
    pal: &SlotPalette,
) {
    let main_mid = c.f.mid(tb.main_t);
    let base = at.y + main_mid;
    let lw = c.f.width(tb.main_t, l);
    let inline = last && !tb.inline.is_empty();
    if tb.marked {
        let mark_w = if inline {
            lw + tb.main_t.size * 0.35 + c.f.width(tb.sub_t, &tb.inline)
        } else {
            lw
        };
        if pal.time_mode == TimeMode::Chalk {
            let uy = base + tb.main_t.size * 0.16;
            chalk_stroke(c, (pt(at.x, uy), pt(at.x + mark_w, uy)), (2.4, pal.mark));
        } else {
            c.fill(&mark_band(at.x, base, mark_w, tb.main_t), pal.mark);
        }
    }
    c.text(left(tb.main_t, l, at.x, base), main_col);
    if inline {
        let ix = at.x + lw + tb.main_t.size * 0.35;
        let sub_base = base - main_mid + c.f.mid(tb.sub_t);
        c.text(left(tb.sub_t, &tb.inline, ix, sub_base), pal.sub);
    }
    if tb.status == Status::Cancelled {
        if pal.time_mode == TimeMode::Chalk {
            chalk_stroke(
                c,
                (pt(at.x - 3.0, at.y + 1.5), pt(at.x + lw + 3.0, at.y - 1.5)),
                (2.0, main_col),
            );
        } else {
            strike(
                c,
                super::layout::Span {
                    x: at.x,
                    cy: at.y,
                    w: lw,
                },
                tb.main_t,
                main_col,
            );
        }
    }
}

fn draw_tag_chips(
    c: &mut Canvas<'_>,
    t: Txt,
    tags: &[String],
    Pt { mut x, y: cy }: Pt,
    pal: &SlotPalette,
) {
    match pal.tag_mode {
        TagMode::Bracket { fg } => {
            for tag in tags {
                let wrapped = format!("[{tag}]");
                let w = c.f.width(t, &wrapped);
                c.text_mid(left(t, &wrapped, x, cy), fg);
                x += w + chip_gap(t) * 1.25;
            }
        }
        TagMode::BoldText { fg, dot } => {
            let bt = Txt {
                face: Face::XBold,
                size: t.size * 1.08,
                track: 0.4,
            };
            for (i, tag) in tags.iter().enumerate() {
                if i > 0 {
                    c.fill(&circle(x + 3.0, cy, 2.2), dot);
                    x += 12.0;
                }
                let w = c.f.width(bt, tag);
                c.text_mid(left(bt, tag, x, cy), fg);
                x += w + 8.0;
            }
        }
    }
}

pub fn draw_off_inline(
    c: &mut Canvas<'_>,
    slot: &Slot,
    pos: Pt,
    max_w: f64,
    main_t: Txt,
    sub_t: Txt,
    inks: OffInks,
) {
    let off = layout_off(c.f, slot, (main_t, sub_t), max_w);
    off.draw_with_inks(c, pos, inks);
}

pub fn empty_dash(c: &mut Canvas<'_>, x: f64, cy: f64, col: Rgba) {
    c.fill(&Rect::new(x, cy - 1.8, 24.0, 3.6).rrect(1.8), col);
}

pub fn cap_left_rounded(b: Rect, r: f64, slant: f64) -> Shape {
    let r = r.min(b.w).min(b.h / 2.0);
    let mut s = Shape::default();
    s.move_to(b.x + r, b.y);
    s.line_to(b.right(), b.y);
    s.line_to(b.right() - slant, b.bottom());
    s.line_to(b.x + r, b.bottom());
    s.arc(Arc {
        cx: b.x + r,
        cy: b.bottom() - r,
        rx: r,
        ry: r,
        a0: PI / 2.0,
        a1: PI,
    });
    s.line_to(b.x, b.y + r);
    s.arc(Arc {
        cx: b.x + r,
        cy: b.y + r,
        rx: r,
        ry: r,
        a0: PI,
        a1: 1.5 * PI,
    });
    s.close();
    s
}

pub fn arch_shape(x0: f64, y_top: f64, r: f64, bot: f64) -> Shape {
    let mut s = Shape::default();
    let cy = y_top + r;
    s.move_to(x0, cy);
    s.arc(Arc {
        cx: x0 + r,
        cy,
        rx: r,
        ry: r,
        a0: PI,
        a1: 2.0 * PI,
    });
    s.line_to(x0 + 2.0 * r, bot);
    s.line_to(x0, bot);
    s.close();
    s
}

pub const fn std_row_style(main_face: Face, sub_face: Face) -> RowStyle {
    RowStyle {
        main: txt(29.5, main_face),
        sub: txt(18.8, sub_face),
        time: Txt {
            face: Face::XBold,
            size: 22.0,
            track: 0.3,
        },
        pill: Txt {
            face: Face::Sign,
            size: 21.0,
            track: 0.4,
        },
        cap_pad: 4.0,
        gutter: 16.0,
        min_slot: 38.0,
        slot_gap: 8.8,
    }
}
