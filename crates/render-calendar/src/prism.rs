use std::f64::consts::PI;
use std::sync::OnceLock;

use hololive_render::draw::canvas::{Canvas, Linear, Tint, stop};
use hololive_render::draw::color::{Rgba, mix, rgba};
use hololive_render::draw::geom::{Arc, Rect, Shape, deg, mv, place, pt, rect, xf};
use hololive_render::draw::image::{Backdrop, Image};
use hololive_render::draw::num::{float, int};
use hololive_render::draw::resample::approx_bilinear;
use hololive_render::draw::text::{Face, center, left, right, tracked, txt};

use super::gfx::{rounded_tri, sparkle};
use super::layout::{Board, GRID_CELL_W, GRID_PAD_X, MonthGrid, WIDTH, multi_days};
use super::model::{DOW_KO, Spec, col_alpha, group_by_day};
use super::prism_grid::{self, Prism, column_x};
use super::prism_index;
use super::prism_palette::{Look, look};

pub fn paint(c: &mut Canvas<'_>, spec: &Spec<'_>, sky: &OnceLock<Backdrop>) {
    let by_day = group_by_day(&spec.entries);
    let th = look(spec.is_bday);
    let cal = MonthGrid::new(spec.year, spec.month);
    let lay = Board::new(cal, multi_days(&by_day), spec.entries.len());
    let px = Prism {
        spec,
        lay: &lay,
        th: &th,
        by_day: &by_day,
    };
    let mut painted = false;
    let cached = sky.get_or_init(|| {
        backdrop(c, &th);
        painted = true;
        Backdrop::capture(&c.img)
    });
    if !painted {
        cached.paint(&mut c.img);
    }
    header(c, &px);
    weekdays(c, &px);
    let grid_bottom = prism_grid::month_grid(c, &px);
    if spec.entries.is_empty() {
        prism_index::empty_banner(c, &px);
    } else {
        let below = prism_index::month_index(c, &px, grid_bottom);
        prism_index::multi_day_cards(c, &px, below);
    }
    footer(c, &px);
}

fn sky_pixel(th: &Look, u: f64, v: f64) -> Rgba {
    let base = mix(th.sky_top, th.sky_bot, v);
    let d_band = (u + 0.28 * v - 0.30) / 0.38;
    let d1 = ((u - 0.84) / 0.34).hypot((v - 0.11) / 0.22);
    let d2 = ((u - 0.16) / 0.40).hypot((v - 0.62) / 0.36);
    let col = mix(base, th.nebula_band, 0.28 * (-d_band * d_band).exp());
    let col = mix(col, th.bloom_a, 0.56 * (-d1 * d1).exp());
    mix(col, th.bloom_b, 0.38 * (-d2 * d2).exp())
}

fn backdrop(c: &mut Canvas<'_>, th: &Look) {
    let mw = 200usize;
    let mh = usize::try_from(hololive_render::draw::num::trunc(c.h * 200.0 / c.w).max(240))
        .unwrap_or(240);
    let mut sky = Image::sized(mw, mh);
    for y in 0..mh {
        let v = float(y) / float(mh - 1);
        for x in 0..mw {
            let col = sky_pixel(th, float(x) / float(mw - 1), v);
            let o = sky.offset(int(x), int(y));
            sky.pixels[o..o + 4].copy_from_slice(&[col.r, col.g, col.b, col.a]);
        }
    }
    approx_bilinear(&mut c.img, &sky);
}

fn orbit_arc(a0: f64, a1: f64) -> Shape {
    let mut s = Shape::default();
    s.arc(Arc {
        cx: 0.0,
        cy: 0.0,
        rx: 118.0,
        ry: 39.0,
        a0,
        a1,
    });
    s
}

