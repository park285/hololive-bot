use crate::schedulecard::theme::Background;
use std::f64::consts::PI;

use super::layout::{
    RowStyle, SlotPaint, TableRow, TableSpec, draw_table_slots, fit_week, layout_off,
};
use super::prepare::{DOW_EN, Day, View, weekday};
use super::shapes::{
    SaturnStyle, checker, draw_rocket, draw_saturn, pose, puffy_star, scallop, sparkle,
};
use crate::Photo;
use crate::draw::canvas::{Canvas, Linear, Medallion, Tint, drop, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Affine, Arc, Pt, Rect, Shape, circle, dash, deg, mv, place, pt, rect, xf};
use crate::draw::num::trunc;
use crate::draw::text::{Face, center, right, tracked, txt};

pub struct Pal {
    pub lav: Rgba,
    pub peri: Rgba,
    pub peri_d: Rgba,
    pub navy: Rgba,
    pub yel: Rgba,
    pub sub: Rgba,
    pub white: Rgba,
}

pub const COLORS: Pal = Pal {
    lav: hex(0xCDD0FB),
    peri: hex(0x8A92F0),
    peri_d: hex(0x5F67D6),
    navy: hex(0x30346E),
    yel: hex(0xFFEE58),
    sub: hex(0x5A60B8),
    white: hex(0xFFFFFF),
};

const P: &Pal = &COLORS;

impl Pal {
    pub fn saturn(&self) -> SaturnStyle {
        SaturnStyle {
            body: self.yel,
            band: rgba(0xFFFFFF, 0.85),
            ring: hex(0xA9AFF8),
            ink: self.white,
        }
    }

    pub fn sticker(&self, c: &mut Canvas<'_>, s: &Shape, fill: Rgba) {
        c.shadow(s, drop(0.0, 2.5, 4.0, rgba(0x1E2050, 0.40)));
        c.stroke(s, 9.0, self.white);
        c.fill(s, fill);
    }
}

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    let (w, h) = (c.w, c.h);
    let (vb, tb) = boxes(c);
    bg.paint(c, |c| {
        pinstripes(c, hex(0xD6D9FD));
        c.glow(
            pt(w * 0.42, h * 0.55),
            300.0,
            Tint {
                v: 0xFFF7A6,
                alpha: 0.50,
            },
        );
        c.glow(
            pt(w * 0.66, h + 40.0),
            320.0,
            Tint {
                v: 0xFFF7A6,
                alpha: 0.42,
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
        c.shadow(&vb.rrect(46.0), drop(0.0, 7.0, 14.0, rgba(0x5C63C8, 0.40)));
        c.fill(&vb.rrect(46.0), P.peri);
        c.fill(&vb.inset(4.0).rrect(42.0), P.white);
        sky(c, vb.inset(9.0));
    });
    panel(c, vb, v);
    table(c, tb, v);
}

pub fn pinstripes(c: &mut Canvas<'_>, stripe: Rgba) {
    c.tile((40.0, 1.0), |tile| {
        tile.fill(&rect(0.0, 0.0, 20.0, 1.0), stripe);
        tile.fill(&rect(20.0, 0.0, 20.0, 1.0), P.lav);
    });
}

fn boxes(c: &Canvas<'_>) -> (Rect, Rect) {
    let (w, h) = (c.w, c.h);
    if c.tall() {
        let vb = Rect::new(28.0, 28.0, w - 56.0, 292.0);
        return (
            vb,
            Rect::new(
                28.0,
                vb.bottom() + 24.0,
                w - 56.0,
                h - 28.0 - vb.bottom() - 24.0,
            ),
        );
    }
    let vb = Rect::new(28.0, 28.0, 376.0, h - 56.0);
    (
        vb,
        Rect::new(
            vb.right() + 30.0,
            28.0,
            w - 28.0 - vb.right() - 30.0,
            h - 56.0,
        ),
    )
}

struct Lcg(u32);

impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        f64::from(self.0 >> 8) / f64::from(1u32 << 24)
    }
}

fn stars(l: &mut Canvas<'_>, sky: Rect) {
    let mut rnd = Lcg(11);
    let (mut dim, mut bright) = (Shape::default(), Shape::default());
    for _ in 0..trunc(sky.w * sky.h / 5200.0) {
        let x = sky.x + rnd.next() * sky.w;
        let y = sky.y + rnd.next() * sky.h;
        let r = 0.9 + rnd.next() * 1.5;
        if rnd.next() < 0.3 {
            bright.add(circle(x, y, r + 0.5));
        } else {
            dim.add(circle(x, y, r));
        }
    }
    l.fill(&dim, rgba(0xFFFFFF, 0.45));
    l.fill(&bright, rgba(0xFFFFFF, 0.92));
}

