pub mod aqua;
pub mod hikeshi;
pub mod shrine;

use super::Status;
use super::layout::{TimeKind, layout_off, mark_ink, time_label};
use super::mela::{PLATE_W, lines, off_text_w, tag_size, title};
use super::prepare::{DOW_KO, Day, Slot, View, fit_folded, weekday};
use super::shapes::{checker, draw_flame, pose, puffy_star, rounded_diamond, seigaiha, sparkle};
use crate::draw::canvas::{Canvas, Linear, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{
    Affine, Pt, Rect, Shape, circle, dash, deg, line, mv, place, poly, pt, rect, xf,
};
use crate::draw::text::{Face, center, right, tracked, txt};
use std::f64::consts::PI;

pub struct Style {
    pub cap_shadow: Rgba,
    pub cap_outline: Rgba,
    pub cap_fill: Rgba,
    pub cap_cancel_fill: Rgba,
    pub cap_inset: Rgba,
    pub ink: Rgba,
    pub sub: Rgba,
    pub muted: Rgba,
    pub tag_fill: Rgba,
    pub tag_ink: Rgba,
    pub change_fill: Rgba,
    pub change_ink: Rgba,
    pub group_bg: Rgba,
    pub group_stroke: Rgba,
    pub bracket: Rgba,
    pub pillar_out: Rgba,
    pub pillar_in: Rgba,
    pub off_bg: Rgba,
    pub off_wave: Rgba,
    pub off_pill_bg: Rgba,
    pub off_pill_ink: Rgba,
    pub diamond_a: Rgba,
    pub diamond_b: Rgba,
    pub diamond_out: Rgba,
    pub foot_ink: Rgba,
    pub talisman_plate: bool,
}

const WHITE: Rgba = hex(0xFFFFFF);

fn arch_pt(span: (f64, f64, f64, f64), t: f64) -> Pt {
    let (x0, x1, y, sag) = span;
    pt(x0 + (x1 - x0) * t, y + sag * (PI * t).sin())
}

fn shimenawa(c: &mut Canvas<'_>, span: (f64, f64, f64, f64), inks: [Rgba; 3]) {
    let [ink, rope_l, rope_d] = inks;
    let mut arch = Shape::default();
    for i in 0..=48u8 {
        let p = arch_pt(span, f64::from(i) / 48.0);
        if i == 0 {
            arch.move_to(p.x, p.y);
        } else {
            arch.line_to(p.x, p.y);
        }
    }
    c.stroke(&arch, 19.0, ink);
    c.stroke(&arch, 13.0, rope_l);
    c.stroke(&xf(&arch, mv(0.0, 2.0)), 5.5, rope_d);
    for i in 1..18u8 {
        let p = arch_pt(span, f64::from(i) / 18.0);
        c.stroke(
            &line(&[p.x - 4.5, p.y - 6.0, p.x + 4.5, p.y + 6.0]),
            2.0,
            ink,
        );
    }
    for f in [0.20, 0.50, 0.80] {
        let p = arch_pt(span, f);
        let (px, py) = (p.x, p.y + 6.0);
        let shide = poly(&[
            px - 4.5,
            py,
            px + 4.5,
            py,
            px + 8.0,
            py + 10.0,
            px + 1.0,
            py + 11.0,
            px + 5.0,
            py + 21.0,
            px - 3.5,
            py + 23.0,
            px - 8.0,
            py + 13.0,
            px - 1.0,
            py + 12.0,
        ]);
        c.stroke(&shide, 3.2, ink);
        c.fill(&shide, WHITE);
    }
}

fn talisman(c: &mut Canvas<'_>, at: Rect, angle: f64, inks: [Rgba; 3]) {
    let ([fill, ink, accent], w, h) = (inks, at.w, at.h);
    let m = place(at.x, at.y, 1.0, angle);
    let body = xf(&Rect::new(-w / 2.0, -h / 2.0, w, h).rrect(4.0), m);
    c.stroke(&body, 4.0, ink);
    c.fill(&body, fill);
    c.fill(&xf(&circle(0.0, -h * 0.32, w * 0.11), m), ink);
    c.fill(
        &xf(
            &Rect::new(-w * 0.26, -h * 0.14, w * 0.52, h * 0.10).rrect(2.0),
            m,
        ),
        accent,
    );
    c.fill(
        &xf(
            &Rect::new(-w * 0.20, h * 0.04, w * 0.40, h * 0.10).rrect(2.0),
            m,
        ),
        ink,
    );
    c.fill(
        &xf(
            &Rect::new(-w * 0.26, h * 0.22, w * 0.52, h * 0.10).rrect(2.0),
            m,
        ),
        accent,
    );
}

fn matoi(c: &mut Canvas<'_>, cx: f64, top_y: f64, col: Rgba) {
    c.fill(&circle(cx, top_y + 44.0, 42.0), col);
    c.fill(
        &Rect::new(cx - 24.0, top_y + 80.0, 48.0, 22.0).rrect(6.0),
        col,
    );
    for i in 0..5u8 {
        let sx = cx - 34.0 + f64::from(i) * 17.0;
        let sh = 190.0 + f64::from((i % 2) * 28);
        c.fill(
            &Rect::new(sx - 5.0, top_y + 104.0, 10.0, sh).rrect(5.0),
            col,
        );
    }
}

const DAY_GAP: f64 = 11.0;

fn boxes(c: &Canvas<'_>) -> (Rect, Rect) {
    let vb = Rect::new(28.0, 46.0, c.w - 56.0, 290.0);
    (
        vb,
        Rect::new(vb.x, vb.bottom() + 20.0, vb.w, c.h - 76.0 - vb.bottom()),
    )
}

fn table(c: &mut Canvas<'_>, t: Rect, v: (&[Day], &str, f64), st: &Style) {
    let (all, updated, h) = v;
    for (b, days) in super::layout::columns(t, all) {
        column(c, b, days, st);
    }
    c.text_mid(
        right(
            tracked(19.0, Face::Bold, 0.2),
            updated,
            t.right() - 4.0,
            h - 24.0,
        ),
        st.foot_ink,
    );
}

fn column(c: &mut Canvas<'_>, t: Rect, all: &[Day], st: &Style) {
    let usable = Rect::new(t.x, t.y, t.w, t.h - DAY_GAP * gaps(all.len()));
    let k_max = super::layout::K_MAX;
    let (rows, days) = fit_folded(all, |d| lines(c.f, k_max, d, usable));
    let lane = Lane {
        x0: t.x + PLATE_W + 38.0,
        x1: t.right(),
        pitch: rows.pitch,
        cap_h: rows.cap_h.min(102.0),
    };
    let pcx = t.x + PLATE_W / 2.0;
    let (tops, cys) = day_rows(&rows.day_units, t.y, lane.pitch);
    let step = closest_step(&cys, t.h);
    let (first, last) = (cys[0], cys[cys.len() - 1]);
    c.fill(&rect(pcx - 10.0, first, 20.0, last - first), st.pillar_out);
    c.fill(&rect(pcx - 5.5, first, 11.0, last - first), st.pillar_in);
    for (i, d) in days.iter().enumerate() {
        let (cy, block_top) = (cys[i], tops[i]);
        if d.slots.len() >= 2 && !d.off() {
            let block = Rect::new(
                lane.x0,
                block_top,
                lane.x1 - lane.x0,
                lane.pitch * rows.day_units[i],
            );
            group(c, st, block, (pcx, cy, lane.cap_h));
        }
        day_body(
            c,
            st,
            lane,
            DayRow {
                d,
                units: &rows.slot_units[i],
                top: block_top,
                cy,
            },
        );
        day_plate(c, st, d, (pt(pcx, cy), step, lane.cap_h));
    }
}

fn gaps(days: usize) -> f64 {
    f64::from(u8::try_from(days.saturating_sub(1)).unwrap_or(0))
}

fn day_rows(units: &[f64], top: f64, pitch: f64) -> (Vec<f64>, Vec<f64>) {
    let (mut tops, mut cys) = (Vec::new(), Vec::new());
    let mut row_y = top;
    for u in units {
        tops.push(row_y);
        cys.push(row_y + pitch * u / 2.0);
        row_y += pitch * u + DAY_GAP;
    }
    (tops, cys)
}

#[derive(Clone, Copy)]
struct Lane {
    x0: f64,
    x1: f64,
    pitch: f64,
    cap_h: f64,
}

#[derive(Clone, Copy)]
struct DayRow<'a> {
    d: &'a Day,
    units: &'a [f64],
    top: f64,
    cy: f64,
}

