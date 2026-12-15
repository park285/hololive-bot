use crate::schedulecard::theme::Background;
use std::f64::consts::PI;

use super::layout::{
    K_MIN, Pill, RowStyle, SOFT_MIN, SlotBox, TimeKind, TitleLimits, layout_off, layout_title,
    pill, text_struck, time_label,
};
use super::prepare::{DOW_EN, Day, Slot, View, fit_folded, weekday};
use super::shapes::{dots, paw_unit, shield_unit, stripes};
use crate::Photo;
use crate::draw::canvas::{Canvas, Linear, Tint, Vignette, drop, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{
    Pt, Rect, Shape, circle, dash, deg, line, place, poly, pt, rect, rot_at, xf,
};
use crate::draw::num::float;
use crate::draw::text::{Face, Fonts, center, left, right, tracked, txt};

pub struct Pal {
    pub ink: Rgba,
    pub paper: Rgba,
    pub cell: Rgba,
    pub orange: Rgba,
    pub cobalt: Rgba,
    pub sub: Rgba,
    pub rule: Rgba,
    pub white: Rgba,
    pub yellow: Rgba,
}

pub const COLORS: Pal = Pal {
    ink: hex(0x17181C),
    paper: hex(0xF3F1EC),
    cell: hex(0xFCFBF8),
    orange: hex(0xF26B1D),
    cobalt: hex(0x2142E3),
    sub: hex(0x55565C),
    rule: hex(0xD8D4CC),
    white: hex(0xFFFFFF),
    yellow: hex(0xFFC41F),
};

const P: &Pal = &COLORS;

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    let (w, h) = (c.w, c.h);
    let b = board_box(c);
    bg.paint(c, |c| {
        c.fill(&rect(0.0, 0.0, w, h), hex(0x24252C));
        let back = Rect::new(b.x - 46.0, b.y - 60.0, b.w + 130.0, b.h + 120.0).rrect(6.0);
        c.fill(&xf(&back, rot_at(deg(-2.2), b.cx(), b.cy())), P.cobalt);
        let mid = Rect::new(b.x + 30.0, b.y - 24.0, b.w + 36.0, b.h + 48.0).rrect(6.0);
        c.fill(&xf(&mid, rot_at(deg(1.6), b.cx(), b.cy())), P.orange);
        if c.tall() {
            board(c, b);
        }
    });
    if !c.tall() {
        side(c, v, h);
        board(c, b);
    }
    header(c, b, v);
    cells(c, grid(c, b), &v.days);
    let fy = b.bottom() - 23.0;
    for i in 0..16u8 {
        let x = b.x + 28.0 + f64::from(i) * 12.0;
        c.stroke(&line(&[x, fy - 5.5, x + 5.5, fy, x, fy + 5.5]), 2.2, P.ink);
    }
    c.text_mid(
        right(
            tracked(19.0, Face::Bold, 0.2),
            &v.updated,
            b.right() - 26.0,
            fy,
        ),
        P.sub,
    );
}

fn side(c: &mut Canvas<'_>, v: &View<'_>, h: f64) {
    c.fill(&poly(&[0.0, h, 0.0, h - 114.0, 250.0, h]), P.orange);
    c.fill(&poly(&[0.0, h, 0.0, h - 64.0, 140.0, h]), P.cobalt);
    c.clip(&poly(&[0.0, 0.0, 210.0, 0.0, 0.0, 96.0]), 1.0, |l| {
        l.fill(&rect(0.0, 0.0, 220.0, 100.0), P.yellow);
        stripes(
            l,
            Rect::new(0.0, 0.0, 220.0, 100.0),
            (16.0, 16.0, deg(40.0)),
            P.ink,
        );
    });
    holder(c, Rect::new(28.0, 36.0, 336.0, h - 72.0), v.photo);
}

