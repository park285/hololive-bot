pub mod airmail;
pub mod diary;
pub mod royal;

use super::Status;
use super::layout::{RowStyle, TimeKind, layout_off, mark_band, mark_ink, text_struck, time_label};
use super::prepare::{DOW_EN, DOW_KO, Day, View, weekday};
use super::shapes::{EnvelopeStyle, crescent, draw_envelope, heart, pose};
use super::smartrows::{Cell, Spec, fit_rows};
use crate::draw::canvas::{Canvas, drop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Pt, Rect, Shape, circle, dash, deg, line, pt};
use crate::draw::text::{Face, center, left, right, tracked, txt};

pub struct Style {
    pub row_fill: Rgba,
    pub row_quiet: Rgba,
    pub row_border: Rgba,
    pub sep: Rgba,
    pub date_bg: Rgba,
    pub date_sat_bg: Rgba,
    pub date_sun_bg: Rgba,
    pub date_ink: Rgba,
    pub date_sat_ink: Rgba,
    pub date_sun_ink: Rgba,
    pub heart: Rgba,
    pub ink: Rgba,
    pub sub: Rgba,
    pub muted: Rgba,
    pub time_bg: Rgba,
    pub time_fg: Rgba,
    pub unsure: Rgba,
    pub change_bg: Rgba,
    pub change_border: Rgba,
    pub change_fg: Rgba,
    pub off_bg: Rgba,
    pub off_border: Rgba,
    pub off_fg: Rgba,
    pub foot_ink: Rgba,
    pub foot_box_bg: Rgba,
    pub foot_box_border: Rgba,
    pub main_face: Face,
    pub sub_face: Face,
    pub main_size: f64,
    pub sub_size: f64,
    pub dark: bool,
    pub stamp_date: bool,
    pub gold_rivets: bool,
}

pub fn wavy_cancel_lines(c: &mut Canvas<'_>, at: Pt, lines: u8, col: Rgba) {
    for k in 0..lines {
        let wy = at.y + f64::from(k) * 14.0;
        let mut wave = Shape::default();
        for s in 0..17u8 {
            let wx = at.x + f64::from(s) * 5.6;
            let dy = if s % 2 == 1 { -3.4 } else { 3.4 };
            if s == 0 {
                wave.move_to(wx, wy + dy);
            } else {
                wave.line_to(wx, wy + dy);
            }
        }
        c.stroke(&wave, 1.8, col);
    }
}

fn footer(c: &mut Canvas<'_>, t: Rect, updated: &str, st: &Style) {
    let fy = t.bottom() - 18.0;
    let fb = Rect::new(t.x + 4.0, fy - 17.0, t.w - 8.0, 34.0);
    c.fill(&fb.rrect(17.0), st.foot_box_bg);
    c.stroke_butt(&dash(&fb.rrect(17.0), 5.0, 5.0), 1.6, st.foot_box_border);
    let env = EnvelopeStyle {
        fill: hex(0xFFFFFF),
        ink: st.change_border,
        seal: st.change_border,
        line_w: 1.5,
    };
    draw_envelope(c, pose(fb.x + 26.0, fy, 26.0, 0.0), env);
    draw_envelope(c, pose(fb.right() - 26.0, fy, 26.0, 0.0), env);
    c.text_mid(
        left(
            tracked(16.0, Face::XBold, 1.6),
            "SUZUNA TSUZURI  ·  MAIL POST",
            fb.x + 52.0,
            fy + 0.5,
        ),
        st.foot_ink,
    );
    c.text_mid(
        right(
            tracked(18.0, Face::Bold, 0.2),
            updated,
            fb.right() - 52.0,
            fy + 0.5,
        ),
        st.foot_ink,
    );
}

const DATE_W: f64 = 106.0;

const fn row_style(st: &Style) -> RowStyle {
    RowStyle {
        main: txt(st.main_size, st.main_face),
        sub: txt(st.sub_size, st.sub_face),
        time: tracked(27.0, Face::XBold, 0.2),
        pill: tracked(23.5, Face::XBold, 0.2),
        cap_pad: 14.0,
        gutter: 22.0,
        min_slot: 46.0,
        slot_gap: 10.0,
    }
}

#[derive(Clone, Copy)]
struct Ctx {
    k: f64,
    bpw: f64,
    time_x: f64,
    right: f64,
}

fn table(c: &mut Canvas<'_>, t: Rect, v: &View<'_>, st: &Style) {
    for (b, days) in super::layout::columns(t, &v.days) {
        column(c, b, days, st);
    }
    footer(c, t, &v.updated, st);
}

