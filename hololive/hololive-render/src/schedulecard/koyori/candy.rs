use super::{
    HASHTAG, KokoroInks, OffInks, RowCtx, SlotPalette, StickerLayer, benzene_double,
    draw_off_inline, draw_photo_clipped, draw_slot_list, draw_sticker_name, empty_dash, fit_name,
    isw_round_flask, isw_test_tube, kokoro, std_row_style, wave_top,
};
use crate::draw::canvas::{Canvas, drop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Rect, Shape, circle, dash, deg, line, poly, pt, rect};
use crate::draw::text::{Face, center, left, right, tracked, txt};
use crate::schedulecard::layout::{K_MAX, RowStyle};
use crate::schedulecard::prepare::{Day, View, weekday};
use crate::schedulecard::shapes::{pose, stripes};
use crate::schedulecard::smartrows::{Spec, fit_rows};
use crate::schedulecard::theme::Background;

const PINK: Rgba = hex(0xFE5586);
const SOFT_PINK: Rgba = hex(0xFFA4C6);
const CYAN: Rgba = hex(0x1FD3D9);
const LAV: Rgba = hex(0xA997FA);
const AMBER: Rgba = hex(0xFFA928);
const COCOA: Rgba = hex(0x533B3D);
const SUB: Rgba = hex(0x8A6D73);
const WHITE: Rgba = hex(0xFFFFFF);
const ROW: RowStyle = std_row_style(Face::Bold, Face::Bold);

fn slot_pal() -> SlotPalette {
    SlotPalette {
        ink: COCOA,
        sub: SUB,
        muted: hex(0xB39BA2),
        time_bg: hex(0xFFF0F5),
        time_fg: hex(0xE0386F),
        time_border: None,
        unsure_bg: hex(0xEDFCFD),
        unsure_fg: hex(0x1198A6),
        unsure_border: CYAN,
        changed_bg: hex(0xFFE052),
        changed_fg: COCOA,
        changed_border: None,
        cancelled_bg: hex(0xF5EFF2),
        tag_bg: hex(0xEDFBFB),
        tag_border: None,
        tag_fg: hex(0x0E959E),
        mark: rgba(0xFFE052, 0.62),
        sep: hex(0xF2DCE6),
        sep_solid: false,
        cap_rx: 16.5,
        cap_h_base: 33.0,
    }
}

const DAY_PILLS: [(Rgba, &str); 7] = [
    (hex(0xF87487), "Sun."),
    (hex(0xF9A8BC), "Mon."),
    (hex(0xFCB852), "Tue."),
    (hex(0x6ACCEF), "Wed."),
    (hex(0x73D69F), "Thu."),
    (hex(0xFAD148), "Fri."),
    (hex(0x929AE0), "Sat."),
];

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
    confetti(c);
    isw_test_tube(c, pose(908.0, 176.0, 1.15, deg(-12.0)), CYAN, hex(0x8A8594));
    isw_round_flask(c, pose(982.0, 186.0, 1.12, deg(10.0)), PINK, hex(0x8A8594));
    equalizer(c, w, h);
    let card = sheet.rrect(34.0);
    c.shadow(&card, drop(0.0, 8.0, 14.0, rgba(0xE89BB8, 0.36)));
    c.fill(&card, WHITE);
}

fn confetti(c: &mut Canvas<'_>) {
    let sc1 = circle(792.0, 94.0, 22.0);
    c.clip(&sc1, 1.0, |l| {
        stripes(
            l,
            Rect::new(766.0, 68.0, 52.0, 52.0),
            (4.0, 4.0, deg(42.0)),
            AMBER,
        );
    });
    let sc2 = circle(1022.0, 242.0, 19.0);
    c.clip(&sc2, 1.0, |l| {
        stripes(
            l,
            Rect::new(1000.0, 220.0, 44.0, 44.0),
            (4.0, 4.0, deg(-42.0)),
            hex(0xB5A6FA),
        );
    });
    dot_grids(c);
    squiggles_and_marks(c);
    benzene_double(
        c,
        pose(844.0, 96.0, 17.0, deg(-14.0)),
        rgba(0x1FD3D9, 0.72),
        2.5,
    );
}

fn dot_grids(c: &mut Canvas<'_>) {
    let mut cyan_dots = Shape::default();
    for r in 0..3u8 {
        for col in 0..4u8 {
            cyan_dots.add(circle(
                798.0 + f64::from(col) * 11.0,
                142.0 + f64::from(r) * 11.0,
                2.6,
            ));
        }
    }
    c.fill(&cyan_dots, rgba(0x1FD3D9, 0.72));
    let mut pink_dots = Shape::default();
    for r in 0..4u8 {
        for col in 0..(4 - r) {
            pink_dots.add(circle(
                994.0 + f64::from(col) * 10.0,
                64.0 + f64::from(r) * 10.0,
                2.5,
            ));
        }
    }
    c.fill(&pink_dots, SOFT_PINK);
}