fn board(c: &mut Canvas<'_>, b: Rect) {
    let bd = b.rrect(8.0);
    c.shadow(&bd, drop(0.0, 7.0, 14.0, rgba(0x000000, 0.38)));
    c.fill(&bd, P.paper);
    c.stroke(&b.inset(1.5).rrect(7.0), 3.0, P.ink);
    let tape = Rect::new(b.cx() - 200.0, b.y + 3.0, 400.0, 15.0);
    c.clip(&tape.shape(), 1.0, |l| {
        l.fill(&tape.shape(), P.white);
        stripes(l, tape, (11.0, 11.0, deg(38.0)), P.orange);
    });
}

fn board_box(c: &Canvas<'_>) -> Rect {
    if c.tall() {
        return Rect::new(28.0, 28.0, c.w - 56.0, c.h - 56.0);
    }
    Rect::new(388.0, 28.0, c.w - 388.0 - 28.0, c.h - 56.0)
}

const fn head_h(c: &Canvas<'_>) -> f64 {
    if c.tall() { 250.0 } else { 164.0 }
}

fn grid(c: &Canvas<'_>, b: Rect) -> Rect {
    let hh = head_h(c);
    Rect::new(b.x + 22.0, b.y + hh, b.w - 44.0, b.h - hh - 44.0)
}

fn header(c: &mut Canvas<'_>, b: Rect, v: &View<'_>) {
    let hh = head_h(c);
    let (mut nx, mut name_max) = (b.x + 30.0, 78.0);
    if c.tall() {
        (nx, name_max) = (b.x + 262.0, 104.0);
        id_card(
            c,
            Rect::new(b.x + 28.0, b.y + 34.0, 204.0, 204.0),
            v.photo,
            false,
        );
    }
    let name_w = b.right() - 150.0 - nx;
    let name_t =
        c.f.fit_size(txt(name_max, Face::Impact), &v.name, (name_w, 40.0));
    let ny = b.y + hh * 0.40;
    let shown = c.f.clamp(name_t, &v.name, name_w);
    c.text_mid(left(name_t, &shown, nx, ny), P.ink);
    slashes(c, b, ny);
    header_rule(c, b, (nx, b.y + hh - 36.0), &v.period);
}

fn slashes(c: &mut Canvas<'_>, b: Rect, ny: f64) {
    for (i, col) in [(0.0, P.cobalt), (1.0, P.orange)] {
        let x = b.right() - 126.0 + i * 44.0;
        c.fill(
            &poly(&[
                x,
                ny + 34.0,
                x + 27.0,
                ny + 34.0,
                x + 59.0,
                ny - 34.0,
                x + 32.0,
                ny - 34.0,
            ]),
            col,
        );
    }
}

fn header_rule(c: &mut Canvas<'_>, b: Rect, at: (f64, f64), period: &str) {
    let (nx, py) = at;
    let pl = Pill {
        x: nx,
        cy: py,
        h: 42.0,
        pad: 20.0,
        t: tracked(24.0, Face::XBold, 0.8),
        s: period,
    };
    let pw = pill(c, pl, P.ink, P.white);
    c.fill(&circle(nx + pw + 22.0, py, 8.5), P.ink);
    let lx = nx + pw + 44.0;
    c.fill(
        &Rect::new(lx, py - 2.5, b.right() - 30.0 - lx - 62.0, 5.0).rrect(2.5),
        P.ink,
    );
    for i in 0..3u8 {
        let x = b.right() - 80.0 + f64::from(i) * 17.0;
        c.stroke(&line(&[x, py - 9.0, x + 9.0, py, x, py + 9.0]), 3.2, P.ink);
    }
}

pub struct Cell {
    pub d: Day,
    pub slots: Vec<SlotBox>,
    pub stack: Vec<bool>,
    pub h: f64,
}

pub const HEAD_W: f64 = 98.0;
pub const CELL_GAP: f64 = 12.0;
pub const CAP_H: f64 = 38.0;
const STAMP_MIN: f64 = 118.0;

pub const fn row_style() -> RowStyle {
    RowStyle {
        main: txt(32.0, Face::XBold),
        sub: txt(22.0, Face::Bold),
        time: tracked(23.0, Face::XBold, 0.4),
        pill: tracked(23.0, Face::XBold, 0.4),
        cap_pad: 14.0,
        gutter: 13.0,
        min_slot: 40.0,
        slot_gap: 10.0,
    }
}

