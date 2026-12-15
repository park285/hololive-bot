use std::f64::consts::PI;
use std::sync;

use super::Status;
use super::layout::{Span, TimeKind, mark_band, mark_ink, strike, text_struck};
use super::orbit_layout::{
    BOTTOM, CLOCK_TEXT, DETAIL_LH, DETAIL_TEXT, Group, Page, RIGHT, Row, TITLE_LH, TITLE_TEXT,
    TITLE_X, TOP,
};
use super::prepare::{DOW_KO, View, weekday};
use super::shapes::sparkle;
use crate::draw::canvas::{Canvas, Medallion, PreparedPhoto, Tint};
use crate::draw::color::{Rgba, hex, mix, rgba};
use crate::draw::geom::{Arc, Rect, Shape, circle, dash, line, mv, place, rect, xf};
use crate::draw::image::{Backdrop, IRect, Image};
use crate::draw::num::{ceil, float, round, trunc};
use crate::draw::resample::approx_bilinear;
use crate::draw::text::{Face, center, left, right, txt};

const WHITE: Rgba = hex(0xFAF7FF);
const GOLD: Rgba = hex(0xFFF17D);
const LILAC: Rgba = hex(0xDBD4EE);
const INK: Rgba = hex(0x302557);
pub const HORIZON: f64 = 226.0;

fn limb(y: f64) -> f64 {
    let v = (2.0 * y - TOP - BOTTOM) / (BOTTOM - TOP);
    -240.0 + 430.0 * (1.0 - 0.54 * v * v).max(0.0).sqrt()
}

fn put(img: &mut Image, x: i32, y: i32, c: Rgba) {
    let o = img.offset(x, y);
    img.pix[o..o + 4].copy_from_slice(&[c.r, c.g, c.b, c.a]);
}

fn sky(h: f64) -> Image {
    let mut sky = Image::sized(200, 288);
    let (top, bottom) = (hex(0x2E2268), hex(0x1B1741));
    let (band, halo) = (hex(0x45307E), hex(0x504395));
    let (sw, sh) = (sky.rect.dx(), sky.rect.dy());
    for y in 0..sh {
        let v = f64::from(y) / f64::from(sh - 1);
        let base = mix(top, bottom, v);
        let dy = (v * h - 125.0) / 144.0;
        for x in 0..sw {
            let u = f64::from(x) / f64::from(sw - 1);
            let (dx, d) = ((u - 0.84) / 0.20, (u + 0.3 * v - 0.24) / 0.42);
            let c = mix(
                mix(base, band, 0.24 * (-d * d).exp()),
                halo,
                0.65 * (-dx * dx - dy * dy).exp(),
            );
            put(&mut sky, x, y, c);
        }
    }
    sky
}

pub fn backdrop(c: &mut Canvas<'_>) {
    approx_bilinear(&mut c.img, &sky(c.h));
    stars(c);
    surface(c);
}

pub fn stars(c: &mut Canvas<'_>) {
    let mut seed: u32 = 47;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        f64::from(seed >> 8) / f64::from(1u32 << 24)
    };
    let (mut dim, mut bright) = (Shape::default(), Shape::default());
    for _ in 0..288 {
        let x = next() * c.w;
        let y = next() * c.h;
        let r = 0.65 + next() * 1.15;
        let star = circle(x, y, r);
        if x < TITLE_X || y < HORIZON || x > RIGHT + 11.0 {
            bright.add(star);
        } else {
            dim.add(star);
        }
    }
    c.fill(&dim, hex(0x453A66));
    c.fill(&bright, hex(0x655984));
}

fn texture(h: f64) -> Image {
    let mut tex = Image::sized(48, 180);
    let (lo, hi) = (hex(0x2C2364), hex(0x705DAC));
    let (tw, th) = (tex.rect.dx(), tex.rect.dy());
    for y in 0..th {
        let v = (HORIZON + (h - HORIZON) * f64::from(y) / f64::from(th - 1)) / h;
        let wave = 18.0 * v + 1.7 * (9.0 * v).sin();
        let base = 0.20 + 0.12 * (v * PI).sin();
        for x in 0..tw {
            let u = f64::from(x) / f64::from(tw - 1);
            let t = base + 0.25 * u + 0.13 * (wave + 4.0 * u + 0.5 * (8.0 * u).sin()).sin();
            put(&mut tex, x, y, mix(lo, hi, t));
        }
    }
    tex
}