fn squiggles_and_marks(c: &mut Canvas<'_>) {
    squiggle(c, (762.0, 216.0), 3, (4.2, PINK));
    squiggle(c, (832.0, 244.0), 2, (4.0, AMBER));
    c.stroke(&line(&[274.0, 78.0, 290.0, 78.0]), 4.5, CYAN);
    c.stroke(&line(&[282.0, 70.0, 282.0, 86.0]), 4.5, CYAN);
    c.stroke(&line(&[696.0, 68.0, 708.0, 80.0]), 4.5, LAV);
    c.stroke(&line(&[708.0, 68.0, 696.0, 80.0]), 4.5, LAV);
}

fn squiggle(c: &mut Canvas<'_>, start: (f64, f64), waves: usize, pen: (f64, Rgba)) {
    let (mut x, y) = start;
    let mut s = Shape::default();
    s.move_to(x, y);
    for i in 0..waves {
        let dy = if i % 2 == 0 { -8.0 } else { 8.0 };
        s.quad_to(pt(x + 8.0, y + dy), pt(x + 16.0, y));
        x += 16.0;
    }
    c.stroke(&s, pen.0, pen.1);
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
    let (name_t, shown) = fit_name(c, tracked(80.0, Face::Fat, 1.5), &v.name, 456.0);
    draw_sticker_name(
        c,
        left(name_t, &shown, 296.0, 136.0),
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
    let per_t = tracked(24.0, Face::XBold, 0.8);
    let pw = (c.f.width(per_t, &v.period) + 52.0).max(222.0);
    c.fill(
        &Rect::new(298.0, 202.0, pw, 44.0).rrect(22.0),
        hex(0xFFE052),
    );
    c.text_mid(center(per_t, &v.period, 298.0 + pw / 2.0, 224.0), COCOA);
    let hx = 298.0 + pw + 16.0;
    let tag_r = Rect::new(hx, 202.0, 194.0, 44.0).rrect(22.0);
    c.fill(&tag_r, WHITE);
    c.stroke(&tag_r, 3.0, LAV);
    c.text_mid(
        center(txt(19.5, Face::Bold), HASHTAG, hx + 97.0, 224.0),
        hex(0x6D55DE),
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
    draw_photo_clipped(
        c,
        v.photo,
        &clip,
        (Rect::new(76.0, 70.0, 176.0, 176.0), hex(0xFFD6E5)),
    );
}

fn rows(c: &mut Canvas<'_>, sheet: Rect, v: &View<'_>) {
    let pad_v = 18.0;
    let time_x = sheet.x + 210.0;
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
        if i > 0 {
            c.stroke_butt(
                &dash(
                    &line(&[sheet.x + 28.0, ry, sheet.right() - 28.0, ry]),
                    8.0,
                    8.0,
                ),
                2.2,
                hex(0xE8C6D5),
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
    day_stub(c, sx, &cell.d, cy);
    if cell.d.slots.is_empty() {
        empty_dash(c, ctx.time_x, cy, hex(0xE8C6D5));
    } else if cell.d.off() {
        off_row(c, &cell.d, (ctx, cy), pal.mark);
    } else {
        let sy = ry + (cell.h - cell.content) / 2.0;
        draw_slot_list(c, cell, ctx, (pal, &ROW, sy));
    }
}

fn day_stub(c: &mut Canvas<'_>, sx: f64, d: &Day, cy: f64) {
    let wd = weekday(d.date);
    let (p_col, p_lbl) = DAY_PILLS[wd];
    let num_c = match wd {
        6 => hex(0x17A2B8),
        0 => hex(0xF0467A),
        _ => COCOA,
    };
    let day_num = format!("{}", d.date.day());
    c.text_mid(center(txt(40.0, Face::Fat), &day_num, sx + 54.0, cy), num_c);
    c.fill(
        &Rect::new(sx + 94.0, cy - 20.0, 92.0, 40.0).rrect(14.0),
        p_col,
    );
    c.text_mid(center(txt(21.5, Face::XBold), p_lbl, sx + 140.0, cy), WHITE);
}

fn off_row(c: &mut Canvas<'_>, d: &Day, at: (RowCtx, f64), mark: Rgba) {
    let (ctx, cy) = at;
    let bar = Rect::new(ctx.time_x, cy - 22.0, ctx.right - ctx.time_x, 44.0).rrect(22.0);
    c.fill(&bar, hex(0xFFF4F8));
    let inks = KokoroInks {
        line: hex(0x6B4E57),
        body: hex(0xFFFDFD),
        ear: hex(0xFFA3C7),
        eye: hex(0x8F7AE8),
        blush: rgba(0xFE5586, 0.45),
    };
    kokoro(c, pose(ctx.time_x + 36.0, cy + 1.0, 0.50, 0.0), inks);
    let max_w = (ctx.right - ctx.time_x - 84.0).max(120.0);
    let off_inks = OffInks {
        main: PINK,
        sub: SUB,
        mark,
    };
    draw_off_inline(
        c,
        &d.slots[0],
        (pt(ctx.time_x + 68.0, cy), max_w),
        (ROW.main.scaled(ctx.k), ROW.sub.scaled(ctx.k), off_inks),
    );
}

fn footer(c: &mut Canvas<'_>, updated: &str) {
    c.text_mid(
        left(
            tracked(15.5, Face::XBold, 1.6),
            "HAKUI KOYORI  ·  KOYO CANDY POP",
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