fn day_body(c: &mut Canvas<'_>, st: &Style, lane: Lane, day: DayRow<'_>) {
    let DayRow {
        d,
        units,
        top: block_top,
        cy,
    } = day;
    let Lane {
        x0,
        x1,
        pitch,
        cap_h,
    } = lane;
    if d.off() {
        off_row(c, st, d, Rect::new(x0, cy - cap_h / 2.0, x1 - x0, cap_h));
        return;
    }
    if d.slots.is_empty() {
        let sh = Rect::new(x0, cy - cap_h / 2.0, x1 - x0, cap_h).rrect(cap_h / 2.0);
        c.fill(&sh, st.group_bg);
        c.stroke_butt(&dash(&sh, 9.0, 7.0), 2.4, st.group_stroke);
        return;
    }
    let mut before = 0.0;
    for (j, s) in d.slots.iter().enumerate() {
        let u = units[j];
        let sh = cap_h + pitch * (u - 1.0);
        let b = Rect::new(
            x0,
            block_top + pitch * (before + u / 2.0) - sh / 2.0,
            x1 - x0,
            sh,
        );
        slot(c, st, (s, j == 0), (b, cap_h));
        before += u;
    }
}

fn day_plate(c: &mut Canvas<'_>, st: &Style, d: &Day, at: (Pt, f64, f64)) {
    let (p, step, cap_h) = at;
    if st.talisman_plate {
        talisman_date(c, p, ((step - 14.0) / 92.0).min(1.0), d);
    } else {
        diamond_date(
            c,
            p,
            (d, (cap_h * 0.52).min(46.0), (step - 7.0) / 2.0),
            [st.diamond_a, st.diamond_b, st.diamond_out],
        );
    }
}

