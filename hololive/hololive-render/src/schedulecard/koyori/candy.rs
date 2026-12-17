use super::{
    HASHTAG, KokoroInks, OffInks, RowCtx, SlotPalette, StickerLayer, TagMode, TimeMode,
    benzene_ring, draw_off_inline, draw_slot_list, draw_sticker_name, empty_dash, fit_name,
    isw_round_flask, isw_test_tube, kokoro, std_row_style, wave_top,
};
use crate::draw::canvas::{Canvas, drop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Rect, Shape, circle, dash, deg, line, poly, pt, rect};
use crate::draw::text::{Face, center, left, right, tracked, txt};
use crate::schedulecard::layout::{K_MAX, RowStyle};
use crate::schedulecard::prepare::{DOW_EN, DOW_KO, Day, View, weekday};
use crate::schedulecard::shapes::{pose, sparkle};
use crate::schedulecard::smartrows::{Spec, fit_rows};
use crate::schedulecard::theme::Background;

const PINK: Rgba = hex(0xFE5586);
const CYAN: Rgba = hex(0x16BEC9);
const COCOA: Rgba = hex(0x533B3D);
const SUB: Rgba = hex(0x8A6D73);
const WHITE: Rgba = hex(0xFFFFFF);
const ROW: RowStyle = std_row_style(Face::Bold, Face::Bold);

fn slot_pal() -> SlotPalette {
    SlotPalette {
        ink: COCOA,
        sub: SUB,
        muted: hex(0xB39BA2),
        time_fg: hex(0xDE386F),
        unsure_fg: hex(0x0E94A0),
        unsure_line: CYAN,
        changed_bg: hex(0xFFD93D),
        changed_fg: hex(0xD92762),
        time_mode: TimeMode::TypoOnly,
        tag_mode: TagMode::BoldText {
            fg: hex(0x0D8B94),
            dot: hex(0x88D6DC),
        },
        mark: rgba(0xFFE052, 0.62),
        sep: hex(0xF2DCE6),
        sep_solid: false,
        cap_h_base: 32.0,
    }
}

const EQ_HEIGHTS: [f64; 24] = [
    12.0, 24.0, 34.0, 15.0, 28.0, 12.0, 32.0, 18.0, 14.0, 26.0, 36.0, 20.0, 12.0, 30.0, 17.0, 10.0,
    24.0, 34.0, 19.0, 13.0, 28.0, 15.0, 31.0, 21.0,
];

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    let sheet = Rect::new(38.0, 278.0, c.w - 76.0, 1068.0);
    bg.paint(c, |c| backdrop(c, sheet));
    header(c, v);
    rows(c, sheet, v);
    footer(c, &v.updated);
}

fn backdrop(c: &mut Canvas<'_>, sheet: Rect) {
    let (w, h) = (c.w, c.h);
    c.fill(&rect(0.0, 0.0, w, h), hex(0xFFF5F9));
    c.fill(&wave_top((0.0, w, 0.0), 26.0, 12.0, 13), PINK);
    lab_accents(c);
    equalizer(c, w, h);
    let card = sheet.rrect(32.0);
    c.shadow(&card, drop(0.0, 8.0, 14.0, rgba(0xE89BB8, 0.34)));
    c.fill(&card, WHITE);
}

fn lab_accents(c: &mut Canvas<'_>) {
    benzene_ring(
        c,
        pose(838.0, 108.0, 22.0, deg(-12.0)),
        rgba(0x16BEC9, 0.45),
        2.4,
    );
    isw_test_tube(c, pose(904.0, 178.0, 1.15, deg(-12.0)), CYAN, hex(0x7B6D78));
    isw_round_flask(c, pose(980.0, 188.0, 1.12, deg(10.0)), PINK, hex(0x7B6D78));
    c.fill(&sparkle(818.0, 206.0, 10.0), hex(0xFFD65A));
    c.fill(&sparkle(954.0, 88.0, 9.0), hex(0xFFA4C6));
    c.fill(&sparkle(278.0, 76.0, 9.0), CYAN);
}