const ROW: RowStyle = row_style();

pub fn pill_w(f: &Fonts<'_>, k: f64, label: &str) -> f64 {
    let t = ROW.pill.scaled(k);
    f.width(t, "00:00").max(f.width(t, label)) + 2.0 * ROW.cap_pad * k
}

fn title_w(f: &Fonts<'_>, cell_w: f64, k: f64, s: Option<&Slot>) -> f64 {
    let w = cell_w - HEAD_W - 24.0 - 16.0;
    let Some(s) = s else {
        return w;
    };
    let (label, _) = time_label(s);
    w - pill_w(f, k, &label) - ROW.gutter * k
}

fn slot_box(f: &Fonts<'_>, d: &Day, s: &Slot, wk: (f64, f64)) -> (SlotBox, bool) {
    let (cell_w, k) = wk;
    let ts = (ROW.main.scaled(k), ROW.sub.scaled(k));
    let (label, _) = time_label(s);
    let pw = pill_w(f, k, &label);
    let mut lim = TitleLimits {
        max_w: title_w(f, cell_w, k, Some(s)),
        max_main: 2,
        max_sub: 1,
        with_tags: true,
    };
    if d.off() {
        (lim.max_main, lim.max_sub, lim.with_tags) = (1, 0, false);
    }
    let tb = layout_title(f, s, ts, lim);
    if !d.off() && pw > pill_w(f, k, "") && (tb.cut || tb.main.len() > 1) {
        lim.max_w = title_w(f, cell_w, k, None);
        let up = layout_title(f, s, ts, lim);
        if !up.cut && (up.main.len() < tb.main.len() || tb.cut) {
            let h = CAP_H * k + 5.0 * k + up.height();
            return (
                SlotBox {
                    s: s.clone(),
                    tb: up,
                    h,
                },
                true,
            );
        }
    }
    let h = tb.height().max(ROW.min_slot * k);
    (
        SlotBox {
            s: s.clone(),
            tb,
            h,
        },
        false,
    )
}

fn cell_for(f: &Fonts<'_>, d: &Day, wk: (f64, f64)) -> (Cell, usize, bool) {
    let k = wk.1;
    let mut cell = Cell {
        d: d.clone(),
        slots: Vec::new(),
        stack: Vec::new(),
        h: 0.0,
    };
    let (mut ok, mut lines) = (true, 0);
    let mut content = ROW.slot_gap * k * float(d.slots.len().saturating_sub(1));
    for s in &d.slots {
        let (sb, stack) = slot_box(f, d, s, wk);
        content += sb.h;
        lines += sb.tb.main.len();
        ok = ok && (!sb.tb.cut || k <= SOFT_MIN);
        cell.slots.push(sb);
        cell.stack.push(stack);
    }
    cell.h = (content + 26.0).max(92.0);
    (cell, lines, ok)
}

struct Built {
    cells: Vec<Vec<Cell>>,
    ok: bool,
    fits: bool,
    lines: usize,
}

fn build(f: &Fonts<'_>, cols: &[&[Day]], wa: (f64, f64), k: f64) -> Built {
    let (cell_w, avail) = wa;
    let mut out = Vec::with_capacity(cols.len());
    let (mut ok, mut fits, mut lines) = (true, true, 0);
    for days in cols {
        let mut total = CELL_GAP * (float(days.len()) - 1.0);
        let mut col = Vec::with_capacity(days.len());
        for d in *days {
            let (cell, n, cell_ok) = cell_for(f, d, (cell_w, k));
            total += cell.h;
            lines += n;
            ok = ok && cell_ok;
            col.push(cell);
        }
        if days.len() < cols[0].len() {
            total += CELL_GAP + STAMP_MIN;
        }
        fits = fits && total <= avail;
        out.push(col);
    }
    Built {
        cells: out,
        ok: ok && fits,
        fits,
        lines,
    }
}

struct Plan {
    k: f64,
    cells: Vec<Vec<Cell>>,
    cell_w: f64,
}

