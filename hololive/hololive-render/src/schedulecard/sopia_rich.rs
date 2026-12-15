use crate::draw::canvas::Stop;
pub mod cyber;
pub mod hud;
pub mod pastel;

use super::layout::{Pill, RowStyle, TimeKind, layout_off, pill, text_struck, time_label};
use super::prepare::{DOW_EN, Day, View, weekday};
use super::shapes::{SaturnStyle, crescent, dots, draw_saturn, pose, puffy_star, scallop, sparkle};
use super::smartrows::{Cell, Spec, fit_rows};
use super::sopia::{BADGE_R, COLORS, Pal};
use crate::draw::canvas::{Canvas, Linear, drop, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Arc, Pt, Rect, Shape, circle, dash, deg, line, place, pt, xf};
use crate::draw::text::{Face, center, left, right, tracked, txt};
use std::f64::consts::PI;

pub struct Style {
    pub card_fill: Rgba,
    pub card_quiet: Rgba,
    pub card_border: Rgba,
    pub halo_fill: Rgba,
    pub halo_stroke: Rgba,
    pub node_fill: Rgba,
    pub node_ring: Rgba,
    pub accent_bar: Rgba,
    pub ink: Rgba,
    pub sub: Rgba,
    pub muted: Rgba,
    pub time_bg: Rgba,
    pub time_fg: Rgba,
    pub unsure: Rgba,
    pub change_bg: Rgba,
    pub change_fg: Rgba,
    pub change_ring: Rgba,
    pub sep: Rgba,
    pub sep_dot: Rgba,
    pub foot_ink: Rgba,
    pub card_radius: f64,
    pub dark: bool,
    pub hex_badge: bool,
    pub hud_rail: bool,
}

const P: &Pal = &COLORS;
const WHITE: Rgba = hex(0xFFFFFF);
const CYAN: Rgba = hex(0x5CEAD8);
const YELLOW: Rgba = hex(0xFFEE58);

fn signal_bars(c: &mut Canvas<'_>, at: Pt, pw: f64, inks: (Rgba, Rgba)) {
    let (bar_col, outline_col) = inks;
    for side in [-1.0, 1.0] {
        for k in 0..3u8 {
            let bx = at.x + side * (pw / 2.0 + 16.0 + f64::from(k) * 11.5);
            let bh = 26.0 - f64::from(k) * 4.5;
            let bar = Rect::new(bx - 3.6, at.y - bh / 2.0, 7.2, bh).rrect(3.6);
            if outline_col.a > 0 {
                c.stroke(&bar, 3.2, outline_col);
            }
            c.fill(&bar, bar_col);
        }
    }
}

fn antenna_pin(c: &mut Canvas<'_>, at: Pt, r: f64) {
    let (cx, cy) = (at.x, at.y);
    c.fill(&circle(cx, cy, r + 4.0), WHITE);
    let stops = [
        stop(0.0, hex(0x4CE6D8)),
        stop(0.55, YELLOW),
        stop(1.0, hex(0xFF7AC6)),
    ];
    c.fill_linear(
        &circle(cx, cy, r + 1.5),
        &Linear {
            from: pt(cx - r, cy - r),
            to: pt(cx + r, cy + r),
            stops: &stops,
        },
    );
    c.fill(&circle(cx, cy, r - 4.5), hex(0x22366E));
    c.stroke(&line(&[cx, cy + r * 0.52, cx, cy - r * 0.10]), 2.4, CYAN);
    c.stroke(
        &line(&[cx, cy - r * 0.10, cx - r * 0.40, cy - r * 0.44]),
        2.2,
        YELLOW,
    );
    c.stroke(
        &line(&[cx, cy - r * 0.10, cx + r * 0.40, cy - r * 0.44]),
        2.2,
        YELLOW,
    );
    c.fill(&circle(cx, cy - r * 0.10, 3.2), WHITE);
}

fn hex_patch(c: &mut Canvas<'_>, at: Pt, r: f64, d: &Day) {
    let (cx, cy) = (at.x, at.y);
    let (mut outer_s, mut inner_s) = (Shape::default(), Shape::default());
    for i in 0..6u8 {
        let a = deg(30.0 + f64::from(i) * 60.0);
        let (px, py) = (cx + r * a.cos(), cy + r * a.sin());
        let (ix, iy) = (cx + (r - 6.5) * a.cos(), cy + (r - 6.5) * a.sin());
        if i == 0 {
            outer_s.move_to(px, py);
            inner_s.move_to(ix, iy);
        } else {
            outer_s.line_to(px, py);
            inner_s.line_to(ix, iy);
        }
    }
    outer_s.close();
    inner_s.close();
    c.shadow(&outer_s, drop(0.0, 3.0, 6.0, rgba(0x121848, 0.34)));
    let (outer, fill, dow, num) = match weekday(d.date) {
        6 => (hex(0x162270), hex(0x4CE6D8), hex(0x162270), hex(0x162270)),
        0 => (hex(0xC2285B), hex(0xFF7AC6), WHITE, WHITE),
        _ => (hex(0x2843C8), hex(0xFFE840), hex(0x162270), hex(0x162270)),
    };
    c.stroke(&outer_s, 4.5, WHITE);
    c.fill(&outer_s, outer);
    c.fill(&inner_s, fill);
    c.text_mid(
        center(
            tracked(15.0, Face::XBold, 1.2),
            DOW_EN[weekday(d.date)],
            cx,
            cy - 15.0,
        ),
        dow,
    );
    let day = format!("{:02}", d.date.day());
    c.text_mid(
        center(tracked(29.0, Face::Impact, 0.4), &day, cx, cy + 11.0),
        num,
    );
}