fn equalizer(c: &mut Canvas<'_>, w: f64, h: f64) {
    let mut bars = Shape::default();
    let mut bx = 8.0;
    let mut idx = 0usize;
    while bx < w - 8.0 {
        let bh = EQ_HEIGHTS[idx % EQ_HEIGHTS.len()];
        bars.add(Rect::new(bx, h - bh, 9.0, bh).rrect(2.5));
        bx += 14.0;
        idx += 1;
    }
    c.fill(&bars, PINK);
}

fn header(c: &mut Canvas<'_>, v: &View<'_>) {
    avatar(c, v);
    let (name_t, shown) = fit_name(c, tracked(80.0, Face::Fat, 1.5), &v.name, 480.0);
    draw_sticker_name(
        c,
        left(name_t, &shown, 294.0, 136.0),
        PINK,
        &[
            StickerLayer {
                col: hex(0xF5B3CC),
                stroke: 16.0,
                offset: pt(0.0, 6.0),
            },
            StickerLayer {
                col: WHITE,
                stroke: 14.0,
                offset: pt(0.0, 0.0),
            },
        ],
    );
    let per_t = tracked(31.0, Face::Sign, 1.2);
    let pw = c.f.width(per_t, &v.period);
    c.fill(
        &Rect::new(294.0, 224.0, pw + 12.0, 14.0).rrect(4.0),
        rgba(0xFFE052, 0.85),
    );
    c.text_mid(left(per_t, &v.period, 298.0, 220.0), COCOA);
    c.fill(&circle(298.0 + pw + 24.0, 220.0, 3.5), PINK);
    c.text_mid(
        left(txt(21.0, Face::Bold), HASHTAG, 298.0 + pw + 40.0, 220.0),
        SUB,
    );
}

fn avatar(c: &mut Canvas<'_>, v: &View<'_>) {
    c.fill(
        &poly(&[94.0, 94.0, 104.0, 50.0, 140.0, 76.0]),
        hex(0xFF9AC0),
    );
    c.fill(&poly(&[102.0, 90.0, 109.0, 62.0, 132.0, 79.0]), PINK);
    c.fill(
        &poly(&[234.0, 94.0, 224.0, 50.0, 188.0, 76.0]),
        hex(0xFF9AC0),
    );
    c.fill(&poly(&[226.0, 90.0, 219.0, 62.0, 196.0, 79.0]), PINK);
    c.fill(&circle(168.0, 164.0, 97.0), hex(0xF6C5D7));
    c.fill(&circle(164.0, 158.0, 97.0), PINK);
    c.fill(&circle(164.0, 158.0, 91.0), WHITE);
    let clip = circle(164.0, 158.0, 88.0);
    if let Some(src) = v.photo {
        c.photo(src, &clip, (Rect::new(76.0, 70.0, 176.0, 176.0), 0.0));
    } else {
        c.fill(&clip, hex(0xFFDCE9));
        let inks = KokoroInks {
            line: hex(0xD9658B),
            body: WHITE,
            ear: hex(0xFF9AC0),
            eye: hex(0x9E87EE),
            blush: rgba(0xFE5586, 0.40),
        };
        kokoro(c, pose(164.0, 166.0, 1.55, 0.0), inks);
    }
}

fn rows(c: &mut Canvas<'_>, sheet: Rect, v: &View<'_>) {
    let pad_v = 18.0;
    let time_x = sheet.x + 162.0;
    let right_x = sheet.right() - 30.0;
    let pal = slot_pal();
    let spec = Spec {
        st: &ROW,
        inner_w: right_x - time_x,
        avail: sheet.h - pad_v * 2.0,
        gap: 0.0,
        min_row: 76.0,
        pad: 12.0,
        cap_h_base: pal.cap_h_base,
    };
    let fit = fit_rows(c.f, &v.days, &spec, K_MAX);
    let ctx = RowCtx {
        k: fit.k,
        time_x,
        right: right_x,
    };
    let mut ry = sheet.y + pad_v;
    for (i, cell) in fit.cells.iter().enumerate() {
        if cell.d.off() {
            c.fill(
                &Rect::new(sheet.x + 20.0, ry + 4.0, sheet.w - 40.0, cell.h - 8.0).rrect(16.0),
                hex(0xFFF6F9),
            );
        }
        if i > 0 {
            c.stroke_butt(
                &dash(
                    &line(&[sheet.x + 28.0, ry, sheet.right() - 28.0, ry]),
                    7.0,
                    7.0,
                ),
                1.8,
                hex(0xECCAD9),
            );
        }
        day_row(c, (sheet.x, &pal), cell, (ctx, ry));
        ry += cell.h;
    }
}

