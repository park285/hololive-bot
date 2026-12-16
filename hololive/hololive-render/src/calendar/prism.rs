use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::sync::OnceLock;

use super::gfx::{rounded_tri, sparkle};
use super::layout::{Board, GRID_CELL_GAP, GRID_PAD_X, MonthGrid};
use super::model::{Celebrant, Spec, col_alpha, group_by_day};
use super::{prism_grid, prism_index};
use crate::draw::canvas::{Canvas, Linear, Tint, stop};
use crate::draw::color::{Rgba, hex, mix, rgba};
use crate::draw::geom::{Arc, Rect, Shape, deg, mv, place, pt, rect, xf};
use crate::draw::image::{Backdrop, Image};
use crate::draw::num::{float, int};
use crate::draw::resample::approx_bilinear;
use crate::draw::text::{Face, center, left, right, tracked, txt};

pub const WIDTH: f64 = 1600.0;
pub const DOW_KO: [&str; 7] = ["일", "월", "화", "수", "목", "금", "토"];

pub struct Look {
    pub sky_top: Rgba,
    pub sky_bot: Rgba,
    pub bloom_a: Rgba,
    pub bloom_b: Rgba,
    pub nebula_band: Rgba,
    pub accent: Rgba,
    pub accent_soft: Rgba,
    pub accent_deep: Rgba,
    pub gold_accent: Rgba,
    pub prism_a: Rgba,
    pub prism_b: Rgba,
    pub prism_c: Rgba,
    pub horizon_rule: Rgba,
    pub dow_bg: Rgba,
    pub dow_fg: Rgba,
    pub dow_sat_bg: Rgba,
    pub dow_sat_fg: Rgba,
    pub dow_sun_bg: Rgba,
    pub dow_sun_fg: Rgba,
    pub quiet_fill: Rgba,
    pub quiet_sat: Rgba,
    pub quiet_sun: Rgba,
    pub quiet_border: Rgba,
    pub quiet_stroke_w: f64,
    pub quiet_num: Rgba,
    pub empty_slot: Rgba,
    pub card_fill0: Rgba,
    pub card_fill1: Rgba,
    pub card_plate: Rgba,
    pub plate_sep: Rgba,
    pub card_border: Rgba,
    pub card_shadow: Rgba,
    pub cutout_outer: Rgba,
    pub cutout_inner: Rgba,
    pub head_badge: Badge,
    pub cell_badge: Badge,
    pub index_fill: Rgba,
    pub index_border: Rgba,
    pub index_shadow: Rgba,
    pub index_bar_end: Rgba,
    pub ink: Rgba,
    pub sub_ink: Rgba,
    pub muted: Rgba,
}

#[derive(Clone, Copy)]
pub struct Badge {
    pub bg: Rgba,
    pub line: Rgba,
    pub fg: Rgba,
}

struct Seed {
    sky: (u32, u32),
    bloom: (u32, u32),
    band: u32,
    accent: (u32, u32, u32),
    gold: u32,
    prisms: [(u32, f64); 3],
    horizon: u32,
    dow: (u32, u32),
    sat: (u32, u32),
    sun_bg: u32,
    quiet_border: u32,
    quiet_num: u32,
    empty: u32,
    plate: (u32, u32),
    card_border: u32,
    shadow: (u32, f64, f64),
    quiet_sat_a: f64,
    head_badge: (u32, u32, u32),
    cell_badge: (u32, u32, u32),
    index: (u32, u32, u32),
    inks: (u32, u32, u32),
}

