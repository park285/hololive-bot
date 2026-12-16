use std::f64::consts::PI;

use super::{
    HASHTAG, OffInks, SlotPalette, benzene_double, draw_off_inline, draw_photo_clipped,
    draw_time_capsule, draw_title_block, empty_dash, fit_name, necktie_charm,
};
use crate::draw::canvas::{Canvas, drop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Arc, Rect, Shape, circle, dash, deg, line, poly, pt, rect};
use crate::draw::num::float;
use crate::draw::text::{Face, Fonts, center, left, right, tracked, txt};
use crate::schedulecard::layout::{
    K_MAX, K_MIN, RowStyle, SOFT_MIN, SlotBox, TimeKind, TitleLimits, layout_title, time_label,
};
use crate::schedulecard::prepare::{DOW_EN, DOW_KO, Day, View, fit_folded, weekday};
use crate::schedulecard::shapes::{heart, pose};
use crate::schedulecard::theme::Background;

const BLUSH: Rgba = hex(0xF6DCE6);
const IVORY: Rgba = hex(0xFDF9FA);
const PLUM: Rgba = hex(0x472335);
const MAUVE: Rgba = hex(0x8D6376);
const ROSE: Rgba = hex(0xE63E7A);
const GOLD: Rgba = hex(0xD4A146);
const MINT: Rgba = hex(0x1EAAB5);
const WHITE: Rgba = hex(0xFFFFFF);

const ROW: RowStyle = RowStyle {
    main: txt(28.8, Face::Bold),
    sub: txt(18.2, Face::Bold),
    time: tracked(19.8, Face::XBold, 0.2),
    pill: tracked(17.6, Face::XBold, 0.2),
    cap_pad: 12.0,
    gutter: 16.0,
    min_slot: 36.0,
    slot_gap: 8.6,
};

fn slot_pal() -> SlotPalette {
    SlotPalette {
        ink: PLUM,
        sub: MAUVE,
        muted: hex(0xBC9FAD),
        time_bg: hex(0xFBEBF1),
        time_fg: ROSE,
        time_border: Some(hex(0xF2C0D3)),
        unsure_bg: hex(0xEEF9FA),
        unsure_fg: MINT,
        unsure_border: MINT,
        changed_bg: ROSE,
        changed_fg: WHITE,
        changed_border: None,
        cancelled_bg: hex(0xF4EDF0),
        tag_bg: hex(0xFAF0F4),
        tag_border: Some(hex(0xE5B9CB)),
        tag_fg: hex(0xB83065),
        mark: rgba(0xFFE080, 0.65),
        sep: hex(0xF0DAE3),
        sep_solid: false,
        cap_rx: 15.2,
        cap_h_base: 30.5,
    }
}

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    bg.paint(c, backdrop);
    header(c, v);
    rows(c, Rect::new(68.0, 318.0, 936.0, 1024.0), v);
    footer(c, &v.updated);
}