fn column(c: &mut Canvas<'_>, t: Rect, days: &[Day], st: &Style) {
    let rs = row_style(st);
    let time_x = t.x + DATE_W + 22.0;
    let spec = Spec {
        st: &rs,
        inner_w: t.right() - 22.0 - time_x,
        avail: t.h - 48.0,
        gap: 10.0,
        min_row: 80.0,
        pad: 11.0,
        cap_h_base: 40.0,
    };
    let fit = fit_rows(c.f, days, &spec, super::layout::K_MAX);
    let ctx = Ctx {
        k: fit.k,
        bpw: fit.bpw,
        time_x,
        right: t.right(),
    };
    let mut row_y = t.y;
    for cell in &fit.cells {
        let (d, rh, y) = (&cell.d, cell.h, row_y);
        row_y += rh + spec.gap;
        let cy = y + rh / 2.0;
        row_frame(c, st, Rect::new(t.x, y, t.w, rh), d);
        date(c, st, d, Rect::new(t.x, y, 0.0, rh));
        let sx = t.x + DATE_W + 8.0;
        c.stroke_butt(
            &dash(&line(&[sx, y + 14.0, sx, y + rh - 14.0]), 3.0, 5.0),
            1.5,
            st.sep,
        );
        if d.slots.is_empty() {
            c.fill(&Rect::new(time_x, cy - 2.0, 28.0, 4.0).rrect(2.0), st.sep);
        } else if d.off() {
            let mc = crescent(time_x + 15.0, cy, 13.0, deg(-16.0));
            c.fill(&mc, hex(0xE8BA54));
            c.stroke(&mc, 1.3, hex(0xB88222));
            let off = layout_off(
                c.f,
                &d.slots[0],
                (rs.main.scaled(fit.k), rs.sub.scaled(fit.k)),
                t.right() - 20.0 - time_x - 40.0,
            );
            off.draw(c, pt(time_x + 40.0, cy), (st.sub, st.sub));
        } else {
            slots(c, (st, &rs), cell, (ctx, y + (rh - cell.content) / 2.0));
        }
    }
}

fn row_frame(c: &mut Canvas<'_>, st: &Style, b: Rect, d: &Day) {
    let sh = b.rrect(20.0);
    let fill = if d.off() || d.slots.is_empty() {
        st.row_quiet
    } else {
        st.row_fill
    };
    if st.dark {
        c.shadow(&sh, drop(0.0, 4.0, 10.0, rgba(0x000000, 0.34)));
    } else {
        c.shadow(&sh, drop(0.0, 2.5, 6.0, rgba(0x8A2D3B, 0.10)));
    }
    c.fill(&sh, fill);
    c.stroke(&sh, 2.0, st.row_border);
    if st.gold_rivets {
        for y in [b.y + 12.0, b.bottom() - 12.0] {
            c.fill(&circle(b.right() - 12.0, y, 3.0), hex(0xF0CA73));
        }
    }
}

fn date(c: &mut Canvas<'_>, st: &Style, d: &Day, at: Rect) {
    let (x, y, rh) = (at.x, at.y, at.h);
    let cy = y + rh / 2.0;
    let dcx = x + DATE_W / 2.0 + 6.0;
    let (dc, hc, dbg) = match weekday(d.date) {
        6 => (st.date_sat_ink, hex(0x8DB9EC), st.date_sat_bg),
        0 => (st.date_sun_ink, hex(0xF29BB2), st.date_sun_bg),
        _ => (st.date_ink, st.heart, st.date_bg),
    };
    let day = format!("{:02}", d.date.day());
    if st.stamp_date {
        stamp_date(c, d, (dcx, cy, rh), (dc, dbg));
        return;
    }
    let dk = (rh / 94.0).min(1.0);
    c.fill(
        &Rect::new(x + 8.0, y + 8.0, DATE_W - 8.0, rh - 16.0).rrect(14.0),
        dbg,
    );
    c.text_mid(
        center(
            tracked(17.0 * dk, Face::XBold, 1.5),
            DOW_EN[weekday(d.date)],
            dcx - 2.0,
            cy - 26.0 * dk,
        ),
        dc,
    );
    c.fill(&heart(dcx - 2.0, cy - 7.0 * dk, 5.5 * dk), hc);
    c.text_mid(
        center(
            tracked(33.0 * dk, Face::XBold, 0.4),
            &day,
            dcx - 2.0,
            cy + 20.0 * dk,
        ),
        dc,
    );
}