fn badge_ring(c: &mut Canvas<'_>, at: Pt, a0: f64, a1: f64) {
    let mut s = Shape::default();
    s.arc(Arc {
        cx: 0.0,
        cy: 0.0,
        rx: 64.0,
        ry: 24.0,
        a0,
        a1,
    });
    let s = xf(&s, place(at.x, at.y + 10.0, 1.0, deg(-13.0)));
    c.stroke_butt(&s, 10.5, WHITE);
    c.stroke_butt(&s, 6.2, YELLOW);
}

fn badge(c: &mut Canvas<'_>, at: Pt, d: &Day, st: &Style) {
    if st.hex_badge {
        hex_patch(c, at, BADGE_R + 3.0, d);
        return;
    }
    let (bcx, cy) = (at.x, at.y);
    let wd = weekday(d.date);
    let (sat, sun) = (wd == 6, wd == 0);
    if sat {
        badge_ring(c, at, PI, 2.0 * PI);
    }
    let sc = scallop(at, BADGE_R, 3.2, 12);
    c.shadow(&sc, drop(0.0, 3.0, 5.0, rgba(0x1E2050, 0.34)));
    let outer = if sun {
        hex(0xEE6D9D)
    } else if st.dark {
        CYAN
    } else {
        hex(0x8A92F0)
    };
    c.fill(&scallop(at, BADGE_R + 3.6, 3.2, 12), outer);
    c.fill(&sc, WHITE);
    let inner = circle(bcx, cy, BADGE_R - 7.5);
    c.clip(&inner, 1.0, |l| {
        l.fill(&inner, if sun { hex(0xFFE0EE) } else { YELLOW });
        dots(
            l,
            Rect::new(bcx - 48.0, cy - 48.0, 96.0, 96.0),
            (9.0, 2.3),
            rgba(0xFFFFFF, 0.52),
        );
    });
    c.stroke_butt(
        &dash(&circle(bcx, cy, BADGE_R - 12.5), 3.0, 3.4),
        1.3,
        rgba(0xFFFFFF, 0.95),
    );
    badge_text(c, at, d);
    if sat {
        badge_ring(c, at, 0.0, PI);
    }
}

fn badge_text(c: &mut Canvas<'_>, at: Pt, d: &Day) {
    let (bcx, cy) = (at.x, at.y);
    let wd = weekday(d.date);
    let (dow, num) = match wd {
        6 => (hex(0x2742C8), hex(0x2742C8)),
        0 => (hex(0xC2285B), hex(0xC2285B)),
        _ => (hex(0x1C659A), hex(0x30346E)),
    };
    c.text_mid(
        center(tracked(15.0, Face::XBold, 1.3), DOW_EN[wd], bcx, cy - 15.0),
        dow,
    );
    let day = format!("{:02}", d.date.day());
    c.text_mid(
        center(tracked(30.0, Face::Round, 0.4), &day, bcx, cy + 10.0),
        num,
    );
}

const fn row_style() -> RowStyle {
    RowStyle {
        main: txt(38.0, Face::Round),
        sub: txt(24.0, Face::Round),
        time: tracked(27.0, Face::Round, 0.4),
        pill: tracked(24.0, Face::Round, 0.4),
        cap_pad: 15.0,
        gutter: 24.0,
        min_slot: 46.0,
        slot_gap: 11.0,
    }
}

const ROW: RowStyle = row_style();

#[derive(Clone, Copy)]
struct Ctx {
    k: f64,
    bpw: f64,
    time_x: f64,
}

fn table(c: &mut Canvas<'_>, t: Rect, v: &View<'_>, st: &Style) {
    for (b, days) in super::layout::columns(t, &v.days) {
        column(c, b, days, st);
    }
    footer(c, st, t, &v.updated);
}

