use super::layout::{
    Pill, RowStyle, SlotPaint, TableRow, TableSpec, draw_table_slots, fit_week, layout_off, pill,
};
use super::prepare::{DOW_KO, Day, View, weekday};
use crate::Photo;
use crate::draw::canvas::{Canvas, Medallion, Tint, drop};
use crate::draw::color::{Rgba, hex, hsl, rgba};
use crate::draw::geom::{Pt, Rect, circle, rect};
use crate::draw::num::trunc;
use crate::draw::text::{Face, center, left, right, tracked, txt};

struct Pal {
    accent: Rgba,
    soft: Rgba,
    tint: Rgba,
    ink: Rgba,
    sub: Rgba,
    rule: Rgba,
    white: Rgba,
}

const FALLBACK_HUE: f64 = 230.0;

impl Pal {
    fn new(photo: Option<&Photo>) -> Self {
        let hue = photo.map_or(FALLBACK_HUE, dominant_hue);
        Self {
            accent: hsl(hue, 0.62, 0.46),
            soft: hsl(hue, 0.70, 0.95),
            tint: hsl(hue, 0.55, 0.90),
            ink: hsl(hue, 0.28, 0.17),
            sub: hsl(hue, 0.14, 0.38),
            rule: hsl(hue, 0.30, 0.88),
            white: hex(0xFFFFFF),
        }
    }
}

pub fn render(c: &mut Canvas<'_>, v: &View<'_>) {
    let p = Pal::new(v.photo);
    c.fill(&rect(0.0, 0.0, c.w, c.h), p.soft);
    if c.tall() {
        band(c, &p, v);
    } else {
        column(c, &p, v);
    }
    table(c, &p, table_box(c), v);
}

fn ring(c: &mut Canvas<'_>, p: &Pal, photo: Option<&Photo>, at: (f64, f64, f64)) {
    let (cx, cy, r) = at;
    c.shadow(
        &circle(cx, cy, r + 7.0),
        drop(0.0, 8.0, 14.0, rgba(0x000000, 0.16)),
    );
    c.fill(&circle(cx, cy, r + 7.0), p.white);
    let tint = Tint {
        v: p.tint.rgb24(),
        alpha: 0.6,
    };
    c.medallion(
        photo,
        Medallion {
            cx,
            cy,
            r,
            angle: 0.0,
            tint,
        },
    );
}

const PERIOD_SIZE: f64 = 24.0;

fn band(c: &mut Canvas<'_>, p: &Pal, v: &View<'_>) {
    let w = c.w;
    c.fill(&rect(0.0, 0.0, w, 306.0), p.tint);
    c.fill(&rect(0.0, 0.0, w, 10.0), p.accent);
    ring(c, p, v.photo, (152.0, 160.0, 104.0));
    let name_w = w - 300.0 - 40.0;
    let name_t =
        c.f.fit_size(tracked(84.0, Face::XBold, -0.5), &v.name, (name_w, 40.0));
    let name = c.f.clamp(name_t, &v.name, name_w);
    c.text_mid(left(name_t, &name, 300.0, 132.0), p.ink);
    let period_t = tracked(PERIOD_SIZE, Face::XBold, 0.6);
    let cy = 132.0 + name_t.size * 0.5 + 42.0;
    pill(
        c,
        Pill {
            x: 300.0,
            cy,
            h: 44.0,
            pad: 20.0,
            t: period_t,
            s: &v.period,
        },
        p.accent,
        p.white,
    );
}

const COLUMN_W: f64 = 396.0;

fn table_box(c: &Canvas<'_>) -> Rect {
    if c.tall() {
        return Rect::new(28.0, 330.0, c.w - 56.0, c.h - 28.0 - 330.0);
    }
    Rect::new(
        COLUMN_W + 28.0,
        28.0,
        c.w - 28.0 - COLUMN_W - 28.0,
        c.h - 56.0,
    )
}

fn column(c: &mut Canvas<'_>, p: &Pal, v: &View<'_>) {
    let (vw, r, h) = (COLUMN_W, 150.0, c.h);
    c.fill(&rect(0.0, 0.0, vw, h), p.tint);
    c.fill(&rect(0.0, 0.0, 10.0, h), p.accent);
    let cy = h * 0.40 - 20.0;
    ring(c, p, v.photo, (vw / 2.0 + 5.0, cy, r));
    let name_t =
        c.f.fit_size(tracked(58.0, Face::XBold, -0.3), &v.name, (vw - 56.0, 32.0));
    let name = c.f.clamp(name_t, &v.name, vw - 56.0);
    c.text_mid(center(name_t, &name, vw / 2.0 + 5.0, cy + r + 76.0), p.ink);
    let period_t = tracked(PERIOD_SIZE, Face::XBold, 0.6);
    let pw = c.f.width(period_t, &v.period) + 40.0;
    let pcy = cy + r + 76.0 + name_t.size * 0.5 + 40.0;
    let pl = Pill {
        x: vw / 2.0 + 5.0 - pw / 2.0,
        cy: pcy,
        h: 44.0,
        pad: 20.0,
        t: period_t,
        s: &v.period,
    };
    pill(c, pl, p.accent, p.white);
}

