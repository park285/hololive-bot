use super::Status;
use super::kyoko::{CAP_H, CELL_GAP, COLORS, HEAD_W, id_card, pill_w, row_style};
use super::layout::{
    K_FLOOR, K_MIN, Pill, RowStyle, SOFT_MIN, SlotBox, TIGHT_START, TimeKind, TitleLimits,
    compact_scale, k_step, layout_off, layout_title, pill, settle_floor, text_struck, time_label,
};
use super::prepare::{DOW_EN, Day, Slot, View, weekday};
use super::shapes::{paw_unit, shield_unit, stripes};
use crate::draw::canvas::{Canvas, Linear, drop, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{
    Pt, Rect, Shape, circle, dash, deg, ellipse, line, place, poly, pt, rect, rot_at, xf,
};
use crate::draw::num::float;
use crate::draw::text::{Face, Fonts, Txt, center, left, right, tracked, txt};
use crate::schedulecard::theme::Background;

pub struct Look {
    pub bg: Rgba,
    pub paper: Rgba,
    pub cell: Rgba,
    pub off_cell: Rgba,
    pub ink: Rgba,
    pub sub: Rgba,
    pub muted: Rgba,
    pub rule: Rgba,
    pub white: Rgba,
    pub orange: Rgba,
    pub orange_deep: Rgba,
    pub cobalt: Rgba,
    pub yellow: Rgba,
    pub lime: Rgba,
    pub dark: bool,
}

pub const LIGHT: Look = Look {
    bg: hex(0x24252C),
    paper: hex(0xF3F1EC),
    cell: hex(0xFCFBF8),
    off_cell: hex(0xECEAE3),
    ink: hex(0x17181C),
    sub: hex(0x55565C),
    muted: hex(0x76777F),
    rule: hex(0xD8D4CC),
    white: hex(0xFFFFFF),
    orange: hex(0xF26B1D),
    orange_deep: hex(0xC94908),
    cobalt: hex(0x2142E3),
    yellow: hex(0xFFC41F),
    lime: hex(0xB4F02E),
    dark: false,
};

pub const DARK: Look = Look {
    bg: hex(0x0E1017),
    paper: hex(0x181B26),
    cell: hex(0x202433),
    off_cell: hex(0x1A1D29),
    ink: hex(0xF4F3EE),
    sub: hex(0xAEB3C6),
    muted: hex(0x7F859B),
    rule: hex(0x31374D),
    white: hex(0xFFFFFF),
    orange: hex(0xF26B1D),
    orange_deep: hex(0xD85610),
    cobalt: hex(0x2E55FF),
    yellow: hex(0xFFC41F),
    lime: hex(0xB9F536),
    dark: true,
};

const ROW: RowStyle = row_style();
const HEAD_H: f64 = 266.0;
const BLACK: Rgba = hex(0x17181C);

fn hazard(c: &mut Canvas<'_>, tri: &[f64; 6], b: Rect, yellow: Rgba) {
    c.clip(&poly(tri), 1.0, |l| {
        l.fill(&b.shape(), yellow);
        stripes(l, b, (13.0, 13.0, deg(40.0)), BLACK);
    });
}

const fn border(p: &Look) -> Rgba {
    if p.dark { hex(0x3B425C) } else { p.ink }
}

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, p: &Look, bg: Background<'_>) {
    let (w, h) = (c.w, c.h);
    let b = Rect::new(28.0, 28.0, w - 56.0, h - 56.0);
    bg.paint(c, |c| {
        c.fill(&rect(0.0, 0.0, w, h), p.bg);
        let back = Rect::new(b.x - 46.0, b.y - 60.0, b.w + 130.0, b.h + 120.0).rrect(6.0);
        c.fill(&xf(&back, rot_at(deg(-2.2), b.cx(), b.cy())), p.cobalt);
        let mid = Rect::new(b.x + 30.0, b.y - 24.0, b.w + 36.0, b.h + 48.0).rrect(6.0);
        c.fill(&xf(&mid, rot_at(deg(1.6), b.cx(), b.cy())), p.orange);
        hazard(
            c,
            &[0.0, 0.0, 170.0, 0.0, 0.0, 84.0],
            Rect::new(0.0, 0.0, 176.0, 90.0),
            p.yellow,
        );
        hazard(
            c,
            &[w, h, w - 185.0, h, w, h - 84.0],
            Rect::new(w - 190.0, h - 90.0, 195.0, 95.0),
            p.yellow,
        );
        let board = b.rrect(8.0);
        c.shadow(&board, drop(0.0, 7.0, 14.0, rgba(0x000000, 0.38)));
        c.fill(&board, p.paper);
        c.stroke(&b.inset(1.5).rrect(7.0), 3.0, border(p));
        let tape = Rect::new(b.cx() - 210.0, b.y + 3.0, 420.0, 15.0);
        c.clip(&tape.shape(), 1.0, |l| {
            l.fill(&tape.shape(), p.white);
            stripes(l, tape, (11.0, 11.0, deg(38.0)), p.orange);
        });
    });
    header(c, p, b, v);
    let grid = Rect::new(b.x + 22.0, b.y + HEAD_H, b.w - 44.0, b.h - HEAD_H - 44.0);
    cells(c, p, grid, &v.days);
    footer(c, p, b, &v.updated);
}