fn day_row(
    c: &mut Canvas<'_>,
    sheet: (f64, &SlotPalette),
    cell: &crate::schedulecard::smartrows::Cell,
    at: (RowCtx, f64),
) {
    let ((sx, pal), (ctx, ry)) = (sheet, at);
    let cy = ry + cell.h / 2.0;
    day_stub(c, sx, &cell.d, (ry, cell.h, cy));
    if cell.d.slots.is_empty() {
        empty_dash(c, ctx.time_x, cy, hex(0xE8C6D5));
    } else if cell.d.off() {
        off_row(c, &cell.d, (ctx, cy), pal.mark);
    } else {
        let sy = ry + (cell.h - cell.content) / 2.0;
        draw_slot_list(c, cell, ctx, (pal, &ROW, sy));
    }
}

fn day_stub(c: &mut Canvas<'_>, sx: f64, d: &Day, at: (f64, f64, f64)) {
    let (ry, rh, cy) = at;
    let wd = weekday(d.date);
    let (num_c, dow_c, pin_c) = match wd {
        6 => (CYAN, CYAN, CYAN),
        0 => (PINK, PINK, PINK),
        _ => (COCOA, SUB, hex(0xFFA4C6)),
    };
    let dk = (rh / 76.0).min(1.0);
    c.fill(&circle(sx + 36.0, cy, 4.2 * dk), pin_c);
    let cx = sx + 88.0;
    let day_num = format!("{:02}", d.date.day());
    let dow = format!("{} · {}", DOW_EN[wd], DOW_KO[wd]);
    c.text_mid(
        center(txt(40.0 * dk, Face::Round), &day_num, cx, cy - 11.0 * dk),
        num_c,
    );
    c.text_mid(
        center(
            tracked(13.5 * dk, Face::XBold, 0.8 * dk),
            &dow,
            cx,
            cy + 20.0 * dk,
        ),
        dow_c,
    );
    let pad = (16.0 * dk).max(4.0);
    c.stroke(
        &line(&[sx + 140.0, ry + pad, sx + 140.0, ry + rh - pad]),
        1.2,
        hex(0xF2DCE6),
    );
}

fn off_row(c: &mut Canvas<'_>, d: &Day, at: (RowCtx, f64), mark: Rgba) {
    let (ctx, cy) = at;
    let inks = KokoroInks {
        line: hex(0x6B4E57),
        body: hex(0xFFFDFD),
        ear: hex(0xFFA3C7),
        eye: hex(0x8F7AE8),
        blush: rgba(0xFE5586, 0.45),
    };
    kokoro(c, pose(ctx.time_x + 22.0, cy + 1.0, 0.48, 0.0), inks);
    let max_w = (ctx.right - ctx.time_x - 66.0).max(120.0);
    let off_inks = OffInks {
        main: PINK,
        sub: SUB,
        mark,
    };
    draw_off_inline(
        c,
        &d.slots[0],
        (pt(ctx.time_x + 54.0, cy), max_w),
        (ROW.main.scaled(ctx.k), ROW.sub.scaled(ctx.k), off_inks),
    );
}

fn footer(c: &mut Canvas<'_>, updated: &str) {
    c.text_mid(
        left(
            tracked(15.5, Face::XBold, 1.4),
            "HAKUI KOYORI",
            52.0,
            1374.0,
        ),
        SUB,
    );
    c.text_mid(
        right(tracked(17.5, Face::Bold, 0.2), updated, 1028.0, 1374.0),
        SUB,
    );
}