fn column(c: &mut Canvas<'_>, t: Rect, days: &[Day], st: &Style) {
    let bcx = t.x + BADGE_R + 4.0;
    let sx = bcx + 14.0;
    let time_x = t.x + 2.0 * BADGE_R + 28.0;
    let spec = Spec {
        st: &ROW,
        inner_w: t.right() - 26.0 - time_x,
        avail: t.h - 46.0,
        gap: 12.0,
        min_row: 2.0 * BADGE_R - 2.0,
        pad: 12.0,
        cap_h_base: 42.0,
    };
    let fit = fit_rows(c.f, days, &spec, super::layout::K_MAX);
    if fit.cells.len() >= 2 {
        let y_first = t.y + fit.cells[0].h / 2.0;
        let y_last = t.y + (t.h - 46.0) - fit.cells[fit.cells.len() - 1].h / 2.0;
        c.stroke_butt(
            &dash(&line(&[bcx, y_first, bcx, y_last]), 6.0, 7.0),
            2.4,
            st.sep,
        );
    }
    let ctx = Ctx {
        k: fit.k,
        bpw: fit.bpw,
        time_x,
    };
    let mut row_y = t.y;
    for cell in &fit.cells {
        let (d, rh, y) = (&cell.d, cell.h, row_y);
        row_y += rh + spec.gap;
        let cy = y + rh / 2.0;
        let r = Rect::new(sx, y, t.right() - sx, rh);
        card_frame(c, st, r, d);
        badge(c, pt(bcx, cy), d, st);
        if d.slots.is_empty() {
            c.fill(
                &Rect::new(time_x, cy - 2.0, 30.0, 4.0).rrect(2.0),
                st.card_border,
            );
        } else if d.off() {
            off_row(c, st, (d, fit.k), (r, time_x, cy));
        } else {
            slots(c, st, (cell, ctx), (r, y + (rh - cell.content) / 2.0));
        }
    }
}

fn card_frame(c: &mut Canvas<'_>, st: &Style, r: Rect, d: &Day) {
    let cr = st.card_radius;
    let halo = Rect::new(r.x - 6.0, r.y - 6.0, r.w + 12.0, r.h + 12.0).rrect(cr + 6.0);
    c.fill(&halo, st.halo_fill);
    c.stroke(&halo, 1.6, st.halo_stroke);
    let fill = if d.off() || d.slots.is_empty() {
        st.card_quiet
    } else {
        st.card_fill
    };
    let sh = r.rrect(cr);
    c.shadow(&sh, drop(0.0, 3.5, 7.0, rgba(0x161845, 0.16)));
    c.fill(&sh, fill);
    c.stroke(&sh, 2.6, st.card_border);
    if st.hud_rail && !d.off() {
        let bar = match weekday(d.date) {
            0 => hex(0xFF7AC6),
            6 => YELLOW,
            _ => st.accent_bar,
        };
        c.fill(
            &Rect::new(r.right() - 14.0, r.y + 14.0, 5.0, r.h - 28.0).rrect(2.5),
            bar,
        );
    }
    for (x, y, col) in [
        (r.x + r.w * 0.36, r.y - 6.0, st.node_fill),
        (r.x + r.w * 0.88, r.bottom() + 6.0, CYAN),
    ] {
        c.fill(&circle(x, y, 6.4), st.node_ring);
        c.fill(&circle(x, y, 4.0), col);
    }
}

fn off_row(c: &mut Canvas<'_>, st: &Style, dk: (&Day, f64), at: (Rect, f64, f64)) {
    let ((d, k), (r, time_x, cy)) = (dk, at);
    let off_t = tracked(35.0 * k, Face::Round, 3.5);
    let off = layout_off(c.f, &d.slots[0], (off_t, ROW.sub.scaled(k)), r.w - 180.0);
    let ow = off.width(c.f);
    let center_x = (time_x + r.right() - 24.0) / 2.0;
    let start_x = center_x - f64::midpoint(ow, 44.0);
    c.stroke_butt(
        &dash(&line(&[time_x + 8.0, cy, start_x - 24.0, cy]), 5.0, 6.0),
        1.6,
        st.sep,
    );
    c.stroke_butt(
        &dash(
            &line(&[start_x + ow + 68.0, cy, r.right() - 32.0, cy]),
            5.0,
            6.0,
        ),
        1.6,
        st.sep,
    );
    let mc = crescent(start_x + 14.0, cy, 14.5, deg(-18.0));
    c.stroke(&mc, 3.4, WHITE);
    c.fill(&mc, YELLOW);
    c.stroke(&mc, 1.3, hex(0x5F67D6));
    c.fill(&sparkle(start_x + 33.0, cy - 11.0, 6.5), CYAN);
    off.draw(c, pt(start_x + 44.0, cy), (st.sub, st.sub));
}