fn fit(f: &Fonts<'_>, cols: &[&[Day]], wa: (f64, f64), k_top: f64) -> (Plan, bool) {
    let mut base: Option<usize> = None;
    let mut k = k_top;
    loop {
        let mut l = build(f, cols, wa, k);
        if k > 1.0 {
            let base = *base.get_or_insert_with(|| build(f, cols, wa, 1.0).lines);
            l.ok = l.ok && l.lines <= base;
        }
        if l.ok || k <= K_MIN {
            return (
                Plan {
                    k,
                    cells: l.cells,
                    cell_w: wa.0,
                },
                l.fits,
            );
        }
        k -= 0.03;
    }
}

const COL_GAP: f64 = 14.0;

fn plan_for(f: &Fonts<'_>, days: &[Day], g: Rect, tk: (bool, f64)) -> Plan {
    let (tall, k_top) = tk;
    let (plan, _) = fit_folded(days, |d| {
        let half = d.len().div_ceil(2);
        let cols: Vec<&[Day]> = if tall {
            vec![d]
        } else {
            vec![&d[..half], &d[half..]]
        };
        let n = float(cols.len());
        let cw = (g.w - COL_GAP * (n - 1.0)) / n;
        fit(f, &cols, (cw, g.h), k_top)
    });
    plan
}

fn cells(c: &mut Canvas<'_>, g: Rect, days: &[Day]) {
    let plan = plan_for(c.f, days, g, (c.tall(), c.k_max()));
    let first = plan.cells[0].len();
    for (ci, col) in plan.cells.iter().enumerate() {
        let b = Rect::new(
            g.x + float(ci) * (plan.cell_w + COL_GAP),
            g.y,
            plan.cell_w,
            g.h,
        );
        column(c, b, col, (col.len() < first, plan.k));
    }
}

fn weight(cell: &Cell) -> f64 {
    float(cell.slots.len().max(1))
}

fn column(c: &mut Canvas<'_>, g: Rect, col: &[Cell], sk: (bool, f64)) {
    let (short, k) = sk;
    let mut total = CELL_GAP * (float(col.len()) - 1.0);
    let mut wsum = 0.0;
    for cell in col {
        total += cell.h;
        wsum += weight(cell);
    }
    let mut slack = (g.h - total).max(0.0);
    let mut stamp_h = 0.0;
    if short && slack >= STAMP_MIN + CELL_GAP {
        (stamp_h, slack) = (
            (slack - CELL_GAP).min(190.0),
            (slack - CELL_GAP - 190.0).max(0.0),
        );
    }
    let mut y = g.y;
    for cell in col {
        let h = cell.h + slack * weight(cell) / wsum;
        draw_cell(c, Rect::new(g.x, y, g.w, h), cell, k);
        y += h + CELL_GAP;
    }
    if stamp_h > 0.0 {
        let sb = Rect::new(g.x, y, g.w, stamp_h);
        c.fill(&sb.shape(), P.cell);
        c.stroke(&sb.shape(), 2.4, P.ink);
        c.clip(&sb.inset(2.0).shape(), 1.0, |l| {
            stamp(l, pt(sb.cx(), sb.cy()), ((stamp_h - 16.0) / 190.0).min(1.0));
        });
    }
}

fn draw_head(c: &mut Canvas<'_>, b: Rect, d: &Day) {
    let hb = Rect::new(b.x + 5.0, b.y + 5.0, HEAD_W, b.h - 10.0);
    c.fill(&hb.shape(), P.ink);
    let dk = (hb.h / 100.0).min(1.0);
    c.text_mid(
        center(
            txt(58.0 * dk, Face::Impact),
            &d.date.day().to_string(),
            hb.cx(),
            hb.cy() - 13.0 * dk,
        ),
        P.white,
    );
    let tab = match weekday(d.date) {
        6 => Some(P.cobalt),
        0 => Some(P.orange),
        _ => None,
    };
    let ty = hb.cy() + 30.0 * dk;
    let (tw, th) = (58.0 * dk, 22.0 * dk);
    if let Some(tab) = tab {
        let x = hb.cx();
        let pts = [
            x - tw / 2.0 + 6.0 * dk,
            ty - th / 2.0,
            x + tw / 2.0 + 6.0 * dk,
            ty - th / 2.0,
            x + tw / 2.0 - 6.0 * dk,
            ty + th / 2.0,
            x - tw / 2.0 - 6.0 * dk,
            ty + th / 2.0,
        ];
        c.fill(&poly(&pts), tab);
    }
    c.text_mid(
        center(
            tracked(16.0 * dk, Face::XBold, 1.4),
            DOW_EN[weekday(d.date)],
            hb.cx(),
            ty,
        ),
        P.white,
    );
}