fn footer(c: &mut Canvas<'_>, p: &Look, b: Rect, updated: &str) {
    let fy = b.bottom() - 23.0;
    for i in 0..14u8 {
        let x = b.x + 28.0 + f64::from(i) * 12.0;
        let col = match i {
            11.. => p.orange,
            8.. => p.cobalt,
            _ => p.ink,
        };
        c.stroke(&line(&[x, fy - 5.5, x + 5.5, fy, x, fy + 5.5]), 2.3, col);
    }
    let gx = b.x + 216.0;
    c.stroke(&circle(gx, fy, 8.0), 1.6, p.ink);
    c.stroke(&ellipse(gx, fy, 4.0, 8.0), 1.3, p.ink);
    c.stroke(&line(&[gx - 8.0, fy, gx + 8.0, fy]), 1.3, p.ink);
    c.text_mid(
        right(
            tracked(19.0, Face::Bold, 0.2),
            updated,
            b.right() - 26.0,
            fy,
        ),
        p.sub,
    );
}

fn header(c: &mut Canvas<'_>, p: &Look, b: Rect, v: &View<'_>) {
    avatar(c, p, b, v);
    let nx = b.x + 280.0;
    let ny = title(c, p, (b, nx), v);
    barcode(c, p, pt(b.right() - 146.0, ny + 44.0));
    period(c, p, (b, pt(nx, b.y + HEAD_H - 36.0)), &v.period);
}

fn avatar(c: &mut Canvas<'_>, p: &Look, b: Rect, v: &View<'_>) {
    let hb = Rect::new(b.x + 24.0, b.y + 24.0, 218.0, 216.0);
    let holder = hb.rrect(22.0);
    c.shadow(&holder, drop(0.0, 5.0, 11.0, rgba(0x000000, 0.36)));
    let stops = [stop(0.0, hex(0x272933)), stop(1.0, hex(0x14151B))];
    c.fill_linear(
        &holder,
        &Linear {
            from: pt(0.0, hb.y),
            to: pt(0.0, hb.bottom()),
            stops: &stops,
        },
    );
    c.stroke_butt(
        &dash(&hb.inset(8.0).rrect(15.0), 8.0, 6.0),
        1.8,
        rgba(0xFFFFFF, 0.65),
    );
    c.fill(
        &Rect::new(hb.cx() - 24.0, hb.y + 12.0, 48.0, 8.0).rrect(4.0),
        hex(0x08090B),
    );
    id_card(
        c,
        Rect::new(hb.x + 17.0, hb.y + 28.0, hb.w - 34.0, hb.h - 45.0),
        v.photo,
    );
    badge_mini(c, pt(hb.right() - 10.0, hb.bottom() - 16.0), 0.54);
    let pm = place(hb.x + 16.0, hb.bottom() - 14.0, 0.40, deg(-14.0));
    let blob = xf(&Rect::new(-48.0, -42.0, 96.0, 84.0).rrect(32.0), pm);
    c.shadow(&blob, drop(0.0, 2.5, 4.0, rgba(0x000000, 0.35)));
    c.stroke(&blob, 8.0, p.white);
    c.fill(&blob, p.yellow);
    c.fill(&xf(&paw_unit(), place(0.0, 5.0, 0.60, 0.0).then(pm)), BLACK);
}

