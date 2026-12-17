use crate::schedulecard::theme::Background;

use super::layout::{
    K_FLOOR, K_MIN, Pill, RowStyle, SOFT_MIN, SlotBox, TIGHT_START, TimeKind, TitleLimits,
    compact_scale, k_step, layout_off, layout_title, pill, settle_floor, text_struck, time_label,
};
use super::prepare::{DOW_EN, Day, Slot, View, weekday};
use super::shapes::{paw_unit, stripes};
use crate::Photo;
use crate::draw::canvas::{Canvas, Tint, Vignette, drop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Pt, Rect, circle, dash, deg, line, place, poly, pt, rect, rot_at, xf};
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
};

const P: &Pal = &COLORS;

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    let (w, h) = (c.w, c.h);
    let b = Rect::new(28.0, 28.0, w - 56.0, h - 56.0);
    let card = Rect::new(b.x + 28.0, b.y + 34.0, 204.0, 204.0);
    let photo = card.inset(16.0);
    bg.paint(c, |c| {
        c.fill(&rect(0.0, 0.0, w, h), hex(0x24252C));
        let back = Rect::new(b.x - 46.0, b.y - 60.0, b.w + 130.0, b.h + 120.0).rrect(6.0);
        c.fill(&xf(&back, rot_at(deg(-2.2), b.cx(), b.cy())), P.cobalt);
        let mid = Rect::new(b.x + 30.0, b.y - 24.0, b.w + 36.0, b.h + 48.0).rrect(6.0);
        c.fill(&xf(&mid, rot_at(deg(1.6), b.cx(), b.cy())), P.orange);
        board(c, b);
        frame(c, card, photo);
    });
    portrait(c, photo, v.photo);
    header(c, b, v);
    cells(c, grid(b), &v.days);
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

const HEADER_HEIGHT: f64 = 250.0;

fn grid(b: Rect) -> Rect {
    let hh = HEADER_HEIGHT;
    Rect::new(b.x + 22.0, b.y + hh, b.w - 44.0, b.h - hh - 44.0)
}

fn header(c: &mut Canvas<'_>, b: Rect, v: &View<'_>) {
    let hh = HEADER_HEIGHT;
    let (nx, name_max) = (b.x + 262.0, 104.0);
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

fn slot_box(f: &Fonts<'_>, d: &Day, s: &Slot, spec: (f64, f64, bool)) -> (SlotBox, bool) {
    let (cell_w, k, tight) = spec;
    let ts = (ROW.main.scaled(k), ROW.sub.scaled(k));
    let (label, _) = time_label(s);
    let pw = pill_w(f, k, &label);
    let mut lim = TitleLimits {
        max_w: title_w(f, cell_w, k, Some(s)),
        max_main: if tight && d.slots.len() > 1 { 1 } else { 2 },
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

fn cell_for(f: &Fonts<'_>, d: &Day, spec: (f64, f64, bool)) -> (Cell, usize, bool) {
    let k = spec.1;
    let mut cell = Cell {
        d: d.clone(),
        slots: Vec::new(),
        stack: Vec::new(),
        h: 0.0,
    };
    let (mut ok, mut lines) = (true, 0);
    let mut content = ROW.slot_gap * k * float(d.slots.len().saturating_sub(1));
    for s in &d.slots {
        let (sb, stack) = slot_box(f, d, s, spec);
        content += sb.h;
        lines += sb.tb.main.len();
        ok = ok && (!sb.tb.cut || k <= SOFT_MIN);
        cell.slots.push(sb);
        cell.stack.push(stack);
    }
    let cs = compact_scale(k);
    cell.h = (content + 26.0 * cs).max(92.0 * cs);
    (cell, lines, ok)
}

struct Built {
    cells: Vec<Cell>,
    total: f64,
    ok: bool,
    lines: usize,
}

fn build(f: &Fonts<'_>, days: &[Day], g: Rect, mode: (f64, bool)) -> Built {
    let (k, tight) = mode;
    let mut cells = Vec::with_capacity(days.len());
    let mut total = CELL_GAP * float(days.len().saturating_sub(1));
    let (mut ok, mut lines) = (true, 0);
    for d in days {
        let (cell, n, cell_ok) = cell_for(f, d, (g.w, k, tight));
        total += cell.h;
        lines += n;
        ok &= cell_ok;
        cells.push(cell);
    }
    Built {
        cells,
        total,
        ok,
        lines,
    }
}

fn fit(f: &Fonts<'_>, days: &[Day], g: Rect) -> (Built, f64) {
    let mut base = None;
    let mut k = super::layout::K_MAX;
    loop {
        let built = build(f, days, g, (k, false));
        let fits = built.total <= g.h;
        let wraps = k > 1.0
            && built.lines > *base.get_or_insert_with(|| build(f, days, g, (1.0, false)).lines);
        if fits && built.ok && !wraps {
            return (built, k);
        }
        if k <= K_MIN {
            break;
        }
        k -= k_step(k);
    }
    let mut k = TIGHT_START;
    loop {
        let built = build(f, days, g, (k, true));
        let fits = built.total <= g.h;
        if fits || k <= K_FLOOR {
            settle_floor(fits);
            return (built, k);
        }
        k -= 0.02;
    }
}

fn cells(c: &mut Canvas<'_>, g: Rect, days: &[Day]) {
    let (built, k) = fit(c.f, days, g);
    let weight = |cell: &Cell| float(cell.slots.len().max(1));
    let wsum: f64 = built.cells.iter().map(weight).sum();
    let slack = (g.h - built.total).max(0.0);
    let mut y = g.y;
    for cell in &built.cells {
        let h = cell.h + slack * weight(cell) / wsum;
        draw_cell(c, Rect::new(g.x, y, g.w, h), cell, k);
        y += h + CELL_GAP;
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

pub fn id_card(c: &mut Canvas<'_>, b: Rect, photo: Option<&Photo>) {
    let pb = b.inset(16.0);
    frame(c, b, pb);
    portrait(c, pb, photo);
}

fn frame(c: &mut Canvas<'_>, b: Rect, pb: Rect) {
    let card = b.rrect(18.0);
    c.shadow(&card, drop(0.0, 4.0, 8.0, rgba(0x000000, 0.30)));
    c.fill(&card, hex(0xEDEDEF));
    c.fill(
        &Rect::new(pb.x - 5.0, pb.y - 5.0, pb.w + 10.0, pb.h + 10.0).rrect(17.0),
        P.orange,
    );
}

fn portrait(c: &mut Canvas<'_>, pb: Rect, photo: Option<&Photo>) {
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
}