fn draw_cell(c: &mut Canvas<'_>, b: Rect, cell: &Cell, k: f64) {
    let d = &cell.d;
    c.fill(&b.shape(), P.cell);
    c.stroke(&b.shape(), 2.4, P.ink);
    draw_head(c, b, d);
    let x0 = b.x + 5.0 + HEAD_W + 16.0;
    if d.slots.is_empty() {
        c.fill(&Rect::new(x0, b.cy() - 2.0, 30.0, 4.0).rrect(2.0), P.rule);
        return;
    }
    if d.off() {
        c.fill(
            &xf(&paw_unit(), place(x0 + 22.0, b.cy(), 0.40, deg(-12.0))),
            P.rule,
        );
        let off_t = tracked(32.0 * k, Face::XBold, 2.0);
        let off = layout_off(
            c.f,
            &d.slots[0],
            (off_t, ROW.sub.scaled(k)),
            b.right() - 14.0 - x0 - 54.0,
        );
        off.draw(c, pt(x0 + 54.0, b.cy()), (P.sub, P.sub));
        return;
    }
    let mut content = ROW.slot_gap * k * (float(cell.slots.len()) - 1.0);
    for sb in &cell.slots {
        content += sb.h;
    }
    let mut sy = b.cy() - content / 2.0;
    for (j, sb) in cell.slots.iter().enumerate() {
        if j > 0 {
            let gy = sy - ROW.slot_gap * k / 2.0;
            c.fill(&rect(x0, gy - 0.7, b.right() - 14.0 - x0, 1.4), P.rule);
        }
        draw_slot(c, pt(x0, sy), sb, (cell.stack[j], k));
        sy += sb.h + ROW.slot_gap * k;
    }
}

fn draw_slot(c: &mut Canvas<'_>, at: Pt, sb: &SlotBox, sk: (bool, f64)) {
    let ((x0, sy), (stacked, k)) = ((at.x, at.y), sk);
    let cap_h = CAP_H * k;
    let (top, pcy) = if stacked {
        (sy + cap_h + 5.0 * k, sy + cap_h / 2.0)
    } else {
        let top = sy + (sb.h - sb.tb.height()) / 2.0;
        (top, top + sb.tb.main_lh / 2.0)
    };
    let (label, kind) = time_label(&sb.s);
    let w = pill_w(c.f, k, &label);
    let body = Rect::new(x0, pcy - cap_h / 2.0, w, cap_h).rrect(cap_h / 2.0);
    let cap_t = ROW.pill.scaled(k);
    match kind {
        TimeKind::Unsure => {
            c.fill(&body, P.white);
            c.stroke_butt(&dash(&body, 5.0, 4.0), 2.2, P.ink);
            c.text_mid(center(cap_t, &label, x0 + w / 2.0, pcy), P.ink);
        }
        TimeKind::Changed => {
            c.fill(&body, P.orange);
            c.text_mid(center(cap_t, &label, x0 + w / 2.0, pcy), P.ink);
        }
        TimeKind::Cancelled => {
            c.fill(&body, P.rule);
            let lw = c.f.width(cap_t, &label);
            text_struck(c, left(cap_t, &label, x0 + w / 2.0 - lw / 2.0, pcy), P.sub);
        }
        TimeKind::Plain => {
            c.fill(&body, P.ink);
            c.text_mid(center(cap_t, &label, x0 + w / 2.0, pcy), P.white);
        }
        TimeKind::None => {}
    }
    let title_x = if stacked { x0 } else { x0 + w + ROW.gutter * k };
    sb.tb.draw(c, pt(title_x, top), (P.ink, P.sub));
}