const fn row_style() -> RowStyle {
    RowStyle {
        main: txt(34.0, Face::XBold),
        sub: txt(24.0, Face::Bold),
        time: tracked(32.0, Face::XBold, 0.4),
        pill: tracked(25.0, Face::XBold, 0.4),
        cap_pad: 16.0,
        gutter: 24.0,
        min_slot: 42.0,
        slot_gap: 8.0,
    }
}

const GAP: f64 = 10.0;
const DATE_W: f64 = 118.0;

fn spec(c: &Canvas<'_>, t: Rect) -> TableSpec {
    TableSpec {
        inner_w: t.right() - 26.0 - (t.x + DATE_W + 26.0),
        avail: t.h - 34.0,
        gap: GAP,
        min_row: 78.0,
        pad: 13.0,
        k_max: c.k_max(),
    }
}

const fn slot_paint(p: &Pal) -> SlotPaint<'static> {
    SlotPaint {
        time_ink: p.ink,
        unsure_ink: p.accent,
        ink: p.ink,
        sub: p.sub,
        changed_fill: p.accent,
        changed_ink: p.white,
        changed_ring: Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 0,
        },
        cap_h: 40.0,
        dash_on: 6.0,
        dash_off: 4.5,
        dash_w: 2.2,
        separator: None,
    }
}

fn table(c: &mut Canvas<'_>, p: &Pal, t: Rect, v: &View<'_>) {
    let st = row_style();
    let time_x = t.x + DATE_W + 26.0;
    let (fit, days) = fit_week(c.f, &v.days, &st, spec(c, t));
    let mut row_y = t.y;
    for (i, d) in days.iter().enumerate() {
        let (rh, y) = (fit.heights[i], row_y);
        row_y += rh + GAP;
        let cy = y + rh / 2.0;
        let row = Rect::new(t.x, y, t.w, rh).rrect(20.0);
        c.shadow(&row, drop(0.0, 3.0, 7.0, rgba(0x000000, 0.07)));
        c.fill(&row, p.white);
        date(c, p, d, (t.x, cy));
        c.fill(
            &Rect::new(t.x + DATE_W, y + 18.0, 3.0, rh - 36.0).rrect(1.5),
            p.rule,
        );
        if d.slots.is_empty() {
            c.fill(&Rect::new(time_x, cy - 2.0, 28.0, 4.0).rrect(2.0), p.rule);
        } else if d.off() {
            let off_t = tracked(34.0 * fit.k, Face::XBold, 3.0);
            let off = layout_off(
                c.f,
                &d.slots[0],
                (off_t, st.sub.scaled(fit.k)),
                t.right() - 26.0 - time_x,
            );
            off.draw(c, Pt { x: time_x, y: cy }, (p.sub, p.sub));
        } else {
            let paint = slot_paint(p);
            let tr = TableRow {
                st: &st,
                fit: &fit,
                i,
                time_x,
            };
            draw_table_slots(c, &tr, y + (rh - fit.totals[i]) / 2.0, &paint);
        }
    }
    let foot = tracked(19.0, Face::Bold, 0.2);
    c.text_mid(
        right(foot, &v.updated, t.right() - 2.0, t.bottom() - 11.0),
        p.sub,
    );
}

fn date(c: &mut Canvas<'_>, p: &Pal, d: &Day, at: (f64, f64)) {
    let (x, cy) = at;
    let dc = match weekday(d.date) {
        6 => hex(0x2F6FD6),
        0 => hex(0xD9446B),
        _ => p.ink,
    };
    let day = format!("{:02}", d.date.day());
    c.text_mid(
        left(tracked(38.0, Face::XBold, -0.5), &day, x + 24.0, cy),
        dc,
    );
    c.text_mid(
        left(
            tracked(20.0, Face::Bold, 1.0),
            DOW_KO[weekday(d.date)],
            x + 80.0,
            cy + 6.0,
        ),
        dc,
    );
}

fn dominant_hue(photo: &Photo) -> f64 {
    let img = photo.image();
    let mut hist = [0.0f64; 36];
    let (w, h) = (img.rect.dx(), img.rect.dy());
    let step = usize::try_from((w / 96).max(h / 96).max(1)).unwrap_or(1);
    for y in (0..h).step_by(step) {
        for x in (0..w).step_by(step) {
            let o = img.offset(x, y);
            let ch = |k: usize| f64::from(u32::from(img.pix[o + k]) * 0x101) / 65535.0;
            let (hue, s, val) = rgb_to_hsv(ch(0), ch(1), ch(2));
            if s < 0.35 || val < 0.35 {
                continue;
            }
            let mut wgt = s * val;
            if hue > 10.0 && hue < 50.0 {
                wgt *= 0.35;
            }
            hist[usize::try_from(trunc(hue / 10.0) % 36).unwrap_or(0)] += wgt;
        }
    }
    let mut best = 0;
    for i in 0..36 {
        if hist[i] + hist[(i + 1) % 36] > hist[best] + hist[(best + 1) % 36] {
            best = i;
        }
    }
    f64::from(u8::try_from(best).unwrap_or(0)) * 10.0 + 10.0
}

fn rgb_to_hsv(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    if mx <= 0.0 || mx - mn <= 0.0 {
        return (0.0, 0.0, mx);
    }
    let d = mx - mn;
    let s = d / mx;
    let mut h = if (mx - r).abs() <= 0.0 {
        ((g - b) / d) % 6.0
    } else if (mx - g).abs() <= 0.0 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h *= 60.0;
    if h < 0.0 {
        h += 360.0;
    }
    (h, s, mx)
}