fn group(c: &mut Canvas<'_>, st: &Style, block: Rect, at: (f64, f64, f64)) {
    let (pcx, cy, cap_h) = at;
    let (x0, x1, top, bh) = (block.x, block.right(), block.y, block.h);
    let gb = Rect::new(x0 - 12.0, top + 1.0, x1 - x0 + 16.0, bh - 2.0);
    c.fill(&gb.rrect(24.0), st.group_bg);
    c.stroke(&gb.rrect(24.0), 1.8, st.group_stroke);
    let bx = x0 - 20.0;
    c.stroke(&line(&[pcx + 42.0, cy, bx, cy]), 4.0, st.bracket);
    let (ya, yb) = (top + cap_h * 0.42, top + bh - cap_h * 0.42);
    c.stroke(
        &line(&[bx + 8.0, ya, bx, ya, bx, yb, bx + 8.0, yb]),
        3.4,
        st.bracket,
    );
}

fn star_badge(c: &mut Canvas<'_>, s: &Shape, fill: Rgba) {
    c.stroke(s, 3.2, WHITE);
    c.fill(s, fill);
}

fn off_row(c: &mut Canvas<'_>, st: &Style, d: &Day, b: Rect) {
    let r = b.h / 2.0;
    c.fill(
        &Rect::new(b.x + 5.0, b.y + 6.0, b.w, b.h).rrect(r),
        st.cap_shadow,
    );
    c.fill(&b.rrect(r), st.cap_outline);
    let inner = Rect::new(b.x + 3.5, b.y + 3.5, b.w - 7.0, b.h - 7.0).rrect(r - 3.5);
    c.clip(&inner, 1.0, |l| {
        l.fill(&inner, st.off_bg);
        seigaiha(l, b, (27.0, 1.7), (st.off_bg, st.off_wave));
    });
    draw_flame(
        c,
        pose(b.x + 92.0, b.cy() - 2.0, b.h * 0.64, deg(-8.0)),
        WHITE,
        2.6,
    );
    talisman(
        c,
        Rect::new(b.right() - 92.0, b.cy(), b.h * 0.36, b.h * 0.60),
        deg(10.0),
        [hex(0xFFF2A6), WHITE, hex(0xDE3D82)],
    );
    star_badge(
        c,
        &puffy_star(pt(b.x + 166.0, b.cy() - b.h * 0.20), (10.0, 5.0), deg(12.0)),
        hex(0xA9DCFF),
    );
    star_badge(
        c,
        &puffy_star(
            pt(b.right() - 158.0, b.cy() + b.h * 0.16),
            (12.0, 6.0),
            deg(-10.0),
        ),
        hex(0xFFF2A6),
    );
    off_label(c, st, d, b);
}