pub fn id_card(c: &mut Canvas<'_>, b: Rect, photo: Option<&Photo>, strip: bool) {
    let card = b.rrect(18.0);
    c.shadow(&card, drop(0.0, 4.0, 8.0, rgba(0x000000, 0.30)));
    c.fill(&card, hex(0xEDEDEF));
    let ph = if strip { b.h - 32.0 - 60.0 } else { b.h - 32.0 };
    let pb = Rect::new(b.x + 16.0, b.y + 16.0, b.w - 32.0, ph);
    c.fill(
        &Rect::new(pb.x - 5.0, pb.y - 5.0, pb.w + 10.0, pb.h + 10.0).rrect(17.0),
        P.orange,
    );
    match photo {
        None => c.fill(&pb.rrect(12.0), hex(0x3A3B44)),
        Some(photo) => c.photo(photo, &pb.rrect(12.0), (pb, 0.0)),
    }
    let vg = Vignette {
        center: pt(pb.cx(), pb.cy()),
        r0: pb.w.min(pb.h) * 0.50,
        r1: pb.w.hypot(pb.h) * 0.52,
        tint: Tint {
            v: 0x17181C,
            alpha: 0.72,
        },
    };
    c.vignette(&pb.rrect(12.0), vg);
    if strip {
        barcode(c, pb);
    }
}

const BARS: [f64; 37] = [
    3.0, 1.5, 5.0, 2.0, 1.5, 4.0, 2.5, 1.5, 6.0, 2.0, 3.5, 1.5, 2.5, 5.0, 1.5, 3.0, 2.0, 4.5, 1.5,
    2.5, 6.0, 2.0, 1.5, 3.5, 2.5, 4.0, 1.5, 5.0, 2.0, 1.5, 3.0, 2.5, 6.0, 1.5, 2.0, 4.0, 3.0,
];

fn barcode(c: &mut Canvas<'_>, pb: Rect) {
    let y0 = pb.bottom() + 18.0;
    c.clip(&Rect::new(pb.x, y0, 96.0, 42.0).rrect(5.0), 1.0, |l| {
        stripes(
            l,
            Rect::new(pb.x, y0, 96.0, 42.0),
            (12.0, 12.0, deg(38.0)),
            P.ink,
        );
    });
    let mut bx = pb.x + 112.0;
    for (i, w) in BARS.iter().enumerate() {
        if i % 2 == 0 && bx + w <= pb.right() {
            c.fill(&rect(bx, y0, *w, 42.0), P.ink);
        }
        bx += w + 1.7;
    }
}

fn holder(c: &mut Canvas<'_>, b: Rect, photo: Option<&Photo>) {
    let hd = b.rrect(28.0);
    c.shadow(&hd, drop(0.0, 8.0, 16.0, rgba(0x000000, 0.55)));
    let stops = [stop(0.0, hex(0x25262E)), stop(1.0, hex(0x121318))];
    c.fill_linear(
        &hd,
        &Linear {
            from: pt(0.0, b.y),
            to: pt(0.0, b.bottom()),
            stops: &stops,
        },
    );
    c.stroke_butt(
        &dash(&b.inset(12.0).rrect(18.0), 11.0, 8.0),
        2.2,
        rgba(0xFFFFFF, 0.78),
    );
    c.fill(
        &Rect::new(b.cx() - 36.0, b.y + 26.0, 72.0, 14.0).rrect(7.0),
        hex(0x08090B),
    );
    let card = Rect::new(
        b.x + 28.0,
        b.y + 58.0,
        b.w - 56.0,
        (b.w - 56.0 - 32.0) * 1.10 + 92.0,
    );
    id_card(c, card, photo, true);
    let rest = b.bottom() - card.bottom();
    badge(
        c,
        pt(b.x + b.w * 0.40, card.bottom() + rest * 0.37),
        ((rest * 0.52) / 122.0).min(1.9),
    );
    let sm = place(
        b.x + b.w * 0.72,
        card.bottom() + rest * 0.80,
        (rest / 420.0).min(1.0),
        deg(13.0),
    );
    let blob = xf(&Rect::new(-54.0, -48.0, 108.0, 96.0).rrect(37.0), sm);
    c.shadow(&blob, drop(0.0, 4.0, 6.0, rgba(0x000000, 0.45)));
    c.stroke(&blob, 10.0, P.white);
    c.fill(&blob, P.yellow);
    c.fill(&xf(&paw_unit(), place(0.0, 6.0, 0.68, 0.0).then(sm)), P.ink);
}

