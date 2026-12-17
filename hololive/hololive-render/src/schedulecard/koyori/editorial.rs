use std::f64::consts::PI;

use super::{
    HASHTAG, OffInks, SlotPalette, TagMode, TimeMode, benzene_ring, draw_off_inline,
    draw_photo_clipped, draw_time_mark, draw_title_block, empty_dash, fit_name, necktie_charm,
};
use crate::draw::canvas::{Canvas, drop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Arc, Rect, Shape, circle, dash, deg, line, poly, pt, rect};
use crate::draw::num::float;
use crate::draw::text::{Face, Fonts, center, left, right, tracked, txt};
use crate::schedulecard::layout::{
    K_FLOOR, K_MAX, K_MIN, RowStyle, SOFT_MIN, SlotBox, TIGHT_START, TimeKind, TitleLimits,
    compact_scale, k_step, layout_title, settle_floor, time_label,
};
use crate::schedulecard::prepare::{DOW_EN, DOW_KO, Day, View, weekday};
use crate::schedulecard::shapes::{heart, pose};
use crate::schedulecard::theme::Background;

const BLUSH: Rgba = hex(0xF6DCE6);
const IVORY: Rgba = hex(0xFDF9FA);
const PLUM: Rgba = hex(0x472335);
const MAUVE: Rgba = hex(0x8D6376);
const ROSE: Rgba = hex(0xE03A76);
const GOLD: Rgba = hex(0xCF9C42);
const MINT: Rgba = hex(0x199CA8);
const WHITE: Rgba = hex(0xFFFFFF);

const ROW: RowStyle = RowStyle {
    main: txt(28.8, Face::Bold),
    sub: txt(18.2, Face::Bold),
    time: tracked(22.0, Face::XBold, 0.3),
    pill: tracked(20.5, Face::Sign, 0.3),
    cap_pad: 4.0,
    gutter: 16.0,
    min_slot: 36.0,
    slot_gap: 8.6,
};

fn slot_pal() -> SlotPalette {
    SlotPalette {
        ink: PLUM,
        sub: MAUVE,
        muted: hex(0xBC9FAD),
        time_fg: ROSE,
        unsure_fg: MINT,
        unsure_line: MINT,
        changed_bg: GOLD,
        changed_fg: hex(0xD12262),
        time_mode: TimeMode::TypoOnly,
        tag_mode: TagMode::BoldText {
            fg: hex(0xB32F63),
            dot: hex(0xDBA6BC),
        },
        mark: rgba(0xFFE080, 0.65),
        sep: hex(0xF0DAE3),
        sep_solid: false,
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
        rgba(0xE03A76, 0.34),
    );
    backdrop_rules(c);
}