fn emblem(c: &mut Canvas<'_>, right_edge: f64, cy: f64, th: &Look) {
    let cx = right_edge - 118.0;
    c.glow(
        pt(cx, cy),
        108.0,
        Tint {
            v: th.accent.rgb24(),
            alpha: 0.12,
        },
    );
    let orbit = place(cx, cy + 4.0, 1.0, -0.25);
    c.stroke(
        &xf(&orbit_arc(0.0, 2.0 * PI), orbit),
        1.3,
        col_alpha(th.accent, 0.16),
    );
    let back = rounded_tri(pt(cx - 24.0, cy + 7.0), 54.0, 9.0, deg(-16.0));
    let mid = rounded_tri(pt(cx + 5.0, cy - 4.0), 56.0, 9.0, deg(0.0));
    let inner = rounded_tri(pt(cx + 5.0, cy - 4.0), 53.5, 8.2, deg(0.0));
    let front = rounded_tri(pt(cx + 27.0, cy + 13.0), 37.0, 6.0, deg(18.0));
    c.fill(&back, th.prism_b);
    c.fill(&mid, th.prism_a);
    c.stroke(&inner, 1.1, rgba(0xFFFFFF, 0.78));
    c.stroke(&mid, 1.8, col_alpha(th.accent, 0.46));
    c.fill(&front, th.prism_c);
    c.stroke(&front, 1.4, col_alpha(th.gold_accent, 0.48));
    let fore = orbit_arc(0.06 * PI, 0.94 * PI);
    c.stroke(&xf(&fore, orbit), 2.4, col_alpha(th.accent, 0.36));
    c.fill(&sparkle(cx - 78.0, cy - 29.0, 10.5), th.accent);
    c.fill(&sparkle(cx + 76.0, cy - 25.0, 11.5), th.gold_accent);
    c.fill(
        &sparkle(cx + 56.0, cy + 32.0, 7.2),
        col_alpha(th.accent, 0.68),
    );
}

struct Ink {
    top: f64,
    right: f64,
    bottom: f64,
    scale: f64,
}

fn numeral(c: &mut Canvas<'_>, px: &Prism<'_, '_>, hb: Rect, scale: f64) -> Ink {
    let th = px.th;
    let t = tracked(104.0 * scale, Face::XBold, -3.0 * scale);
    let num = format!("{:02}", px.spec.month_number());
    let raw = c.text_shape(left(t, &num, 0.0, 0.0));
    let (nx0, ny0, _, ny1) = raw.bounds();
    let ns = xf(&raw, mv(hb.x - nx0, hb.cy() - f64::midpoint(ny0, ny1)));
    let (ink_left, top, right, bottom) = ns.bounds();
    c.fill(&xf(&ns, mv(3.0, 4.0)), col_alpha(th.accent, 0.16));
    c.fill_linear(
        &ns,
        &Linear {
            from: pt(ink_left, top),
            to: pt(ink_left, bottom),
            stops: &[stop(0.0, th.accent), stop(1.0, th.accent_deep)],
        },
    );
    Ink {
        top,
        right,
        bottom,
        scale,
    }
}

fn count_label(spec: &Spec<'_>) -> String {
    let n = spec.entries.len();
    if n == 0 {
        "기념일 없음".to_owned()
    } else if spec.is_bday {
        format!("생일 {n}명")
    } else {
        format!("데뷔 기념일 {n}명")
    }
}