fn title(c: &mut Canvas<'_>, p: &Look, at: (Rect, f64), v: &View<'_>) -> f64 {
    let (b, nx) = at;
    let name_w = b.right() - 178.0 - nx;
    let name_t =
        c.f.fit_size(txt(98.0, Face::Impact), &v.name, (name_w, 40.0));
    let ny = b.y + HEAD_H * 0.38;
    let shown = c.f.clamp(name_t, &v.name, name_w);
    c.text_mid(left(name_t, &shown, nx, ny), p.ink);
    for (i, col) in [p.cobalt, p.orange, p.lime].into_iter().enumerate() {
        let x = b.right() - 160.0 + float(i) * 36.0;
        let sw = if i == 2 { 13.0 } else { 24.0 };
        let sh = poly(&[
            x,
            ny + 32.0,
            x + sw,
            ny + 32.0,
            x + sw + 28.0,
            ny - 32.0,
            x + 28.0,
            ny - 32.0,
        ]);
        c.fill(&sh, col);
        if i == 2 {
            c.stroke(&sh, 1.6, BLACK);
        }
    }
    ny
}

const BARS: [f64; 19] = [
    3.0, 1.5, 4.5, 2.0, 1.5, 5.0, 2.0, 3.0, 1.5, 4.0, 2.0, 1.5, 5.0, 2.5, 3.0, 1.5, 4.0, 2.0, 3.0,
];

fn barcode(c: &mut Canvas<'_>, p: &Look, at: Pt) {
    let mut x = at.x;
    for (i, bw) in BARS.iter().enumerate() {
        if i % 2 == 0 {
            c.fill(&rect(x, at.y, *bw, 16.0), p.ink);
        }
        x += bw + 1.8;
    }
}

fn period(c: &mut Canvas<'_>, p: &Look, at: (Rect, Pt), s: &str) {
    let (b, Pt { x: nx, y: py }) = at;
    let (bg, fg) = if p.dark {
        (p.lime, BLACK)
    } else {
        (BLACK, p.white)
    };
    let pw = pill(
        c,
        Pill {
            x: nx,
            cy: py,
            h: 42.0,
            pad: 20.0,
            t: tracked(24.0, Face::XBold, 0.8),
            s,
        },
        bg,
        fg,
    );
    c.fill(&circle(nx + pw + 22.0, py, 8.5), p.orange);
    c.stroke(&circle(nx + pw + 22.0, py, 8.5), 2.0, p.ink);
    let lx = nx + pw + 44.0;
    c.fill(
        &Rect::new(lx, py - 2.5, b.right() - 30.0 - lx - 66.0, 5.0).rrect(2.5),
        p.ink,
    );
    for (i, col) in [p.cobalt, p.orange, p.ink].into_iter().enumerate() {
        let x = b.right() - 82.0 + float(i) * 17.0;
        c.stroke(&line(&[x, py - 9.0, x + 9.0, py, x, py + 9.0]), 3.4, col);
    }
}

struct Cell {
    d: Day,
    slots: Vec<SlotBox>,
    langs: Vec<&'static str>,
    stack: Vec<bool>,
    h: f64,
}

struct Layout {
    cells: Vec<Cell>,
    lines: usize,
    ok: bool,
    base_pw: f64,
}

#[derive(Clone, Copy)]
struct Frame {
    x0: f64,
    k: f64,
    base_pw: f64,
    cap_h: f64,
    lang_w: f64,
    has_lang: bool,
}

fn split_lang(s: &Slot) -> (&'static str, Slot) {
    let mut cleaned = s.clone();
    let mut lang = "";
    cleaned.tags.clear();
    for t in &s.tags {
        if lang.is_empty() && (t == "EN" || t == "JP") {
            lang = if t == "EN" { "EN" } else { "JP" };
            continue;
        }
        cleaned.tags.push(t.clone());
    }
    (lang, cleaned)
}

fn lang_w(f: &Fonts<'_>, k: f64) -> f64 {
    f.width(ROW.pill.scaled(k * 0.92), "EN") + 18.0 * k
}

fn base_pw(f: &Fonts<'_>, days: &[Day], k: f64) -> f64 {
    let mut w = pill_w(f, k, "00:00");
    for s in days
        .iter()
        .filter(|d| !d.off())
        .flat_map(|d| d.slots.iter())
    {
        let (label, kind) = time_label(s);
        if kind != TimeKind::Changed {
            w = w.max(pill_w(f, k, &label));
        }
    }
    w
}