fn backdrop_rules(c: &mut Canvas<'_>) {
    c.stroke(&line(&[286.0, 94.0, 1002.0, 94.0]), 1.3, GOLD);
    c.fill(&rect(288.0, 206.0, 52.0, 3.6), ROSE);
    benzene_ring(
        c,
        pose(954.0, 232.0, 22.0, deg(-12.0)),
        rgba(0xE03A76, 0.28),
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
    c.stroke(&inner, 1.4, rgba(0xE03A76, 0.52));
    necktie_charm(c, pose(242.0, 254.0, 0.92, deg(-14.0)), ROSE, WHITE);
    c.text_mid(
        left(tracked(13.5, Face::XBold, 2.4), "HAKUI KOYORI", 286.0, 76.0),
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
            tracked(14.5, Face::XBold, 2.4),
            "WEEKLY SCHEDULE",
            354.0,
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
        TimeKind::Plain | TimeKind::Cancelled => f.width(ROW.time.scaled(k), &lbl).max(base_w),
        TimeKind::Unsure | TimeKind::Changed => f.width(ROW.pill.scaled(k), &lbl).max(base_w),
        TimeKind::None => 0.0,
    }
}

fn build_right(
    f: &Fonts<'_>,
    days: &[Day],
    area: Rect,
    mode: (f64, bool),
) -> (Vec<RightCell>, usize, bool) {
    let (k, tight) = mode;
    let inner_w = area.right() - 4.0 - 206.0;
    let base_w = 72.0 * k;
    let mut cells = Vec::with_capacity(days.len());
    let (mut total, mut lines, mut ok) = (0.0, 0usize, true);
    for d in days {
        let (cell, n, cell_ok) = measure_right_day(f, d, (inner_w, base_w), (k, tight));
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
    mode: (f64, bool),
) -> (RightCell, usize, bool) {
    let ((inner_w, base_w), (k, tight)) = (widths, mode);
    let mut slots = Vec::with_capacity(d.slots.len());
    let mut cap_w = Vec::with_capacity(d.slots.len());
    let mut content = ROW.slot_gap * k * float(d.slots.len().saturating_sub(1));
    let (mut lines, mut ok) = (0usize, true);
    for s in &d.slots {
        let cw = slot_cap_w(f, s, k, base_w);
        let max_w = (inner_w - cw - ROW.gutter * k).max(160.0);
        let lim = TitleLimits {
            max_w,
            max_main: if d.off() || (tight && d.slots.len() > 1) {
                1
            } else {
                2
            },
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
    let cs = compact_scale(k);
    let h = (76.0 * cs).max(content + 24.0 * cs);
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
    let mut fit = fit_right_scale(f, days, area);
    let total: f64 = fit.cells.iter().map(|c| c.h).sum();
    let extra = (area.h - total).max(0.0) / float(fit.cells.len());
    for cell in &mut fit.cells {
        cell.h += extra;
    }
    fit
}

fn fit_right_scale(f: &Fonts<'_>, days: &[Day], area: Rect) -> RightFit {
    let mut base: Option<usize> = None;
    let mut k = K_MAX;
    loop {
        let (cells, lines, raw_ok) = build_right(f, days, area, (k, false));
        let mut ok = raw_ok;
        if k > 1.0 {
            let b = *base.get_or_insert_with(|| build_right(f, days, area, (1.0, false)).1);
            ok = ok && lines <= b;
        }
        if ok {
            return RightFit { cells, k };
        }
        if k <= K_MIN {
            break;
        }
        k -= k_step(k);
    }
    let mut k = TIGHT_START;
    loop {
        let (cells, _, raw_ok) = build_right(f, days, area, (k, true));
        if raw_ok || k <= K_FLOOR {
            settle_floor(raw_ok);
            return RightFit { cells, k };
        }
        k -= 0.02;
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
            c.stroke(&line(&[area.x, ry, area.right(), ry]), 1.3, hex(0xE6C9D6));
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
        &poly(&[86.0, cy - 4.0, 90.0, cy, 86.0, cy + 4.0, 82.0, cy]),
        gem_c,
    );
    let dk = (rh / 76.0).min(1.0);
    let day = format!("{:02}", d.date.day());
    let dow = format!("{} · {}", DOW_EN[wd], DOW_KO[wd]);
    c.text_mid(
        center(txt(42.0 * dk, Face::Sign), &day, 134.0, cy - 11.0 * dk),
        num_c,
    );
    c.text_mid(
        center(
            tracked(13.0 * dk, Face::XBold, 1.0 * dk),
            &dow,
            134.0,
            cy + 21.0 * dk,
        ),
        dow_c,
    );
    let pad = (14.0 * dk).max(4.0);
    c.stroke(
        &line(&[184.0, ry + pad, 184.0, ry + rh - pad]),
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
    for (j, sb) in cell.slots.iter().enumerate() {
        if j > 0 {
            let gy = sy - ROW.slot_gap * k / 2.0;
            c.stroke_butt(&dash(&line(&[206.0, gy, xr, gy]), 4.0, 5.5), 1.2, pal.sep);
        }
        let cy = sy + sb.h / 2.0;
        let cw = cell.cap_w[j];
        draw_title_block(c, &sb.tb, pt(206.0, cy - sb.tb.height() / 2.0), &pal);
        if cw > 0.0 {
            draw_time_mark(c, &sb.s, (xr - cw, cy, cw, true), (&pal, &ROW, k));
        }
        sy += sb.h + ROW.slot_gap * k;
    }
}

fn footer(c: &mut Canvas<'_>, updated: &str) {
    c.text_mid(
        left(
            tracked(14.5, Face::XBold, 1.8),
            "HAKUI KOYORI",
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