pub fn sky(c: &mut Canvas<'_>, sky_box: Rect) {
    let s = sky_box.rrect(37.0);
    let b = sky_box;
    c.clip(&s, 1.0, |l| {
        let stops = [stop(0.0, hex(0x20234F)), stop(1.0, hex(0x474DAE))];
        l.fill_linear(
            &s,
            &Linear {
                from: pt(b.x, b.y),
                to: pt(b.right(), b.bottom()),
                stops: &stops,
            },
        );
        l.glow(
            pt(b.x + b.w * 0.15, b.bottom()),
            b.w * 0.55,
            Tint {
                v: 0xB36BE0,
                alpha: 0.34,
            },
        );
        l.glow(
            pt(b.right(), b.y + b.h * 0.2),
            b.w * 0.5,
            Tint {
                v: 0x5FA8FF,
                alpha: 0.26,
            },
        );
        stars(l, b);
    });
}

fn panel(c: &mut Canvas<'_>, vb: Rect, v: &View<'_>) {
    if c.tall() {
        let r = vb.h / 2.0 - 34.0;
        let pcx = vb.x + 40.0 + r;
        porthole(c, v.photo, pt(pcx, vb.cy()), r);
        let nx = pcx + r + 44.0;
        let nw = vb.right() - 150.0 - nx;
        name(c, v, (pt(nx + nw / 2.0, vb.cy() - 30.0), nw, 92.0));
        draw_rocket(
            c,
            pose(vb.right() - 88.0, vb.cy() + 6.0, 1.18, deg(30.0)),
            P.peri_d,
        );
        P.sticker(
            c,
            &puffy_star(pt(vb.right() - 150.0, vb.y + 52.0), (15.0, 7.5), deg(-10.0)),
            P.yel,
        );
        c.fill(
            &sparkle(vb.right() - 40.0, vb.bottom() - 48.0, 9.0),
            P.white,
        );
        return;
    }
    column_decor(c, vb, v);
}

fn column_decor(c: &mut Canvas<'_>, vb: Rect, v: &View<'_>) {
    let r = (vb.w / 2.0 - 46.0).min(146.0);
    let pcy = vb.y + 46.0 + r;
    porthole(c, v.photo, pt(vb.cx(), pcy), r);
    let ny = pcy + r + 76.0;
    name(c, v, (pt(vb.cx(), ny), vb.w - 48.0, 66.0));
    let top = ny + 112.0;
    let rest = vb.bottom() - 22.0 - top;
    let s = (rest / 176.0).min(1.7);
    draw_rocket(
        c,
        pose(vb.cx() + 8.0, top + rest * 0.5, s, deg(32.0)),
        P.peri_d,
    );
    draw_saturn(
        c,
        pose(vb.x + 62.0, vb.bottom() - 70.0, 22.0, deg(-18.0)),
        P.saturn(),
    );
    P.sticker(
        c,
        &puffy_star(
            pt(vb.right() - 58.0, top + rest * 0.2),
            (17.0, 8.5),
            deg(12.0),
        ),
        P.yel,
    );
    c.fill(
        &sparkle(vb.right() - 46.0, vb.bottom() - 64.0, 10.0),
        P.white,
    );
    c.fill(
        &sparkle(vb.x + 48.0, top + rest * 0.22, 7.0),
        rgba(0xFFFFFF, 0.9),
    );
}