fn arch_shape(x0: f64, y_top: f64, r: f64, bot: f64) -> Shape {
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

fn backdrop(c: &mut Canvas<'_>) {
    c.tile((24.0, 24.0), |t| {
        let side = f64::from(t.img.rect.dx()) / t.s;
        t.fill(&rect(0.0, 0.0, side, side), BLUSH);
        let mut dots = Shape::default();
        let mut y = 12.0;
        while y < side {
            let mut x = 12.0;
            while x < side {
                dots.add(circle(x, y, 1.4));
                x += 24.0;
            }
            y += 24.0;
        }
        t.fill(&dots, rgba(0xFFFFFF, 0.55));
    });
    let page = Rect::new(34.0, 28.0, 1012.0, 1380.0).rrect(8.0);
    c.shadow(&page, drop(6.0, 6.0, 12.0, rgba(0xCFA6B7, 0.38)));
    c.fill(&page, IVORY);
    c.stroke(&Rect::new(46.0, 40.0, 988.0, 1356.0).rrect(4.0), 1.6, GOLD);
    c.stroke(
        &Rect::new(52.0, 46.0, 976.0, 1344.0).rrect(2.0),
        1.0,
        rgba(0xE63E7A, 0.35),
    );
    backdrop_rules(c);
}

fn backdrop_rules(c: &mut Canvas<'_>) {
    c.stroke(&line(&[286.0, 94.0, 1002.0, 94.0]), 1.3, GOLD);
    c.fill(&rect(288.0, 206.0, 54.0, 4.0), ROSE);
    benzene_double(
        c,
        pose(924.0, 232.0, 19.0, deg(-12.0)),
        rgba(0xE63E7A, 0.28),
        1.8,
    );
    c.stroke(&line(&[68.0, 302.0, 1004.0, 302.0]), 2.2, PLUM);
    c.stroke(&line(&[68.0, 307.0, 1004.0, 307.0]), 1.0, GOLD);
    c.stroke(&line(&[68.0, 1352.0, 1004.0, 1352.0]), 1.2, GOLD);
}

fn header(c: &mut Canvas<'_>, v: &View<'_>) {
    let outer = arch_shape(68.0, 54.0, 90.0, 274.0);
    let inner = arch_shape(76.0, 62.0, 82.0, 266.0);
    c.fill(&outer, WHITE);
    c.stroke(&outer, 2.2, GOLD);
    draw_photo_clipped(
        c,
        v.photo,
        &inner,
        (Rect::new(66.0, 64.0, 186.0, 206.0), hex(0xF8D7E4)),
    );
    c.stroke(&inner, 1.4, rgba(0xE63E7A, 0.55));
    necktie_charm(c, pose(242.0, 254.0, 0.92, deg(-14.0)), ROSE, WHITE);
    c.text_mid(
        left(
            tracked(13.5, Face::XBold, 2.6),
            "VOL. 06   ·   HAKUI KOYORI",
            286.0,
            76.0,
        ),
        GOLD,
    );
    c.text_mid(
        right(
            tracked(13.5, Face::XBold, 2.0),
            "SECRET SOCIETY holoX",
            1002.0,
            76.0,
        ),
        MAUVE,
    );
    let (name_t, shown) = fit_name(c, tracked(76.0, Face::XBold, 2.0), &v.name, 712.0);
    c.text_mid(left(name_t, &shown, 284.0, 158.0), PLUM);
    c.text_mid(
        left(
            tracked(15.0, Face::XBold, 2.2),
            "WEEKLY SCHEDULE  ·  WHITE COAT EDITION",
            356.0,
            208.0,
        ),
        MAUVE,
    );
    let per_t = tracked(34.0, Face::Sign, 1.5);
    c.text_mid(left(per_t, &v.period, 286.0, 254.0), ROSE);
    let dot_x = 286.0 + c.f.width(per_t, &v.period) + 22.0;
    c.fill(&circle(dot_x, 254.0, 3.5), GOLD);
    c.text_mid(
        left(txt(20.0, Face::Bold), HASHTAG, dot_x + 20.0, 254.0),
        MAUVE,
    );
}

struct RightCell {
    d: Day,
    slots: Vec<SlotBox>,
    cap_w: Vec<f64>,
    h: f64,
    content: f64,
}

struct RightFit {
    cells: Vec<RightCell>,
    k: f64,
}

fn slot_cap_w(f: &Fonts<'_>, s: &crate::schedulecard::prepare::Slot, k: f64, base_w: f64) -> f64 {
    let (lbl, kind) = time_label(s);
    match kind {
        TimeKind::Plain | TimeKind::Cancelled => {
            (f.width(ROW.time.scaled(k), &lbl) + 24.0 * k).max(base_w)
        }
        TimeKind::Unsure | TimeKind::Changed => {
            (f.width(ROW.pill.scaled(k), &lbl) + 24.0 * k).max(base_w)
        }
        TimeKind::None => 0.0,
    }
}

fn build_right(f: &Fonts<'_>, days: &[Day], area: Rect, k: f64) -> (Vec<RightCell>, usize, bool) {
    let inner_w = area.right() - 4.0 - 206.0;
    let base_w = 88.0 * k;
    let mut cells = Vec::with_capacity(days.len());
    let (mut total, mut lines, mut ok) = (0.0, 0usize, true);
    for d in days {
        let (cell, n, cell_ok) = measure_right_day(f, d, (inner_w, base_w), k);
        total += cell.h;
        lines += n;
        ok = ok && cell_ok;
        cells.push(cell);
    }
    (cells, lines, ok && total <= area.h)
}

fn measure_right_day(
    f: &Fonts<'_>,
    d: &Day,
    widths: (f64, f64),
    k: f64,
) -> (RightCell, usize, bool) {
    let (inner_w, base_w) = widths;
    let mut slots = Vec::with_capacity(d.slots.len());
    let mut cap_w = Vec::with_capacity(d.slots.len());
    let mut content = ROW.slot_gap * k * float(d.slots.len().saturating_sub(1));
    let (mut lines, mut ok) = (0usize, true);
    for s in &d.slots {
        let cw = slot_cap_w(f, s, k, base_w);
        let max_w = (inner_w - cw - ROW.gutter * k).max(160.0);
        let lim = TitleLimits {
            max_w,
            max_main: if d.off() { 1 } else { 2 },
            max_sub: if d.off() {
                0
            } else if d.slots.len() == 1 {
                2
            } else {
                1
            },
            with_tags: !d.off(),
        };
        let tb = layout_title(f, s, (ROW.main.scaled(k), ROW.sub.scaled(k)), lim);
        let sh = tb.height().max(ROW.min_slot * k);
        content += sh;
        lines += tb.main.len();
        ok = ok && (!tb.cut || k <= SOFT_MIN);
        slots.push(SlotBox {
            s: s.clone(),
            tb,
            h: sh,
        });
        cap_w.push(cw);
    }
    let h = 76.0_f64.max(content + 24.0);
    (
        RightCell {
            d: d.clone(),
            slots,
            cap_w,
            h,
            content,
        },
        lines,
        ok,
    )
}

fn fit_right_rows(f: &Fonts<'_>, days: &[Day], area: Rect) -> RightFit {
    let (mut fit, _) = fit_folded(days, |d| fit_right_scale(f, d, area));
    let total: f64 = fit.cells.iter().map(|c| c.h).sum();
    let extra = (area.h - total).max(0.0) / float(fit.cells.len());
    for cell in &mut fit.cells {
        cell.h += extra;
    }
    fit
}

fn fit_right_scale(f: &Fonts<'_>, days: &[Day], area: Rect) -> (RightFit, bool) {
    let mut base: Option<usize> = None;
    let mut k = K_MAX;
    loop {
        let (cells, lines, raw_ok) = build_right(f, days, area, k);
        let mut ok = raw_ok;
        if k > 1.0 {
            let b = *base.get_or_insert_with(|| build_right(f, days, area, 1.0).1);
            ok = ok && lines <= b;
        }
        if ok || k <= K_MIN {
            return (RightFit { cells, k }, raw_ok);
        }
        k -= 0.03;
    }
}

fn rows(c: &mut Canvas<'_>, area: Rect, v: &View<'_>) {
    let fit = fit_right_rows(c.f, &v.days, area);
    let mut ry = area.y;
    for (i, cell) in fit.cells.iter().enumerate() {
        if cell.d.off() {
            c.fill(&rect(area.x, ry, area.w, cell.h), hex(0xFAF1F5));
        }
        if i > 0 {
            c.stroke(&line(&[area.x, ry, area.right(), ry]), 1.4, hex(0xE6C9D6));
        }
        day_row(c, cell, (ry, area.right() - 4.0), fit.k);
        ry += cell.h;
    }
}

fn day_row(c: &mut Canvas<'_>, cell: &RightCell, span: (f64, f64), k: f64) {
    let (ry, xr) = span;
    let cy = ry + cell.h / 2.0;
    date_margin(c, &cell.d, (ry, cell.h, cy));
    if cell.d.slots.is_empty() {
        empty_dash(c, 206.0, cy, hex(0xE6C9D6));
    } else if cell.d.off() {
        off_row(c, &cell.d, (cy, xr), k);
    } else {
        draw_right_slots(c, cell, (ry + (cell.h - cell.content) / 2.0, xr), k);
    }
}

fn date_margin(c: &mut Canvas<'_>, d: &Day, at: (f64, f64, f64)) {
    let (ry, rh, cy) = at;
    let wd = weekday(d.date);
    let (num_c, dow_c, gem_c) = match wd {
        6 => (MINT, MINT, MINT),
        0 => (ROSE, ROSE, ROSE),
        _ => (PLUM, MAUVE, GOLD),
    };
    c.fill(
        &poly(&[78.0, cy - 5.0, 83.0, cy, 78.0, cy + 5.0, 73.0, cy]),
        gem_c,
    );
    let day = format!("{:02}", d.date.day());
    let dow = format!("{} · {}", DOW_EN[wd], DOW_KO[wd]);
    c.text_mid(center(txt(42.0, Face::Sign), &day, 132.0, cy - 11.0), num_c);
    c.text_mid(
        center(tracked(13.0, Face::XBold, 1.0), &dow, 132.0, cy + 21.0),
        dow_c,
    );
    c.stroke(
        &line(&[184.0, ry + 14.0, 184.0, ry + rh - 14.0]),
        1.2,
        hex(0xEBD2DD),
    );
}

fn off_row(c: &mut Canvas<'_>, d: &Day, at: (f64, f64), k: f64) {
    let (cy, xr) = at;
    let pal = slot_pal();
    c.fill(&heart(216.0, cy, 7.5), ROSE);
    let off_inks = OffInks {
        main: ROSE,
        sub: MAUVE,
        mark: pal.mark,
    };
    draw_off_inline(
        c,
        &d.slots[0],
        (pt(234.0, cy), (xr - 340.0).max(160.0)),
        (ROW.main.scaled(k), ROW.sub.scaled(k), off_inks),
    );
    c.text_mid(
        right(tracked(14.0, Face::XBold, 2.0), "OFF DAY", xr, cy),
        GOLD,
    );
}

fn draw_right_slots(c: &mut Canvas<'_>, cell: &RightCell, at: (f64, f64), k: f64) {
    let pal = slot_pal();
    let (mut sy, xr) = at;
    let cap_h = pal.cap_h_base * k;
    for (j, sb) in cell.slots.iter().enumerate() {
        if j > 0 {
            let gy = sy - ROW.slot_gap * k / 2.0;
            c.stroke_butt(&dash(&line(&[206.0, gy, xr, gy]), 4.5, 5.0), 1.3, pal.sep);
        }
        let cy = sy + sb.h / 2.0;
        let cw = cell.cap_w[j];
        draw_title_block(c, &sb.tb, pt(206.0, cy - sb.tb.height() / 2.0), &pal);
        if cw > 0.0 {
            draw_time_capsule(c, &sb.s, (xr - cw, cy, cw, cap_h), (&pal, &ROW, k));
        }
        sy += sb.h + ROW.slot_gap * k;
    }
}

fn footer(c: &mut Canvas<'_>, updated: &str) {
    c.text_mid(
        left(
            tracked(14.0, Face::XBold, 1.8),
            "06  |  HAKUI KOYORI  ·  WHITE COAT EDITORIAL",
            70.0,
            1373.0,
        ),
        MAUVE,
    );
    c.text_mid(
        right(tracked(16.5, Face::Bold, 0.2), updated, 1002.0, 1373.0),
        MAUVE,
    );
}