fn off_label(c: &mut Canvas<'_>, st: &Style, d: &Day, b: Rect) {
    let t = tracked((b.h * 0.42).min(30.0), Face::XBold, 3.0);
    let label = layout_off(
        c.f,
        &d.slots[0],
        (t, txt(t.size * 0.72, Face::Bold)),
        off_text_w(b),
    );
    let lw = label.width(c.f);
    let (tw, th) = (lw + 56.0, t.size * 1.6);
    let tm = place(b.cx(), b.cy(), 1.0, deg(-4.0));
    c.fill(
        &xf(&Rect::new(-tw / 2.0, -th / 2.0, tw, th).rrect(8.0), tm),
        WHITE,
    );
    c.fill(
        &xf(
            &Rect::new(-tw / 2.0 + 3.5, -th / 2.0 + 3.5, tw - 7.0, th - 7.0).rrect(5.0),
            tm,
        ),
        st.off_pill_bg,
    );
    c.fill(
        &xf(&label.mark_shape(c, pt(-lw / 2.0, 0.0)), tm),
        mark_ink(),
    );
    let (main_s, sub_s) = label.shape(c, pt(-lw / 2.0, 0.0));
    c.fill(&xf(&main_s, tm), st.off_pill_ink);
    c.fill(&xf(&sub_s, tm), st.off_pill_ink);
}

fn slot(c: &mut Canvas<'_>, st: &Style, sf: (&Slot, bool), bc: (Rect, f64)) {
    let ((s, first), (b, cap_h)) = (sf, bc);
    let r = (b.h / 2.0).min(cap_h / 2.0);
    c.fill(
        &Rect::new(b.x + 5.0, b.y + 6.0, b.w, b.h).rrect(r),
        st.cap_shadow,
    );
    c.fill(&b.rrect(r), st.cap_outline);
    let cancelled = s.status == Status::Cancelled;
    let bg = if cancelled {
        st.cap_cancel_fill
    } else {
        st.cap_fill
    };
    c.fill(
        &Rect::new(b.x + 3.5, b.y + 3.5, b.w - 7.0, b.h - 7.0).rrect((r - 3.5).max(4.0)),
        bg,
    );
    c.stroke(
        &Rect::new(b.x + 9.5, b.y + 9.5, b.w - 19.0, b.h - 19.0).rrect((r - 9.5).max(4.0)),
        1.8,
        st.cap_inset,
    );
    slot_badge(c, st, (b, cap_h), first);
    let (label, kind) = time_label(s);
    let reserve = if kind == TimeKind::None {
        40.0
    } else {
        tag(c, st, (kind, &label), (b, cap_h))
    };
    let tx = b.x + 34.0;
    let tb = title(
        c.f,
        s,
        (b.right() - reserve - tx, b.h - 18.0),
        super::layout::K_MAX.min((cap_h / 84.0).max(1.0)),
    );
    let ink = if cancelled { st.muted } else { st.ink };
    tb.draw(c, pt(tx, b.cy() - tb.height() / 2.0 - 1.0), (ink, st.sub));
}