fn surface(c: &mut Canvas<'_>) {
    let h = c.h;
    let mut edge = Shape::default();
    edge.move_to(limb(HORIZON), HORIZON);
    let mut y = HORIZON + 8.0;
    while y < h {
        edge.line_to(limb(y), y);
        y += 8.0;
    }
    edge.line_to(limb(h), h);
    let mut ground = Shape::default();
    ground.move_to(0.0, HORIZON);
    for p in &edge.subs[0].pts {
        ground.line_to(p.x, p.y);
    }
    ground.line_to(0.0, h);
    ground.close();
    let tex = texture(h);
    c.clip(&ground, 1.0, |l| approx_bilinear(&mut l.img, &tex));
    for (dx, width, col) in [
        (-79.0, 1.5, 0x544287),
        (-28.0, 1.5, 0x584691),
        (7.0, 2.0, 0x7162AD),
    ] {
        c.stroke_butt(&xf(&edge, mv(dx, 0.0)), width, hex(col));
    }
    c.stroke_butt(&edge, 9.0, rgba(0xA494E8, 0.16));
    c.stroke_butt(&edge, 4.0, hex(0xB5A8ED));
}

#[derive(Clone, Copy)]
pub struct PageNo {
    pub number: usize,
    pub pages: usize,
}

pub struct PageAssets {
    bg: sync::Arc<Backdrop>,
    photo: Option<PreparedPhoto>,
    name: String,
    period: String,
    updated: String,
}

impl PageAssets {
    pub fn new(c: &Canvas<'_>, bg: sync::Arc<Backdrop>, v: View<'_>) -> Self {
        Self {
            bg,
            photo: header_photo(c, &v),
            name: v.name,
            period: v.period,
            updated: v.updated,
        }
    }
}

pub fn paint_page(c: &mut Canvas<'_>, assets: &PageAssets, page: (&Page, PageNo)) {
    let (page, no) = page;
    assets.bg.paint(&mut c.img);
    header(c, assets);
    for (i, g) in page.groups.iter().enumerate() {
        if g.total > 1 {
            wash(c, g);
        }
        if i > 0 {
            c.fill(
                &rect(TITLE_X, g.y - 1.0, RIGHT - TITLE_X, 2.0),
                hex(0x8E7DAD),
            );
            c.fill(&rect(TITLE_X, g.y - 1.5, 25.0, 3.0), hex(0xBEAED2));
        }
        let cy = date_disc(c, g);
        if g.rows.is_empty() {
            c.fill(
                &Rect::new(TITLE_X, cy - 2.0, 30.0, 4.0).rrect(2.0),
                hex(0xB3A4C9),
            );
        }
        for (j, r) in g.rows.iter().enumerate() {
            if j > 0 {
                let prev = &g.rows[j - 1];
                let y = (prev.y + prev.h + r.y) / 2.0;
                c.fill(&rect(TITLE_X, y - 0.5, RIGHT - TITLE_X, 1.0), hex(0x5C4D79));
            }
            entry(c, r);
        }
    }
    footer(c, &assets.updated, no);
}

const CX: f64 = 872.0;
const CY: f64 = 114.0;
const R: f64 = 92.0;

fn ring(c: &mut Canvas<'_>, axes: (f64, f64), span: (f64, f64), pen: (f64, Rgba)) {
    let mut s = Shape::default();
    s.arc(Arc {
        cx: 0.0,
        cy: 0.0,
        rx: axes.0,
        ry: axes.1,
        a0: span.0,
        a1: span.1,
    });
    c.stroke(&xf(&s, place(CX, CY + 6.0, 1.0, -0.30)), pen.0, pen.1);
}

fn header_photo(c: &Canvas<'_>, v: &View<'_>) -> Option<PreparedPhoto> {
    let photo = v.photo?;
    let b = photo.image().rect;
    let k = 2.0 * R / f64::from(b.dx().max(b.dy()));
    let (w, h) = (f64::from(b.dx()) * k, f64::from(b.dy()) * k);
    c.prepare_photo(
        photo,
        &circle(CX, CY, R),
        (Rect::new(CX - w / 2.0, CY - h / 2.0, w, h), 0.0),
    )
}