fn has_lang(days: &[Day]) -> bool {
    days.iter()
        .flat_map(|d| d.slots.iter())
        .any(|s| s.tags.iter().any(|t| t == "EN" || t == "JP"))
}

struct Measure {
    gw: f64,
    k: f64,
    base_pw: f64,
    has_lang: bool,
    tight: bool,
}

fn slot_box(f: &Fonts<'_>, d: &Day, s: Slot, m: &Measure) -> (SlotBox, bool) {
    let k = m.k;
    let (label, kind) = time_label(&s);
    let pw = pill_w(f, k, &label);
    let stack = !d.off() && kind == TimeKind::Changed && pw > m.base_pw * 1.15;
    let mut tw = m.gw - HEAD_W - 40.0;
    if !stack {
        tw -= m.base_pw.max(pw) + ROW.gutter * k;
        if m.has_lang {
            tw -= lang_w(f, k) + 9.0 * k;
        }
    }
    let mut lim = TitleLimits {
        max_w: tw,
        max_main: if m.tight && d.slots.len() > 1 { 1 } else { 2 },
        max_sub: 1,
        with_tags: true,
    };
    if d.off() {
        (lim.max_main, lim.max_sub, lim.with_tags) = (1, 0, false);
    }
    let tb = layout_title(f, &s, (ROW.main.scaled(k), ROW.sub.scaled(k)), lim);
    let h = if stack {
        CAP_H * k + 6.0 * k + tb.height()
    } else {
        tb.height().max(ROW.min_slot * k)
    };
    (SlotBox { s, tb, h }, stack)
}

fn measure_cell(f: &Fonts<'_>, d: &Day, m: &Measure) -> (Cell, usize, bool) {
    let k = m.k;
    let mut cell = Cell {
        d: d.clone(),
        slots: Vec::new(),
        langs: Vec::new(),
        stack: Vec::new(),
        h: 0.0,
    };
    let mut content = ROW.slot_gap * k * float(d.slots.len().saturating_sub(1));
    let (mut ok, mut lines) = (true, 0);
    for raw in &d.slots {
        let (lang, s) = split_lang(raw);
        let (sb, stack) = slot_box(f, d, s, m);
        content += sb.h;
        lines += sb.tb.main.len();
        ok = ok && (!sb.tb.cut || k <= SOFT_MIN);
        cell.slots.push(sb);
        cell.langs.push(lang);
        cell.stack.push(stack);
    }
    let cs = compact_scale(k);
    cell.h = (content + 24.0 * cs).max(90.0 * cs);
    (cell, lines, ok)
}

fn build(f: &Fonts<'_>, g: Rect, days: &[Day], mode: (f64, bool, bool)) -> Layout {
    let (k, has_lang, tight) = mode;
    let m = Measure {
        gw: g.w,
        k,
        base_pw: base_pw(f, days, k),
        has_lang,
        tight,
    };
    let mut cells = Vec::with_capacity(days.len());
    let mut total = CELL_GAP * (float(days.len()) - 1.0);
    let (mut ok, mut lines) = (true, 0);
    for d in days {
        let (cell, n, cell_ok) = measure_cell(f, d, &m);
        total += cell.h;
        lines += n;
        ok = ok && cell_ok;
        cells.push(cell);
    }
    Layout {
        cells,
        lines,
        ok: ok && total <= g.h,
        base_pw: m.base_pw,
    }
}

fn fit(f: &Fonts<'_>, g: Rect, days: &[Day], kl: (f64, bool)) -> (Layout, f64) {
    let (k_max, has_lang) = kl;
    let mut base: Option<usize> = None;
    let mut k = k_max;
    loop {
        let l = build(f, g, days, (k, has_lang, false));
        let mut ok = l.ok;
        if k > 1.0 {
            let base = *base.get_or_insert_with(|| build(f, g, days, (1.0, has_lang, false)).lines);
            ok = ok && l.lines <= base;
        }
        if ok {
            return (l, k);
        }
        if k <= K_MIN {
            break;
        }
        k -= k_step(k);
    }
    let mut k = TIGHT_START;
    loop {
        let l = build(f, g, days, (k, has_lang, true));
        if l.ok || k <= K_FLOOR {
            settle_floor(l.ok);
            return (l, k);
        }
        k -= 0.02;
    }
}