fn slot_badge(c: &mut Canvas<'_>, st: &Style, bc: (Rect, f64), first: bool) {
    let (b, cap_h) = bc;
    if first {
        c.fill(
            &puffy_star(pt(b.x + 20.0, b.y + 4.0), (9.5, 4.8), deg(-12.0)),
            st.cap_outline,
        );
        c.fill(
            &puffy_star(pt(b.x + 20.0, b.y + 4.0), (6.5, 3.2), deg(-12.0)),
            hex(0xA9DCFF),
        );
        draw_flame(
            c,
            pose(
                b.right() - 24.0,
                b.y + 4.0,
                (cap_h * 0.52).min(42.0),
                deg(7.0),
            ),
            st.cap_outline,
            2.8,
        );
    } else {
        let sp = sparkle(b.right() - 26.0, b.y + 8.0, (cap_h * 0.14).min(11.0));
        c.stroke(&sp, 3.4, st.cap_outline);
        c.fill(&sp, hex(0xFFA3D5));
    }
}

fn tag(c: &mut Canvas<'_>, st: &Style, what: (TimeKind, &str), bc: (Rect, f64)) -> f64 {
    let ((kind, label), (b, cap_h)) = (what, bc);
    let (tag_t, tag_w) = tag_size(c.f, cap_h, label);
    let th = tag_t.size * 1.54;
    let tm = place(
        b.right() - tag_w / 2.0 - 14.0,
        b.bottom() - th / 2.0 + 1.0,
        1.0,
        deg(-3.0),
    );
    let (fill, ink) = match kind {
        TimeKind::Unsure => (WHITE, st.tag_ink),
        TimeKind::Cancelled => (WHITE, st.muted),
        TimeKind::Changed => (st.change_fill, st.change_ink),
        TimeKind::Plain | TimeKind::None => (st.tag_fill, st.tag_ink),
    };
    tag_body(c, tm, (tag_w, th), (st.cap_outline, fill));
    if kind == TimeKind::Unsure {
        let inset = tag_t.size * 0.23;
        let ring = Rect::new(
            -tag_w / 2.0 + inset,
            -th / 2.0 + inset,
            tag_w - 2.0 * inset,
            th - 2.0 * inset,
        )
        .rrect(3.0);
        c.stroke_butt(&dash(&xf(&ring, tm), 5.0, 4.0), 1.6, st.cap_outline);
    }
    c.fill(&xf(&c.text_mid_shape(tag_t, label), tm), ink);
    if kind == TimeKind::Cancelled {
        let lw = c.f.width(tag_t, label);
        c.fill(
            &xf(
                &Rect::new(-lw / 2.0 - 2.0, -1.0, lw + 4.0, 2.4).rrect(1.2),
                tm,
            ),
            ink,
        );
    }
    tag_w + 30.0
}