fn stamp_date(c: &mut Canvas<'_>, d: &Day, at: (f64, f64, f64), inks: (Rgba, Rgba)) {
    let ((dcx, cy, rh), (dc, dbg)) = (at, inks);
    let day = format!("{:02}", d.date.day());
    let r = (rh / 2.0 - 7.0).min(38.0);
    c.fill(&circle(dcx, cy, r), dbg);
    c.stroke(&circle(dcx, cy, r), 2.2, dc);
    c.stroke_butt(
        &dash(&circle(dcx, cy, r - 5.0), 3.0, 3.5),
        1.2,
        rgba(0xE2AE46, 0.72),
    );
    c.text_mid(
        center(txt(r * 0.80, Face::XBold), &day, dcx, cy - r * 0.24),
        dc,
    );
    c.text_mid(
        center(
            txt(r * 0.56, Face::Bold),
            DOW_KO[weekday(d.date)],
            dcx,
            cy + r * 0.42,
        ),
        dc,
    );
}

#[derive(Clone, Copy)]
pub struct Cap {
    pub x: f64,
    pub cy: f64,
    pub w: f64,
    pub h: f64,
    pub k: f64,
}

fn slots(c: &mut Canvas<'_>, sty: (&Style, &RowStyle), cell: &Cell, at: (Ctx, f64)) {
    let ((st, rs), (ctx, mut sy)) = (sty, at);
    let k = ctx.k;
    let cap_h = 40.0 * k;
    for (j, sb) in cell.slots.iter().enumerate() {
        let stacked = cell.stack[j];
        if j > 0 {
            let gy = sy - rs.slot_gap * k / 2.0;
            c.stroke_butt(
                &dash(&line(&[ctx.time_x, gy, ctx.right - 18.0, gy]), 3.0, 5.0),
                1.4,
                st.sep,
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
        let cap = Cap {
            x: ctx.time_x,
            cy: pcy,
            w: cw,
            h: cap_h,
            k,
        };
        time(c, (st, rs), (&sb.s, kind, &label), cap);
        title(
            c,
            (st, rs),
            sb,
            (pt(ctx.time_x + cell.title_xs[j], top), pcy, k),
        );
        sy += sb.h + rs.slot_gap * k;
    }
}

fn time(
    c: &mut Canvas<'_>,
    sty: (&Style, &RowStyle),
    what: (&super::prepare::Slot, TimeKind, &str),
    cap: Cap,
) {
    let ((st, rs), (s, kind, label)) = (sty, what);
    let Cap { x, cy, w, h, k } = cap;
    let sh = Rect::new(x, cy - h / 2.0, w, h).rrect(h / 2.0);
    match kind {
        TimeKind::Unsure => {
            c.stroke_butt(&dash(&sh, 6.0, 4.5), 2.2, st.unsure);
            c.text_mid(center(rs.pill.scaled(k), label, x + w / 2.0, cy), st.unsure);
        }
        TimeKind::Changed => {
            c.fill(&sh, st.change_bg);
            c.stroke(&sh, 2.2, st.change_border);
            c.text_mid(
                center(rs.pill.scaled(k), label, x + w / 2.0, cy),
                st.change_fg,
            );
        }
        TimeKind::Cancelled => {
            let t = rs.time.scaled(k);
            c.fill(&sh, st.off_bg);
            let lw = c.f.width(t, label);
            text_struck(c, left(t, label, x + w / 2.0 - lw / 2.0, cy), st.muted);
        }
        TimeKind::Plain => {
            c.fill(&sh, st.time_bg);
            c.text_mid(
                center(rs.time.scaled(k), label, x + w / 2.0, cy),
                st.time_fg,
            );
        }
        TimeKind::None if s.status == Status::Off => {
            c.fill(&sh, st.off_bg);
            c.stroke_butt(&dash(&sh, 5.0, 4.0), 1.6, st.off_border);
            c.text_mid(center(rs.pill.scaled(k), "OFF", x + w / 2.0, cy), st.off_fg);
        }
        TimeKind::None => {}
    }
}

fn title(
    c: &mut Canvas<'_>,
    sty: (&Style, &RowStyle),
    sb: &super::layout::SlotBox,
    at: (Pt, f64, f64),
) {
    let ((st, rs), (at, pcy, k)) = (sty, at);
    let s = &sb.s;
    if s.status == Status::Off && s.main == "휴방" && s.sub.is_empty() && sb.tb.tags.is_empty() {
        let mc = crescent(at.x + 13.0, pcy, 11.5, deg(-16.0));
        c.fill(&mc, hex(0xE8BA54));
        c.stroke(&mc, 1.2, hex(0xB88222));
        let main_t = rs.main.scaled(k);
        if s.highlight {
            c.fill(
                &mark_band(
                    at.x + 34.0,
                    pcy + c.f.mid(main_t),
                    c.f.width(main_t, "휴방"),
                    main_t,
                ),
                mark_ink(),
            );
        }
        c.text_mid(left(main_t, "휴방", at.x + 34.0, pcy), st.sub);
        return;
    }
    let main = if s.status == Status::Cancelled {
        st.muted
    } else {
        st.ink
    };
    sb.tb.draw(c, at, (main, st.sub));
}

const PAGE_X: f64 = 46.0;