fn cells(c: &mut Canvas<'_>, p: &Look, g: Rect, days: &[Day]) {
    let hl = has_lang(days);
    let (l, k) = fit(c.f, g, days, (super::layout::K_MAX, hl));
    let wt = |cell: &Cell| float(cell.slots.len().max(1));
    let mut total = CELL_GAP * (float(l.cells.len()) - 1.0);
    let mut weight = 0.0;
    for cell in &l.cells {
        total += cell.h;
        weight += wt(cell);
    }
    let slack = (g.h - total).max(0.0);
    let frame = Frame {
        x0: g.x + 5.0 + HEAD_W + 16.0,
        k,
        base_pw: l.base_pw,
        cap_h: CAP_H * k,
        lang_w: lang_w(c.f, k),
        has_lang: hl,
    };
    let mut y = g.y;
    for cell in &l.cells {
        let h = cell.h + slack * wt(cell) / weight;
        draw_cell(c, p, Rect::new(g.x, y, g.w, h), (cell, frame));
        y += h + CELL_GAP;
    }
}

fn cell_frame(c: &mut Canvas<'_>, p: &Look, b: Rect, d: &Day) {
    c.fill(&b.shape(), if d.off() { p.off_cell } else { p.cell });
    c.stroke(&b.shape(), 2.4, border(p));
    let hb = Rect::new(b.x + 5.0, b.y + 5.0, HEAD_W, b.h - 10.0);
    c.fill(&hb.shape(), if p.dark { hex(0x11131C) } else { BLACK });
    let dk = (hb.h / 100.0).min(1.0);
    c.text_mid(
        center(
            txt(56.0 * dk, Face::Impact),
            &d.date.day().to_string(),
            hb.cx(),
            hb.cy() - 14.0 * dk,
        ),
        p.white,
    );
    dow_tab(c, p, d, (hb, dk));
}

fn dow_tab(c: &mut Canvas<'_>, p: &Look, d: &Day, at: (Rect, f64)) {
    let (hb, dk) = at;
    let (tab, fg, weekend) = match weekday(d.date) {
        6 => (p.cobalt, p.white, true),
        0 => (p.orange, BLACK, true),
        _ => (hex(0x2E303A), p.white, false),
    };
    let ty = hb.cy() + 29.0 * dk;
    let (tw, th, x) = (62.0 * dk, 22.0 * dk, hb.cx());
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
    if !weekend {
        c.fill(
            &rect(
                x - tw / 2.0 - 4.0 * dk,
                ty + th / 2.0 - 2.2 * dk,
                tw,
                2.2 * dk,
            ),
            p.orange,
        );
    }
    c.text_mid(
        center(
            tracked(15.5 * dk, Face::XBold, 1.4),
            DOW_EN[weekday(d.date)],
            x,
            ty,
        ),
        fg,
    );
}

fn draw_cell(c: &mut Canvas<'_>, p: &Look, b: Rect, cf: (&Cell, Frame)) {
    let (cell, fr) = cf;
    let (d, k, x0) = (&cell.d, fr.k, fr.x0);
    cell_frame(c, p, b, d);
    if d.slots.is_empty() {
        c.fill(&Rect::new(x0, b.cy() - 2.0, 30.0, 4.0).rrect(2.0), p.rule);
        return;
    }
    if d.off() {
        c.fill(
            &xf(&paw_unit(), place(x0 + 22.0, b.cy(), 0.40, deg(-12.0))),
            p.yellow,
        );
        let off_t = tracked(32.0 * k, Face::XBold, 2.0);
        let off = layout_off(
            c.f,
            &d.slots[0],
            (off_t, ROW.sub.scaled(k)),
            b.right() - 14.0 - x0 - 54.0,
        );
        off.draw(c, pt(x0 + 54.0, b.cy()), (p.sub, p.sub));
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
            c.fill(&rect(x0, gy - 0.7, b.right() - 14.0 - x0, 1.4), p.rule);
        }
        slot(c, (p, fr), (sb, cell.langs[j], cell.stack[j]), sy);
        sy += sb.h + ROW.slot_gap * k;
    }
}