pub fn porthole(c: &mut Canvas<'_>, photo: Option<&Photo>, at: Pt, r: f64) {
    let (cx, cy) = (at.x, at.y);
    c.shadow(
        &circle(cx, cy, r + 17.0),
        drop(0.0, 5.0, 10.0, rgba(0x0E1030, 0.55)),
    );
    c.fill(&circle(cx, cy, r + 17.0), P.peri);
    c.fill(&circle(cx, cy, r + 12.0), P.white);
    c.fill(&circle(cx, cy, r + 5.0), P.peri_d);
    c.medallion(
        photo,
        Medallion {
            cx,
            cy,
            r,
            angle: 0.0,
            tint: Tint {
                v: 0xC3C7FB,
                alpha: 0.58,
            },
        },
    );
    c.shadow(
        &circle(cx - r * 0.80, cy - r * 0.72, r * 0.30),
        drop(0.0, 3.0, 5.0, rgba(0x0E1030, 0.45)),
    );
    draw_saturn(
        c,
        pose(cx - r * 0.80, cy - r * 0.72, r * 0.27, deg(-20.0)),
        P.saturn(),
    );
    P.sticker(
        c,
        &puffy_star(
            pt(cx + r * 0.86, cy - r * 0.62),
            (r * 0.17, r * 0.085),
            deg(14.0),
        ),
        P.yel,
    );
    P.sticker(
        c,
        &puffy_star(
            pt(cx + r * 0.70, cy + r * 0.84),
            (r * 0.11, r * 0.055),
            deg(-10.0),
        ),
        P.yel,
    );
}

pub fn name(c: &mut Canvas<'_>, v: &View<'_>, at: (Pt, f64, f64)) {
    let (Pt { x: cx, y: cy }, max_w, max_size) = at;
    let name_t = c.f.fit_size(
        tracked(max_size, Face::Round, 1.0),
        &v.name,
        (max_w - 18.0, 34.0),
    );
    let shown = c.f.clamp(name_t, &v.name, max_w - 18.0);
    let ns = xf(&c.text_mid_shape(name_t, &shown), mv(cx, cy));
    let outer = c.text_outline(&ns, 17.0);
    c.outline_shadow(&outer, drop(0.0, 3.0, 5.0, rgba(0x0E1030, 0.5)));
    c.stamp(&outer, (0.0, 0.0), P.white);
    c.stamp(&c.text_outline(&ns, 9.0), (0.0, 0.0), P.navy);
    c.fill(&ns, P.yel);
    let per_t = tracked(25.0, Face::Round, 1.4);
    let pw = c.f.width(per_t, &v.period) + 84.0;
    let py = cy + name_t.size * 0.5 + 42.0;
    c.fill(
        &Rect::new(cx - pw / 2.0 - 3.0, py - 25.0, pw + 6.0, 50.0).rrect(25.0),
        P.white,
    );
    c.fill(
        &Rect::new(cx - pw / 2.0, py - 22.0, pw, 44.0).rrect(22.0),
        P.navy,
    );
    c.text_mid(center(per_t, &v.period, cx, py), P.white);
    c.fill(&sparkle(cx - pw / 2.0 + 24.0, py, 8.5), P.yel);
    c.fill(&sparkle(cx + pw / 2.0 - 24.0, py, 8.5), P.yel);
}

const fn row_style() -> RowStyle {
    RowStyle {
        main: txt(40.0, Face::Round),
        sub: txt(27.0, Face::Round),
        time: tracked(36.0, Face::Round, 0.6),
        pill: tracked(28.0, Face::Round, 0.4),
        cap_pad: 17.0,
        gutter: 24.0,
        min_slot: 46.0,
        slot_gap: 8.0,
    }
}

pub const BADGE_R: f64 = 46.0;
const GAP: f64 = 12.0;

fn table(c: &mut Canvas<'_>, t: Rect, v: &View<'_>) {
    let st = row_style();
    let bcx = t.x + BADGE_R + 4.0;
    let sx = bcx + 14.0;
    let time_x = t.x + 2.0 * BADGE_R + 34.0;
    let spec = TableSpec {
        inner_w: t.right() - 28.0 - time_x,
        avail: t.h - 34.0,
        gap: GAP,
        min_row: 2.0 * BADGE_R - 2.0,
        pad: 12.0,
        k_max: c.k_max(),
    };
    let (fit, days) = fit_week(c.f, &v.days, &st, spec);
    let mut row_y = t.y;
    for (i, d) in days.iter().enumerate() {
        let (rh, y) = (fit.heights[i], row_y);
        row_y += rh + GAP;
        let cy = y + rh / 2.0;
        row_frame(
            c,
            Rect::new(sx, y, t.right() - sx, rh),
            d.off() || d.slots.is_empty(),
        );
        badge(c, pt(bcx, cy), d);
        if d.slots.is_empty() {
            c.fill(&Rect::new(time_x, cy - 2.0, 30.0, 4.0).rrect(2.0), P.peri);
        } else if d.off() {
            let off_t = tracked(38.0 * fit.k, Face::Round, 4.0);
            let off = layout_off(
                c.f,
                &d.slots[0],
                (off_t, st.sub.scaled(fit.k)),
                t.right() - 28.0 - time_x,
            );
            off.draw(c, pt(time_x, cy), (P.peri_d, P.sub));
        } else {
            let tr = TableRow {
                st: &st,
                fit: &fit,
                i,
                time_x,
            };
            draw_table_slots(c, &tr, y + (rh - fit.totals[i]) / 2.0, &SLOT_PAINT);
        }
    }
    table_foot(c, t, &v.updated);
}