fn badge(c: &mut Canvas<'_>, at: Pt, s: f64) {
    let (bcx, bcy) = (at.x, at.y);
    let outer = xf(&shield_unit(), place(bcx, bcy, s * 1.07, 0.0));
    c.shadow(&outer, drop(0.0, 8.0, 12.0, rgba(0x000000, 0.55)));
    c.fill(&outer, hex(0x8E6212));
    let body = xf(&shield_unit(), place(bcx, bcy, s, 0.0));
    let stops = [
        stop(0.0, hex(0xFFE894)),
        stop(0.45, hex(0xF0BE3C)),
        stop(1.0, hex(0xC98F1E)),
    ];
    c.fill_linear(
        &body,
        &Linear {
            from: pt(bcx - 54.0 * s, bcy - 66.0 * s),
            to: pt(bcx + 54.0 * s, bcy + 66.0 * s),
            stops: &stops,
        },
    );
    c.clip(&body, 0.22, |l| {
        dots(
            l,
            Rect::new(bcx - 60.0 * s, bcy - 72.0 * s, 120.0 * s, 144.0 * s),
            (9.0, 2.2),
            P.white,
        );
    });
    c.stroke(
        &xf(&shield_unit(), place(bcx, bcy, s * 0.87, 0.0)),
        2.2,
        rgba(0xFFF4C4, 0.9),
    );
    let ecy = bcy - 4.0 * s;
    c.fill(&circle(bcx, ecy, 36.0 * s), hex(0x8E6212));
    c.fill(&circle(bcx, ecy, 34.0 * s), P.white);
    c.fill(&circle(bcx, ecy, 30.0 * s), P.cobalt);
    c.stroke_butt(
        &dash(&circle(bcx, ecy, 26.0 * s), 2.2, 5.3),
        2.4,
        rgba(0xFFFFFF, 0.55),
    );
    c.fill(
        &xf(&paw_unit(), place(bcx, ecy + 2.5 * s, 0.37 * s, 0.0)),
        P.white,
    );
}

fn stamp(c: &mut Canvas<'_>, at: Pt, s: f64) {
    let oc = rgba(0xF26B1D, 0.84);
    let (ox, oy) = (at.x - 58.0 * s, at.y);
    c.stroke(&circle(ox, oy, 86.0 * s), 5.0 * s, oc);
    c.stroke_butt(
        &dash(&circle(ox, oy, 76.0 * s), 2.6 * s, 7.35 * s),
        7.0 * s,
        oc,
    );
    c.stroke(&circle(ox, oy, 66.0 * s), 2.0 * s, oc);
    c.fill(
        &xf(&paw_unit(), place(ox, oy + 6.0 * s, 0.84 * s, deg(-14.0))),
        oc,
    );
    let bc = rgba(0x2142E3, 0.80);
    let (sx, sy) = (at.x + 92.0 * s, at.y + 34.0 * s);
    c.stroke(&circle(sx, sy, 42.0 * s), 4.0 * s, bc);
    c.stroke(&circle(sx, sy, 33.0 * s), 1.6 * s, bc);
    let mut star = Shape::default();
    for i in 0..10u8 {
        let r = if i % 2 == 1 { 9.0 * s } else { 21.0 * s };
        let a = deg(10.0) - PI / 2.0 + f64::from(i) * PI / 5.0;
        let (x, y) = (sx + r * a.cos(), sy + r * a.sin());
        if i == 0 {
            star.move_to(x, y);
        } else {
            star.line_to(x, y);
        }
    }
    star.close();
    c.fill(&star, bc);
}
