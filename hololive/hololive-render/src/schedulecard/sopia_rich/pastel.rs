use super::{CYAN, P, Style, antenna_pin, signal_bars, table};
use crate::schedulecard::canvas::{Canvas, Tint, drop};
use crate::schedulecard::color::{Rgba, hex, rgba};
use crate::schedulecard::geom::{Arc, Rect, Shape, dash, deg, pt, rect};
use crate::schedulecard::layout::{Pill, pill};
use crate::schedulecard::prepare::View;
use crate::schedulecard::shapes::{draw_rocket, pose, puffy_star, sparkle};
use crate::schedulecard::sopia::{name as sopia_name, porthole, sky};
use crate::schedulecard::text::{Face, tracked};
use std::f64::consts::PI;

pub fn render(c: &mut Canvas<'_>, v: &View<'_>) {
    let (w, h) = (c.w, c.h);
    backdrop_a(c);
    let vb = Rect::new(28.0, 28.0, w - 56.0, 294.0);
    let tb = Rect::new(
        28.0,
        vb.bottom() + 20.0,
        w - 56.0,
        h - 26.0 - vb.bottom() - 20.0,
    );
    header_frame_a(c, vb);
    header_content_a(c, v, vb);
    table(c, tb, v, &style_a());
}

fn style_a() -> Style {
    Style {
        card_fill: P.white,
        card_quiet: hex(0xE8EAFF),
        card_border: P.peri,
        halo_fill: rgba(0xFFFFFF, 0.54),
        halo_stroke: rgba(0x8A92F0, 0.62),
        node_fill: P.yel,
        node_ring: P.peri,
        accent_bar: Rgba::default(),
        ink: P.navy,
        sub: P.sub,
        muted: hex(0x8388C6),
        time_bg: hex(0xEEF0FF),
        time_fg: P.navy,
        unsure: P.peri_d,
        change_bg: P.yel,
        change_fg: P.navy,
        change_ring: P.peri_d,
        sep: rgba(0x8A92F0, 0.52),
        sep_dot: P.yel,
        foot_ink: P.navy,
        card_radius: 24.0,
        dark: false,
        hex_badge: false,
        hud_rail: false,
    }
}

fn backdrop_a(c: &mut Canvas<'_>) {
    let (w, h) = (c.w, c.h);
    c.fill(&rect(0.0, 0.0, w, h), P.lav);
    let mut st = Shape::default();
    let mut x = 0.0;
    while x < w {
        st.add(rect(x, 0.0, 20.0, h));
        x += 40.0;
    }
    c.fill(&st, hex(0xD8DBFD));
    c.glow(
        pt(w * 0.35, h * 0.55),
        340.0,
        Tint {
            v: 0xFFF7A6,
            alpha: 0.52,
        },
    );
    c.glow(
        pt(w * 0.75, h + 20.0),
        340.0,
        Tint {
            v: 0xFFF7A6,
            alpha: 0.44,
        },
    );
    c.glow(
        pt(w, 0.0),
        280.0,
        Tint {
            v: 0xFFFFFF,
            alpha: 0.55,
        },
    );
    c.stroke_butt(
        &dash(
            &Rect::new(12.0, 12.0, w - 24.0, h - 24.0).rrect(38.0),
            10.0,
            10.0,
        ),
        2.0,
        rgba(0x8A92F0, 0.42),
    );
}

fn header_frame_a(c: &mut Canvas<'_>, vb: Rect) {
    c.shadow(&vb.rrect(46.0), drop(0.0, 8.0, 16.0, rgba(0x5C63C8, 0.42)));
    c.fill(&vb.rrect(46.0), P.peri);
    c.fill(&vb.inset(4.0).rrect(42.0), P.white);
    sky(c, vb.inset(9.0));
    c.clip(&vb.inset(9.0).rrect(37.0), 1.0, |l| {
        let mut arc = Shape::default();
        arc.arc(Arc {
            cx: vb.cx() + 30.0,
            cy: vb.bottom() + 30.0,
            rx: vb.w * 0.48,
            ry: vb.h * 0.82,
            a0: PI * 1.12,
            a1: PI * 1.90,
        });
        l.stroke_butt(&dash(&arc, 8.0, 8.0), 2.0, rgba(0x4CE6D8, 0.46));
    });
}

const WEEKLY: &str = "WEEKLY SCHEDULE";

fn header_content_a(c: &mut Canvas<'_>, v: &View<'_>, vb: Rect) {
    let r = vb.h / 2.0 - 34.0;
    let pcx = vb.x + 42.0 + r;
    porthole(c, v.photo, pt(pcx, vb.cy()), r);
    antenna_pin(c, pt(pcx + r * 0.76, vb.cy() - r * 0.74), 22.0);
    let nx = pcx + r + 42.0;
    let nw = vb.right() - 150.0 - nx;
    let ws_t = tracked(15.0, Face::XBold, 2.0);
    let ws_w = c.f.width(ws_t, WEEKLY) + 32.0;
    pill(
        c,
        Pill {
            x: nx + nw / 2.0 - ws_w / 2.0,
            cy: vb.y + 42.0,
            h: 28.0,
            pad: 16.0,
            t: ws_t,
            s: WEEKLY,
        },
        rgba(0x5CEAD8, 0.24),
        hex(0x96FAF0),
    );
    sopia_name(c, v, (pt(nx + nw / 2.0, vb.cy() - 14.0), nw, 86.0));
    let pw = c.f.width(tracked(25.0, Face::Round, 1.4), &v.period) + 84.0;
    let name_t =
        c.f.fit_size(tracked(86.0, Face::Round, 1.0), &v.name, (nw - 18.0, 34.0));
    signal_bars(
        c,
        pt(nx + nw / 2.0, vb.cy() - 14.0 + name_t.size * 0.5 + 42.0),
        pw,
        (P.yel, P.white),
    );
    draw_rocket(
        c,
        pose(vb.right() - 86.0, vb.cy() + 8.0, 1.22, deg(30.0)),
        P.peri_d,
    );
    P.sticker(
        c,
        &puffy_star(pt(vb.right() - 148.0, vb.y + 50.0), (15.0, 7.5), deg(-10.0)),
        P.yel,
    );
    c.fill(&sparkle(vb.right() - 38.0, vb.bottom() - 44.0, 10.0), CYAN);
}