fn header(c: &mut Canvas<'_>, v: &PageAssets) {
    const NAME_W: f64 = 636.0;
    let t =
        c.f.fit_size(txt(88.0, Face::XBold), &v.name, (NAME_W, 40.0));
    let shown = c.f.clamp(t, &v.name, NAME_W);
    c.text_mid(left(t, &shown, 59.0, 86.0), WHITE);
    let t =
        c.f.fit_size(txt(48.0, Face::Bold), &v.period, (NAME_W, 32.0));
    c.text_mid(left(t, &v.period, 64.0, 173.0), GOLD);
    ring(c, (177.0, 64.0), (0.0, 2.0 * PI), (2.0, hex(0x7669A9)));
    ring(c, (170.0, 58.0), (0.0, 2.0 * PI), (3.0, hex(0xB8AFF0)));
    c.fill(&circle(CX, CY, R + 5.0), hex(0xE3DBFA));
    c.medallion(
        None,
        Medallion {
            cx: CX,
            cy: CY,
            r: R,
            angle: 0.0,
            tint: Tint {
                v: 0xC3C7FB,
                alpha: 0.0,
            },
        },
    );
    if let Some(photo) = &v.photo {
        c.draw_prepared_photo(photo);
    }
    ring(c, (170.0, 58.0), (0.045 * PI, 0.94 * PI), (6.0, GOLD));
    c.fill(&sparkle(716.0, 50.0, 13.0), hex(0xF6E699));
    c.fill(&sparkle(1019.0, 167.0, 16.0), hex(0xE1D9FA));
    c.fill(&sparkle(997.0, 194.0, 6.0), hex(0x968ACA));
    c.fill(&rect(57.0, HORIZON - 1.0, 963.0, 2.0), hex(0x786B9B));
    let mut ends = sparkle(57.0, HORIZON, 7.0);
    ends.add(sparkle(1020.0, HORIZON, 7.0));
    c.fill(&ends, hex(0xCDC0EB));
}

fn wash(c: &mut Canvas<'_>, g: &Group) {
    let (start, end) = (g.y + 3.0, g.y + g.h - 3.0);
    let right_edge = c.img.rect.x1;
    for y in ceil(start * c.s)..trunc(end * c.s) {
        let yy = f64::from(y) / c.s;
        let fade = ((yy - start) / 16.0).min((end - yy) / 16.0).min(1.0);
        let a = round(22.0 * fade * (1.0 - 0.48 * (yy - start) / (end - start)));
        let x = round((limb(yy) + 7.0) * c.s);
        let tint = rgba(0xB4A8F1, f64::from(a) / 255.0);
        c.img
            .fill_over(IRect::new(x, y, right_edge, y + 1), tint.wide());
    }
}

fn date_disc(c: &mut Canvas<'_>, g: &Group) -> f64 {
    let split = g
        .rows
        .last()
        .is_some_and(|last| g.start != 0 || last.ordinal + 1 != g.total);
    let below = if split {
        134.0
    } else if g.total >= 3 {
        98.0
    } else {
        55.0
    };
    let cy = g.rows.first().map_or(g.y + g.h / 2.0, |r| r.y + 27.0);
    let cy = cy.min(g.y + g.h - below).max(g.y + 53.0);
    let cx = limb(cy);
    c.fill(
        &rect(cx + 50.0, cy - 1.0, TITLE_X - 12.0 - cx - 50.0, 2.0),
        hex(0x9C8CBB),
    );
    c.fill(&sparkle(TITLE_X - 12.0, cy, 4.0), hex(0xC1ACD5));
    c.fill(&circle(cx, cy, 53.0), hex(0x9485BA));
    c.fill(&circle(cx, cy, 51.0), hex(0x302656));
    let wd = weekday(g.date);
    c.fill(
        &circle(cx, cy, 48.0),
        if wd == 6 || wd == 0 {
            GOLD
        } else {
            hex(0xE5DCF7)
        },
    );
    let day = format!("{:02}", g.date.day());
    c.text_mid(center(txt(44.0, Face::XBold), &day, cx, cy - 13.0), INK);
    c.text_mid(
        center(txt(34.0, Face::Bold), DOW_KO[wd], cx, cy + 22.0),
        INK,
    );
    if g.total >= 3 || split {
        count(c, g, (cx, cy + 76.0), split);
    }
    cy
}

fn count(c: &mut Canvas<'_>, g: &Group, at: (f64, f64), split: bool) {
    let (cx, cy) = at;
    let t = txt(32.0, Face::Bold);
    let unit = if g.mixed { "건" } else { "회" };
    let mut total = format!("{}{unit}", g.total);
    let mut span = String::new();
    let mut h = 40.0;
    if split {
        total.push_str(" 중");
        span = (g.start + 1).to_string();
        let last = g.rows.last().map_or(g.start, |r| r.ordinal);
        if last != g.start {
            span = format!("{span}–{}", last + 1);
        }
        span.push_str("번째");
        h += 36.0;
    }
    let half = c.f.width(t, &total).max(c.f.width(t, &span)) / 2.0 + 12.0;
    let cx = cx.max(half + 6.0).min(TITLE_X - 8.0 - half);
    c.fill(
        &Rect::new(cx - half, cy - 20.0, 2.0 * half, h).rrect(18.0),
        hex(0x74628F),
    );
    c.fill(
        &Rect::new(cx - half + 2.0, cy - 18.0, 2.0 * half - 4.0, h - 4.0).rrect(16.0),
        hex(0x332953),
    );
    c.text_mid(center(t, &total, cx, cy), hex(0xE8DFFA));
    if !span.is_empty() {
        c.text_mid(center(t, &span, cx, cy + 36.0), hex(0xE8DFFA));
    }
}