fn lockup(c: &mut Canvas<'_>, px: &Prism<'_, '_>, tx: f64, ink: &Ink) {
    let (spec, th, s) = (px.spec, px.th, ink.scale);
    let kicker_t = tracked(15.5 * s, Face::Bold, 0.6);
    let kicker = format!("{:04}.{:02}", spec.year, spec.month_number());
    let pill_h = 25.0 * s;
    let pill_cy = ink.top + pill_h / 2.0 + 1.0;
    c.text_mid(left(kicker_t, &kicker, tx, pill_cy), th.sub_ink);
    let (count, title) = (count_label(spec), spec.title());
    let kw = c.f.width(kicker_t, &kicker);
    let pill_t = txt(13.2 * s, Face::XBold);
    let pill_w = c.f.width(pill_t, &count) + 26.0;
    let pill_x = tx + kw + 12.0;
    let pill = Rect::new(pill_x, pill_cy - pill_h / 2.0, pill_w, pill_h).rrect(pill_h / 2.0);
    c.fill(&pill, th.head_badge.bg);
    c.stroke(&pill, 1.2, th.head_badge.line);
    c.text_mid(
        center(pill_t, &count, pill_x + pill_w / 2.0, pill_cy),
        th.head_badge.fg,
    );
    let title_t = tracked(42.0 * s, Face::XBold, -0.9);
    let (_, _, _, bottom) = c.text_shape(left(title_t, &title, tx, 0.0)).bounds();
    c.text(left(title_t, &title, tx, ink.bottom - bottom), th.ink);
}

fn header(c: &mut Canvas<'_>, px: &Prism<'_, '_>) {
    let (lay, th) = (px.lay, px.th);
    let hb = Rect::new(
        GRID_PAD_X,
        lay.head_top,
        WIDTH - GRID_PAD_X * 2.0,
        lay.head_h,
    );
    let ink = numeral(c, px, hb, (lay.head_h / 144.0).min(1.0));
    let div_x = ink.right + 22.0;
    let div_h = (ink.bottom - ink.top - 2.0).max(24.0);
    c.fill(
        &Rect::new(div_x, ink.top + 1.0, 3.2, div_h).rrect(1.6),
        col_alpha(th.accent, 0.46),
    );
    lockup(c, px, div_x + 22.0, &ink);
    emblem(c, hb.right(), hb.cy(), th);
    let hy = lay.head_top + lay.head_h + 3.0;
    c.fill(
        &rect(
            GRID_PAD_X + 8.0,
            hy - 0.8,
            WIDTH - GRID_PAD_X * 2.0 - 16.0,
            1.5,
        ),
        th.horizon_rule,
    );
    c.fill(&sparkle(GRID_PAD_X, hy, 6.2), th.accent);
    c.fill(&sparkle(WIDTH - GRID_PAD_X, hy, 6.2), th.accent);
}

fn weekdays(c: &mut Canvas<'_>, px: &Prism<'_, '_>) {
    let (lay, th) = (px.lay, px.th);
    let top = lay.head_top + lay.head_h + lay.horizon_gap;
    for (i, label) in (0..).zip(DOW_KO) {
        let db = Rect::new(column_x(i), top, GRID_CELL_W, lay.dow_h);
        let (bg, fg) = match i {
            0 => (th.dow_sun_bg, th.dow_sun_fg),
            6 => (th.dow_sat_bg, th.dow_sat_fg),
            _ => (th.dow_bg, th.dow_fg),
        };
        c.fill(&db.rrect(10.0), bg);
        c.text_mid(center(txt(14.5, Face::XBold), label, db.cx(), db.cy()), fg);
    }
}

fn footer(c: &mut Canvas<'_>, px: &Prism<'_, '_>) {
    let (spec, th) = (px.spec, px.th);
    let fy = px.lay.total_h - 18.0;
    c.fill(
        &rect(GRID_PAD_X, fy - 14.0, WIDTH - GRID_PAD_X * 2.0 - 14.0, 1.2),
        col_alpha(th.horizon_rule, 0.78),
    );
    c.fill(&sparkle(WIDTH - GRID_PAD_X, fy - 13.4, 4.6), th.accent);
    c.text_mid(
        left(
            txt(12.0, Face::Bold),
            "한국 표준시(KST) 기준",
            GRID_PAD_X,
            fy,
        ),
        th.muted,
    );
    let stamp = format!("{}년 {}월", spec.year, spec.month_number());
    c.text_mid(
        right(
            tracked(12.0, Face::Bold, 0.3),
            &stamp,
            WIDTH - GRID_PAD_X,
            fy,
        ),
        th.muted,
    );
}