fn tag_body(c: &mut Canvas<'_>, tm: Affine, size: (f64, f64), inks: (Rgba, Rgba)) {
    let ((tag_w, th), (outline_ink, fill)) = (size, inks);
    c.fill(
        &xf(
            &Rect::new(-tag_w / 2.0 + 3.0, -th / 2.0 + 4.0, tag_w, th).rrect(8.0),
            tm,
        ),
        outline_ink,
    );
    c.fill(
        &xf(
            &Rect::new(-tag_w / 2.0, -th / 2.0, tag_w, th).rrect(8.0),
            tm,
        ),
        outline_ink,
    );
    c.fill(
        &xf(
            &Rect::new(-tag_w / 2.0 + 3.5, -th / 2.0 + 3.5, tag_w - 7.0, th - 7.0).rrect(5.0),
            tm,
        ),
        fill,
    );
}

fn closest_step(cys: &[f64], mut limit: f64) -> f64 {
    for w in cys.windows(2) {
        limit = limit.min(w[1] - w[0]);
    }
    limit
}

fn diamond_date(c: &mut Canvas<'_>, at: Pt, dr: (&Day, f64, f64), cols: [Rgba; 3]) {
    let ((d, r, max_r), [col_a, col_b, out]) = (dr, cols);
    let (cx, cy) = (at.x, at.y);
    let r = (r + 2.0).clamp(41.0, 48.0).min(max_r);
    c.fill(
        &xf(&rounded_diamond(cx, cy, r + 3.5, 11.0), mv(4.0, 5.0)),
        rgba(0x0B1E54, 0.35),
    );
    c.fill(&rounded_diamond(cx, cy, r + 3.5, 11.0), out);
    let stops = [stop(0.0, col_a), stop(1.0, col_b)];
    c.fill_linear(
        &rounded_diamond(cx, cy, r - 2.0, 8.0),
        &Linear {
            from: pt(cx - r, cy - r),
            to: pt(cx + r, cy + r),
            stops: &stops,
        },
    );
    c.stroke(
        &rounded_diamond(cx, cy, r - 8.5, 5.0),
        1.8,
        rgba(0xFFFFFF, 0.85),
    );
    let num = xf(
        &c.text_mid_shape(txt(r * 0.74, Face::Fat), &d.date.day().to_string()),
        mv(cx - 2.0, cy - 2.0),
    );
    c.stroke(&num, 5.8, hex(0x1B3D92));
    c.fill(&num, WHITE);
    dow_tag(c, d, (cx, cy, r), out);
}

fn dow_tag(c: &mut Canvas<'_>, d: &Day, at: (f64, f64, f64), out: Rgba) {
    let (cx, cy, r) = at;
    let ts = r * 0.72;
    let tm = place(cx + r * 0.76, cy + r * 0.64, 1.0, deg(9.0));
    let (bg, fg) = match weekday(d.date) {
        6 => (hex(0x2F6FE0), WHITE),
        0 => (hex(0xDE3D82), WHITE),
        _ => (hex(0xFFF2A6), hex(0x1B3D92)),
    };
    c.fill(
        &xf(
            &Rect::new(-ts / 2.0 - 3.5, -ts / 2.0 - 3.5, ts + 7.0, ts + 7.0).rrect(7.0),
            tm,
        ),
        out,
    );
    c.fill(
        &xf(&Rect::new(-ts / 2.0, -ts / 2.0, ts, ts).rrect(4.5), tm),
        bg,
    );
    c.fill(
        &xf(
            &c.text_mid_shape(txt(ts * 0.66, Face::XBold), DOW_KO[weekday(d.date)]),
            tm,
        ),
        fg,
    );
}