fn slot(c: &mut Canvas<'_>, pf: (&Look, Frame), what: (&SlotBox, &str, bool), sy: f64) {
    let ((p, fr), (sb, lang, stacked)) = (pf, what);
    let (k, x0) = (fr.k, fr.x0);
    let (top, pcy) = if stacked {
        (sy + fr.cap_h + 6.0 * k, sy + fr.cap_h / 2.0)
    } else {
        let top = sy + (sb.h - sb.tb.height()) / 2.0;
        (top, top + sb.tb.main_lh / 2.0)
    };
    let (label, kind) = time_label(&sb.s);
    let mut w = pill_w(c.f, k, &label);
    if !stacked {
        w = w.max(fr.base_pw);
    }
    let body = Rect::new(x0, pcy - fr.cap_h / 2.0, w, fr.cap_h).rrect(fr.cap_h / 2.0);
    time_pill(
        c,
        p,
        (kind, &label, &body),
        (pt(x0 + w / 2.0, pcy), ROW.pill.scaled(k)),
    );
    let canceled = sb.s.status == Status::Cancelled;
    let lang_at = pt(x0 + w + 9.0 * k, pcy);
    let mut title_x = x0;
    if stacked {
        lang_tag(c, (p, fr), (lang, canceled), lang_at);
    } else {
        title_x = x0 + w + ROW.gutter * k;
        if fr.has_lang {
            lang_tag(c, (p, fr), (lang, canceled), lang_at);
            title_x = x0 + w + 9.0 * k + fr.lang_w + ROW.gutter * k;
        }
    }
    let main = if canceled { p.muted } else { p.ink };
    sb.tb.draw(c, pt(title_x, top), (main, p.sub));
}

fn time_pill(c: &mut Canvas<'_>, p: &Look, what: (TimeKind, &str, &Shape), at: (Pt, Txt)) {
    let ((kind, label, body), (Pt { x: cx, y: pcy }, cap_t)) = (what, at);
    match kind {
        TimeKind::Unsure => {
            c.fill(body, if p.dark { hex(0x181B26) } else { p.white });
            c.stroke_butt(&dash(body, 5.0, 4.0), 2.2, p.ink);
            c.text_mid(center(cap_t, label, cx, pcy), p.ink);
        }
        TimeKind::Changed => {
            c.fill(body, p.orange);
            c.text_mid(center(cap_t, label, cx, pcy), BLACK);
        }
        TimeKind::Cancelled => {
            c.fill(body, p.rule);
            let lw = c.f.width(cap_t, label);
            text_struck(c, left(cap_t, label, cx - lw / 2.0, pcy), p.muted);
        }
        TimeKind::Plain => {
            c.fill(body, if p.dark { hex(0x2F354C) } else { BLACK });
            c.text_mid(center(cap_t, label, cx, pcy), p.white);
        }
        TimeKind::None => {}
    }
}

fn lang_tag(c: &mut Canvas<'_>, pf: (&Look, Frame), what: (&str, bool), at: Pt) {
    let ((p, fr), (lang, canceled)) = (pf, what);
    if lang.is_empty() {
        return;
    }
    let mut fill = if lang == "JP" {
        p.orange_deep
    } else {
        p.cobalt
    };
    let mut fg = p.white;
    if canceled {
        (fill, fg) = (p.rule, p.muted);
    }
    c.fill(
        &Rect::new(at.x, at.y - fr.cap_h / 2.0, fr.lang_w, fr.cap_h).rrect(8.0 * fr.k),
        fill,
    );
    c.text_mid(
        center(
            ROW.pill.scaled(fr.k * 0.92),
            lang,
            at.x + fr.lang_w / 2.0,
            at.y,
        ),
        fg,
    );
}

fn badge_mini(c: &mut Canvas<'_>, at: Pt, s: f64) {
    let (bcx, bcy) = (at.x, at.y);
    let outer = xf(&shield_unit(), place(bcx, bcy, s * 1.08, 0.0));
    c.shadow(&outer, drop(0.0, 4.0 * s, 8.0 * s, rgba(0x000000, 0.5)));
    c.fill(&outer, hex(0x8E6212));
    let body = xf(&shield_unit(), place(bcx, bcy, s, 0.0));
    let stops = [
        stop(0.0, hex(0xFFE894)),
        stop(0.5, hex(0xF0BE3C)),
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
    let ecy = bcy - 4.0 * s;
    c.fill(&circle(bcx, ecy, 33.0 * s), hex(0xFFFFFF));
    c.fill(&circle(bcx, ecy, 29.0 * s), COLORS.cobalt);
    c.fill(
        &xf(&paw_unit(), place(bcx, ecy + 2.5 * s, 0.36 * s, 0.0)),
        hex(0xFFFFFF),
    );
}