const BIRTHDAY: Seed = Seed {
    sky: (0xFCEEF4, 0xEDE0EA),
    bloom: (0xFFC9DD, 0xFFE2C6),
    band: 0xF8DCE8,
    accent: (0xE64978, 0xFFE5EE, 0xB82E58),
    gold: 0xE09224,
    prisms: [(0xFF598C, 0.23), (0xFFAE52, 0.21), (0x45C4FF, 0.18)],
    horizon: 0xE3BDCB,
    dow: (0xEEDCE6, 0x4E3948),
    sat: (0xDFECFC, 0x225EC7),
    sun_bg: 0xFBD9E4,
    quiet_border: 0xDFC3D1,
    quiet_num: 0x7E687A,
    empty: 0xDFC3D1,
    plate: (0xFCF5F8, 0xEAD2DE),
    card_border: 0xEE7599,
    shadow: (0x7A1E42, 0.16, 0.11),
    quiet_sat_a: 0.72,
    head_badge: (0xFFEBF1, 0xF29EB8, 0xC22E5B),
    cell_badge: (0xFFF0F4, 0xF2A0B9, 0xC22E5B),
    index: (0xFFFCFD, 0xE5A6BE, 0xF2845C),
    inks: (0x221724, 0x695566, 0x947F91),
};

const ANNIVERSARY: Seed = Seed {
    sky: (0xEAF5FF, 0xD8E9FA),
    bloom: (0xB8E0FF, 0xCFDDFE),
    band: 0xD8ECFF,
    accent: (0x1195EC, 0xE0F3FF, 0x0D6CB5),
    gold: 0xDC9018,
    prisms: [(0x27C7FF, 0.25), (0x4E9EED, 0.21), (0x75E5EE, 0.24)],
    horizon: 0xB8D3EE,
    dow: (0xDCEAF8, 0x32496B),
    sat: (0xD0E6FE, 0x185BC9),
    sun_bg: 0xFADBE5,
    quiet_border: 0xBDD4EC,
    quiet_num: 0x687F9E,
    empty: 0xB5CEE8,
    plate: (0xF5FAFF, 0xD0E3F5),
    card_border: 0x47B2F8,
    shadow: (0x0D3B70, 0.15, 0.10),
    quiet_sat_a: 0.74,
    head_badge: (0xFFF4D6, 0xEDB54C, 0x8F5305),
    cell_badge: (0xFFF4D9, 0xEDB650, 0x8F5305),
    index: (0xFCFDFE, 0x8FC2F2, 0x27C7FF),
    inks: (0x14243D, 0x4E6482, 0x7A90AE),
};

const fn badge(v: (u32, u32, u32)) -> Badge {
    Badge {
        bg: hex(v.0),
        line: hex(v.1),
        fg: hex(v.2),
    }
}

fn light(s: &Seed) -> Look {
    Look {
        sky_top: hex(s.sky.0),
        sky_bot: hex(s.sky.1),
        bloom_a: hex(s.bloom.0),
        bloom_b: hex(s.bloom.1),
        nebula_band: hex(s.band),
        accent: hex(s.accent.0),
        accent_soft: hex(s.accent.1),
        accent_deep: hex(s.accent.2),
        gold_accent: hex(s.gold),
        prism_a: rgba(s.prisms[0].0, s.prisms[0].1),
        prism_b: rgba(s.prisms[1].0, s.prisms[1].1),
        prism_c: rgba(s.prisms[2].0, s.prisms[2].1),
        horizon_rule: hex(s.horizon),
        dow_bg: hex(s.dow.0),
        dow_fg: hex(s.dow.1),
        dow_sat_bg: hex(s.sat.0),
        dow_sat_fg: hex(s.sat.1),
        dow_sun_bg: hex(s.sun_bg),
        dow_sun_fg: hex(0xCF325E),
        quiet_fill: rgba(0xFFFFFF, 0.66),
        quiet_sat: rgba(0xEEF6FF, s.quiet_sat_a),
        quiet_sun: rgba(0xFFF0F5, 0.72),
        quiet_border: hex(s.quiet_border),
        quiet_stroke_w: 1.35,
        quiet_num: hex(s.quiet_num),
        empty_slot: rgba(s.empty, 0.30),
        card_fill0: hex(0xFFFFFF),
        card_fill1: hex(0xFFFFFF),
        card_plate: hex(s.plate.0),
        plate_sep: hex(s.plate.1),
        card_border: hex(s.card_border),
        card_shadow: rgba(s.shadow.0, s.shadow.1),
        cutout_outer: rgba(0x142038, 0.16),
        cutout_inner: hex(0xFFFFFF),
        head_badge: badge(s.head_badge),
        cell_badge: badge(s.cell_badge),
        index_fill: hex(s.index.0),
        index_border: hex(s.index.1),
        index_shadow: rgba(s.shadow.0, s.shadow.2),
        index_bar_end: hex(s.index.2),
        ink: hex(s.inks.0),
        sub_ink: hex(s.inks.1),
        muted: hex(s.inks.2),
    }
}