fn talisman_date(c: &mut Canvas<'_>, at: Pt, s: f64, d: &Day) {
    let (cx, cy) = (at.x, at.y);
    let (bg, bd, num_col, dow_col) = match weekday(d.date) {
        6 => (hex(0x164E8A), hex(0x66EEFF), hex(0x66EEFF), WHITE),
        0 => (hex(0x8E1E5C), hex(0xFF7AC6), hex(0xFFF08A), hex(0xFFD6EE)),
        _ => (hex(0x2D1F6E), hex(0x66EEFF), WHITE, hex(0xFFF08A)),
    };
    let sh = Rect::new(cx - 44.0 * s, cy - 46.0 * s, 88.0 * s, 92.0 * s).rrect(16.0 * s);
    c.fill(&xf(&sh, mv(4.0 * s, 5.0 * s)), rgba(0x000000, 0.35));
    c.fill(&sh, bg);
    c.stroke(&sh, 3.0 * s, bd);
    c.fill(&circle(cx, cy - 36.0 * s, 3.2 * s), bd);
    let num = xf(
        &c.text_mid_shape(txt(38.0 * s, Face::Fat), &d.date.day().to_string()),
        mv(cx, cy - 8.0 * s),
    );
    c.stroke(&num, 4.2 * s, hex(0x1C144A));
    c.fill(&num, num_col);
    c.text_mid(
        center(
            txt(25.0 * s, Face::XBold),
            DOW_KO[weekday(d.date)],
            cx,
            cy + 26.0 * s,
        ),
        dow_col,
    );
}

#[derive(Clone, Copy)]
struct DarkInks {
    rim: Rgba,
    shadow: Rgba,
    pill_bg: Rgba,
    pill_out: Rgba,
    pill_fg: Rgba,
}

fn dark_title(c: &mut Canvas<'_>, v: &View<'_>, at: (Pt, f64, f64), k: DarkInks) {
    let (Pt { x: cx, y }, max_w, max_size) = at;
    let name_t = c.f.fit_size(
        tracked(max_size, Face::Fat, 2.0),
        &v.name,
        (max_w - 20.0, 34.0),
    );
    let shown = c.f.clamp(name_t, &v.name, max_w - 20.0);
    let ns = xf(&c.text_mid_shape(name_t, &shown), mv(cx, y));
    c.stamp(&c.text_outline(&ns, 17.0), (0.0, 0.0), k.rim);
    let inner = c.text_outline(&ns, 11.0);
    c.stamp(&inner, (3.0, 5.0), k.shadow);
    c.stamp(&inner, (0.0, 0.0), k.shadow);
    c.fill(&ns, WHITE);
    let per_t = tracked(24.0, Face::XBold, 1.0);
    let (pw, ph) = (c.f.width(per_t, &v.period) + 54.0, 42.0);
    let tm = place(cx, y + name_t.size * 0.56 + 38.0, 1.0, deg(-2.5));
    c.fill(
        &xf(
            &Rect::new(-pw / 2.0 + 3.0, -ph / 2.0 + 4.0, pw, ph).rrect(10.0),
            tm,
        ),
        k.shadow,
    );
    c.fill(
        &xf(
            &Rect::new(-pw / 2.0 - 3.5, -ph / 2.0 - 3.5, pw + 7.0, ph + 7.0).rrect(12.0),
            tm,
        ),
        k.pill_out,
    );
    c.fill(
        &xf(&Rect::new(-pw / 2.0, -ph / 2.0, pw, ph).rrect(9.0), tm),
        k.pill_bg,
    );
    c.fill(&xf(&c.text_mid_shape(per_t, &v.period), tm), k.pill_fg);
}

fn top_band(c: &mut Canvas<'_>, h: f64, cols: (Rgba, Rgba, f64), rule: (Rgba, f64)) {
    let w = c.w;
    let (base, check, opacity) = cols;
    c.clip(&rect(0.0, 0.0, w, h), opacity, |l| {
        l.fill(&rect(0.0, 0.0, w, h), base);
        checker(l, Rect::new(0.0, 0.0, w, h), h / 2.0, check);
    });
    c.fill(&rect(0.0, h, w, 3.0), rule.0);
}

fn sparkles(c: &mut Canvas<'_>, at: &[[f64; 3]], ring: f64, fill: Rgba) {
    for &[x, y, r] in at {
        let sp = sparkle(x, y, r);
        c.stroke(&sp, ring, WHITE);
        c.fill(&sp, fill);
    }
}