fn entry(c: &mut Canvas<'_>, r: &Row) {
    let mid = r.y + 27.0;
    let ink = if r.status == Status::Off || r.status == Status::Cancelled {
        LILAC
    } else {
        WHITE
    };
    for (j, text) in r.title.iter().enumerate() {
        let y = mid + TITLE_LH * float(j);
        if r.marked {
            let band = mark_band(
                TITLE_X,
                y + c.f.mid(TITLE_TEXT),
                c.f.width(TITLE_TEXT, text),
                TITLE_TEXT,
            );
            c.fill(&band, mark_ink());
        }
        if r.status == Status::Cancelled {
            text_struck(c, left(TITLE_TEXT, text, TITLE_X, y), ink);
        } else {
            c.text_mid(left(TITLE_TEXT, text, TITLE_X, y), ink);
        }
    }
    let top = r.y + float(r.title.len()) * TITLE_LH + 24.0;
    for (j, text) in r.detail.iter().enumerate() {
        c.text_mid(
            left(DETAIL_TEXT, text, TITLE_X, top + DETAIL_LH * float(j)),
            LILAC,
        );
    }
    clock(c, (&r.label, r.kind), mid);
}

const DIGIT_OFFSETS: [f64; 5] = [16.0, 50.0, 75.0, 100.0, 134.0];

fn clock(c: &mut Canvas<'_>, what: (&str, TimeKind), mid: f64) {
    let (label, kind) = what;
    if kind == TimeKind::None || label.is_empty() {
        return;
    }
    let ink = if kind == TimeKind::Cancelled {
        LILAC
    } else {
        GOLD
    };
    let width = if label.len() == 5 && label.as_bytes()[2] == b':' {
        let base = mid + c.f.mid(CLOCK_TEXT);
        let mut digits = Shape::default();
        for (i, offset) in DIGIT_OFFSETS.iter().enumerate() {
            let ch = label.get(i..=i).unwrap_or_default();
            digits.add(c.text_shape(center(CLOCK_TEXT, ch, RIGHT - 151.0 + offset, base)));
        }
        c.fill(&digits, ink);
        151.0
    } else {
        let w = c.f.width(CLOCK_TEXT, label);
        c.text_mid(left(CLOCK_TEXT, label, RIGHT - w, mid), ink);
        w
    };
    let x = RIGHT - width;
    match kind {
        TimeKind::Cancelled => strike(
            c,
            Span {
                x,
                cy: mid,
                w: width,
            },
            CLOCK_TEXT,
            ink,
        ),
        TimeKind::Unsure => c.stroke_butt(
            &dash(&line(&[x, mid + 24.0, RIGHT, mid + 24.0]), 6.0, 5.0),
            1.8,
            hex(0xCEBC80),
        ),
        TimeKind::None | TimeKind::Plain | TimeKind::Changed => {}
    }
}

fn footer(c: &mut Canvas<'_>, updated: &str, no: PageNo) {
    let y = BOTTOM + 6.0;
    c.fill(
        &rect(TITLE_X, y - 1.0, RIGHT - 18.0 - TITLE_X, 2.0),
        hex(0x716294),
    );
    c.fill(&sparkle(RIGHT, y, 7.0), hex(0xD2C3E7));
    let mut right_x = RIGHT;
    if no.pages > 1 {
        let counter = format!("{} / {}쪽", no.number, no.pages);
        let t = txt(31.0, Face::Bold);
        right_x -= c.f.width(t, &counter) + 24.0;
        c.text_mid(right(t, &counter, RIGHT, c.h - 24.0), WHITE);
    }
    let t = c.f.fit_size(
        DETAIL_TEXT.scaled(29.0 / 36.0),
        updated,
        (right_x - TITLE_X, 18.0),
    );
    c.text_mid(left(t, updated, TITLE_X, c.h - 24.0), LILAC);
}