pub fn look(is_bday: bool) -> Look {
    light(if is_bday { &BIRTHDAY } else { &ANNIVERSARY })
}

pub type ByDay<'a, 'p> = BTreeMap<i32, Vec<&'a Celebrant<'p>>>;

pub struct Prism<'a, 'p> {
    pub spec: &'a Spec<'p>,
    pub lay: &'a Board,
    pub th: &'a Look,
    pub by_day: &'a ByDay<'a, 'p>,
}

pub fn paint(c: &mut Canvas<'_>, spec: &Spec<'_>, sky: &OnceLock<Backdrop>) {
    let by_day = group_by_day(&spec.entries);
    let th = look(spec.is_bday);
    let cal = MonthGrid::new(spec.year, spec.month);
    let lay = Board::new(cal, spec.entries.is_empty());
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
    prism_grid::month_grid(c, &px);
    if spec.entries.is_empty() {
        prism_index::empty_banner(c, &px);
    } else {
        let side = super::sidebar::Sidebar {
            paper: th.index_fill,
            rule: th.quiet_border,
            ink: th.ink,
            sub: th.sub_ink,
            accent: th.index_bar_end,
            round: true,
        };
        let bounds = Rect::new(1158.0, 132.0, 402.0, 726.0);
        c.shadow(
            &bounds.rrect(18.0),
            crate::draw::canvas::drop(0.0, 4.0, 12.0, th.index_shadow),
        );
        side.draw(c, (spec, &by_day), bounds);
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
    let mh = usize::try_from(crate::draw::num::trunc(c.h * 200.0 / c.w).max(240)).unwrap_or(240);
    let mut sky = Image::sized(mw, mh);
    for y in 0..mh {
        let v = float(y) / float(mh - 1);
        for x in 0..mw {
            let col = sky_pixel(th, float(x) / float(mw - 1), v);
            let o = sky.offset(int(x), int(y));
            sky.pix[o..o + 4].copy_from_slice(&[col.r, col.g, col.b, col.a]);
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

fn header_labels(spec: &Spec<'_>) -> (String, String) {
    let (n, m) = (spec.entries.len(), spec.month_number());
    if spec.is_bday {
        (format!("생일 {n}명"), format!("{m}월 생일 달력"))
    } else {
        (
            format!("데뷔 기념일 {n}명"),
            format!("{m}월 데뷔 기념일 달력"),
        )
    }
}

fn lockup(c: &mut Canvas<'_>, px: &Prism<'_, '_>, tx: f64, ink: &Ink) {
    let (spec, th, s) = (px.spec, px.th, ink.scale);
    let kicker_t = tracked(15.5 * s, Face::Bold, 0.6);
    let kicker = format!("{:04}.{:02}", spec.year, spec.month_number());
    let pill_h = 25.0 * s;
    let pill_cy = ink.top + pill_h / 2.0 + 1.0;
    c.text_mid(left(kicker_t, &kicker, tx, pill_cy), th.sub_ink);
    let (count, title) = header_labels(spec);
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
    let raw = c.text_shape(left(tracked(42.0 * s, Face::XBold, -0.9), &title, tx, 0.0));
    let (_, _, _, ty1) = raw.bounds();
    c.fill(&xf(&raw, mv(0.0, ink.bottom - ty1)), th.ink);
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

pub fn column_x(lay: &Board, col: i32) -> f64 {
    GRID_PAD_X + f64::from(col) * (lay.width + GRID_CELL_GAP)
}

fn weekdays(c: &mut Canvas<'_>, px: &Prism<'_, '_>) {
    let (lay, th) = (px.lay, px.th);
    let top = lay.head_top + lay.head_h + lay.horizon_gap;
    for (i, label) in (0..).zip(DOW_KO) {
        let db = Rect::new(column_x(lay, i), top, lay.width, lay.dow_h);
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