const SLOT_PAINT: SlotPaint<'static> = SlotPaint {
    time_ink: P.navy,
    unsure_ink: P.peri_d,
    ink: P.navy,
    sub: P.sub,
    changed_fill: P.yel,
    changed_ink: P.navy,
    changed_ring: P.peri_d,
    cap_h: 44.0,
    dash_on: 6.0,
    dash_off: 4.5,
    dash_w: 2.4,
    separator: None,
};

fn table_foot(c: &mut Canvas<'_>, t: Rect, updated: &str) {
    P.sticker(
        c,
        &puffy_star(pt(t.x + 16.0, t.bottom() - 12.0), (12.0, 6.0), deg(8.0)),
        P.yel,
    );
    c.text_mid(
        right(
            tracked(19.0, Face::Bold, 0.2),
            updated,
            t.right() - 4.0,
            t.bottom() - 11.0,
        ),
        P.navy,
    );
}

fn row_frame(c: &mut Canvas<'_>, r: Rect, quiet: bool) {
    let halo = Rect::new(r.x - 6.0, r.y - 6.0, r.w + 12.0, r.h + 12.0).rrect(30.0);
    c.fill(&halo, rgba(0xFFFFFF, 0.50));
    c.stroke(&halo, 1.6, rgba(0x8A92F0, 0.60));
    let sh = r.rrect(24.0);
    c.fill(&sh, if quiet { hex(0xE9EBFE) } else { P.white });
    c.stroke(&sh, 2.6, P.peri);
    for (x, y, col) in [
        (r.x + r.w * 0.36, r.y - 6.0, P.yel),
        (r.x + r.w * 0.88, r.bottom() + 6.0, hex(0xE4E6FF)),
    ] {
        c.fill(&circle(x, y, 6.6), P.peri);
        c.fill(&circle(x, y, 4.2), col);
    }
}

fn ring(c: &mut Canvas<'_>, m: Affine, a0: f64, a1: f64) {
    let mut s = Shape::default();
    s.arc(Arc {
        cx: 0.0,
        cy: 0.0,
        rx: 64.0,
        ry: 25.0,
        a0,
        a1,
    });
    let s = xf(&s, m);
    c.stroke_butt(&s, 11.0, P.white);
    c.stroke_butt(&s, 6.5, P.yel);
}

fn badge(c: &mut Canvas<'_>, at: Pt, d: &Day) {
    let (bcx, cy) = (at.x, at.y);
    let sat = weekday(d.date) == 6;
    let ring_m = place(bcx, cy + 8.0, 1.0, deg(-13.0));
    if sat {
        ring(c, ring_m, PI, 2.0 * PI);
    }
    let sc = scallop(at, BADGE_R, 3.0, 12);
    c.shadow(&sc, drop(0.0, 2.5, 4.0, rgba(0x5C63C8, 0.30)));
    c.fill(&scallop(at, BADGE_R + 3.4, 3.0, 12), P.peri);
    c.fill(&sc, P.white);
    let inner = circle(bcx, cy, BADGE_R - 7.5);
    c.clip(&inner, 1.0, |l| {
        l.fill(&inner, P.yel);
        checker(
            l,
            Rect::new(bcx - 48.0, cy - 48.0, 96.0, 96.0),
            8.0,
            rgba(0xFFFFFF, 0.36),
        );
    });
    c.stroke_butt(
        &dash(&circle(bcx, cy, BADGE_R - 12.5), 3.0, 3.4),
        1.3,
        rgba(0xFFFFFF, 0.95),
    );
    c.text_mid(
        center(
            tracked(15.0, Face::XBold, 1.3),
            DOW_EN[weekday(d.date)],
            bcx,
            cy - 15.0,
        ),
        P.navy,
    );
    let day = format!("{:02}", d.date.day());
    c.text_mid(
        center(tracked(30.0, Face::Round, 0.4), &day, bcx, cy + 10.0),
        P.navy,
    );
    if sat {
        ring(c, ring_m, 0.0, PI);
    }
}