fn slots(c: &mut Canvas<'_>, st: &Style, cc: (&Cell, Ctx), at: (Rect, f64)) {
    let ((cell, ctx), (r, mut sy)) = (cc, at);
    let (k, time_x) = (ctx.k, ctx.time_x);
    let cap_h = 42.0 * k;
    for (j, sb) in cell.slots.iter().enumerate() {
        let stacked = cell.stack[j];
        if j > 0 {
            let gy = sy - ROW.slot_gap * k / 2.0;
            c.stroke_butt(
                &dash(&line(&[time_x, gy, r.right() - 26.0, gy]), 5.0, 5.0),
                1.5,
                st.sep,
            );
            c.fill(
                &circle((time_x + r.right() - 26.0) / 2.0, gy, 3.6),
                st.card_border,
            );
            c.fill(
                &circle((time_x + r.right() - 26.0) / 2.0, gy, 2.0),
                st.sep_dot,
            );
        }
        let (top, pcy) = if stacked {
            (sy + cap_h + 7.0 * k, sy + cap_h / 2.0)
        } else {
            (sy + (sb.h - sb.tb.height()) / 2.0, sy + sb.h / 2.0)
        };
        let (label, kind) = time_label(&sb.s);
        let cw = if !stacked && kind != TimeKind::Changed {
            ctx.bpw
        } else {
            cell.cap_w[j]
        };
        time(
            c,
            st,
            (kind, &label),
            (Rect::new(time_x, pcy, cw, cap_h), k),
        );
        sb.tb
            .draw(c, pt(time_x + cell.title_xs[j], top), (st.ink, st.sub));
        sy += sb.h + ROW.slot_gap * k;
    }
}

fn time(c: &mut Canvas<'_>, st: &Style, what: (TimeKind, &str), at: (Rect, f64)) {
    let ((kind, label), (cap, k)) = (what, at);
    let (x, cy, w, h) = (cap.x, cap.y, cap.w, cap.h);
    let body = Rect::new(x, cy - h / 2.0, w, h).rrect(h / 2.0);
    match kind {
        TimeKind::Unsure => {
            c.stroke_butt(&dash(&body, 6.0, 4.5), 2.3, st.unsure);
            c.text_mid(
                center(ROW.pill.scaled(k), label, x + w / 2.0, cy),
                st.unsure,
            );
        }
        TimeKind::Changed => {
            c.fill(
                &Rect::new(x - 2.5, cy - h / 2.0 - 2.5, w + 5.0, h + 5.0).rrect(h / 2.0 + 2.5),
                st.change_ring,
            );
            let pl = Pill {
                x,
                cy,
                h,
                pad: ROW.cap_pad * k,
                t: ROW.pill.scaled(k),
                s: label,
            };
            pill(c, pl, st.change_bg, st.change_fg);
        }
        TimeKind::Cancelled => {
            let t = ROW.time.scaled(k);
            c.fill(&body, rgba(0x8A92F0, 0.22));
            let lw = c.f.width(t, label);
            text_struck(c, left(t, label, x + w / 2.0 - lw / 2.0, cy), st.muted);
        }
        TimeKind::Plain => {
            c.fill(&body, st.time_bg);
            c.text_mid(
                center(ROW.time.scaled(k), label, x + w / 2.0, cy),
                st.time_fg,
            );
        }
        TimeKind::None => {}
    }
}

fn footer(c: &mut Canvas<'_>, st: &Style, t: Rect, updated: &str) {
    let fy = t.bottom() - 14.0;
    let sat = SaturnStyle {
        body: hex(0x5F67D6),
        band: rgba(0xFFFFFF, 0.72),
        ring: YELLOW,
        ink: WHITE,
    };
    draw_saturn(c, pose(t.x + 36.0, fy - 1.0, 14.0, deg(-16.0)), sat);
    let sp = puffy_star(pt(t.x + 76.0, fy), (9.5, 4.8), deg(10.0));
    c.stroke(&sp, 4.5, WHITE);
    c.fill(&sp, YELLOW);
    let wm = if st.dark {
        rgba(0x5CEAD8, 0.65)
    } else {
        rgba(0x5F67D6, 0.72)
    };
    c.text_mid(
        left(
            tracked(16.0, Face::XBold, 2.2),
            "SORASHINA SOPIA",
            t.x + 104.0,
            fy + 1.0,
        ),
        wm,
    );
    c.text_mid(
        right(
            tracked(19.0, Face::Bold, 0.2),
            updated,
            t.right() - 4.0,
            fy + 1.0,
        ),
        st.foot_ink,
    );
}

fn ring_grad(c: &mut Canvas<'_>, at: Pt, r: f64, stops: &[Stop]) {
    let (pcx, cy) = (at.x, at.y);
    c.fill_linear(
        &circle(pcx, cy, r + 13.0),
        &Linear {
            from: pt(pcx - r, cy - r),
            to: pt(pcx + r, cy + r),
            stops,
        },
    );
}
