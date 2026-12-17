use super::{
    HASHTAG, OffInks, RowCtx, SlotPalette, StickerLayer, TagMode, TimeMode, cap_left_rounded,
    draw_off_inline, draw_photo_clipped, draw_slot_list, draw_sticker_name, empty_dash, fit_name,
    std_row_style,
};
use crate::draw::canvas::{Canvas, Linear, drop, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Rect, Shape, circle, deg, line, poly, pt, rect};
use crate::draw::text::{Face, center, left, right, tracked, txt};
use crate::schedulecard::layout::{K_MAX, RowStyle};
use crate::schedulecard::prepare::{DOW_EN, DOW_KO, Day, View, weekday};
use crate::schedulecard::smartrows::{Spec, fit_rows};
use crate::schedulecard::theme::Background;

const CORAL: Rgba = hex(0xFF5484);
const ORANGE: Rgba = hex(0xF58A1F);
const SUN: Rgba = hex(0xFFD84D);
const SKY: Rgba = hex(0x28B4E5);
const ESPRESSO: Rgba = hex(0x3D2622);
const SUB: Rgba = hex(0x826159);
const WHITE: Rgba = hex(0xFFFFFF);
const ROW: RowStyle = std_row_style(Face::Bold, Face::Bold);

fn slot_pal() -> SlotPalette {
    SlotPalette {
        ink: ESPRESSO,
        sub: SUB,
        muted: hex(0xB29890),
        time_fg: hex(0xC95C00),
        unsure_fg: hex(0x0E84B5),
        unsure_line: SKY,
        changed_bg: CORAL,
        changed_fg: hex(0xD92B60),
        time_mode: TimeMode::TypoOnly,
        tag_mode: TagMode::BoldText {
            fg: hex(0xCC3366),
            dot: hex(0xEFA0BA),
        },
        mark: rgba(0xFFD84D, 0.72),
        sep: hex(0xF0DEC8),
        sep_solid: false,
        cap_h_base: 32.0,
    }
}

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    let board = Rect::new(42.0, 286.0, c.w - 84.0, 1072.0);
    bg.paint(c, |c| backdrop(c, board));
    header(c, v);
    rows(c, board, v);
    footer(c, &v.updated);
}

fn backdrop(c: &mut Canvas<'_>, board: Rect) {
    let (w, h) = (c.w, c.h);
    let stops = [stop(0.0, hex(0xFFF6DC)), stop(1.0, hex(0xFFECF1))];
    c.fill_linear(
        &rect(0.0, 0.0, w, h),
        &Linear {
            from: pt(0.0, 0.0),
            to: pt(0.0, h),
            stops: &stops,
        },
    );
    sunbeams(c);
    top_studio_bar(c, w);
    sun_crown(c);
    let panel = board.rrect(20.0);
    c.shadow(&panel, drop(0.0, 6.0, 12.0, rgba(0xD9A994, 0.30)));
    c.fill(&panel, WHITE);
    c.stroke(&panel, 1.8, hex(0xEED5BF));
    c.fill(&rect(0.0, 1386.0, w, 54.0), ESPRESSO);
}

fn sunbeams(c: &mut Canvas<'_>) {
    let mut beams = Shape::default();
    for k in 0..12u8 {
        let a0 = deg(f64::from(k) * 30.0 - 7.5);
        let a1 = deg(f64::from(k) * 30.0 + 7.5);
        let r = 540.0;
        beams.add(poly(&[
            916.0,
            168.0,
            916.0 + r * a0.cos(),
            168.0 + r * a0.sin(),
            916.0 + r * a1.cos(),
            168.0 + r * a1.sin(),
        ]));
    }
    c.fill(&beams, rgba(0xFFFFFF, 0.34));
}

fn top_studio_bar(c: &mut Canvas<'_>, w: f64) {
    c.fill(&rect(0.0, 0.0, w, 46.0), CORAL);
    c.fill(&rect(0.0, 46.0, w, 5.0), SUN);
    c.fill(&circle(54.0, 23.0, 6.0), SUN);
}

fn sun_crown(c: &mut Canvas<'_>) {
    for k in 0..16u8 {
        let a = deg(f64::from(k) * 22.5);
        let al = deg(f64::from(k) * 22.5 - 5.5);
        let ar = deg(f64::from(k) * 22.5 + 5.5);
        let r_out = if k % 2 == 0 { 109.0 } else { 103.0 };
        let col = if k % 2 == 0 { SUN } else { ORANGE };
        c.fill(
            &poly(&[
                916.0 + 94.0 * al.cos(),
                168.0 + 94.0 * al.sin(),
                916.0 + r_out * a.cos(),
                168.0 + r_out * a.sin(),
                916.0 + 94.0 * ar.cos(),
                168.0 + 94.0 * ar.sin(),
            ]),
            col,
        );
    }
    c.fill(&circle(916.0, 168.0, 93.0), WHITE);
    c.fill(&circle(916.0, 168.0, 87.0), CORAL);
}

fn header(c: &mut Canvas<'_>, v: &View<'_>) {
    c.text_mid(
        left(
            txt(17.5, Face::XBold),
            "朝こよ!  주간 방송 편성표",
            72.0,
            23.0,
        ),
        WHITE,
    );
    let (name_t, shown) = fit_name(c, tracked(84.0, Face::Fat, 1.2), &v.name, 720.0);
    draw_sticker_name(
        c,
        left(name_t, &shown, 44.0, 134.0),
        CORAL,
        &[
            StickerLayer {
                col: hex(0xFFC97A),
                stroke: 14.0,
                offset: pt(3.0, 5.0),
            },
            StickerLayer {
                col: WHITE,
                stroke: 13.0,
                offset: pt(0.0, 0.0),
            },
        ],
    );
    chyron(c, &v.period);
    anchor_portrait(c, v);
}

fn anchor_portrait(c: &mut Canvas<'_>, v: &View<'_>) {
    let av = circle(916.0, 168.0, 82.0);
    draw_photo_clipped(
        c,
        v.photo,
        &av,
        (Rect::new(834.0, 86.0, 164.0, 164.0), hex(0xFFE0EC)),
    );
}

fn chyron(c: &mut Canvas<'_>, period: &str) {
    let bar = Rect::new(44.0, 210.0, 696.0, 46.0);
    c.fill(&bar.rrect(12.0), SKY);
    let left_wing = cap_left_rounded(Rect::new(bar.x, bar.y, 242.0, bar.h), 12.0, 14.0);
    c.fill(&left_wing, SUN);
    c.text_mid(
        center(tracked(24.5, Face::XBold, 0.8), period, 158.0, 233.0),
        ESPRESSO,
    );
    c.text_mid(center(txt(20.5, Face::XBold), HASHTAG, 512.0, 233.0), WHITE);
}

fn rows(c: &mut Canvas<'_>, board: Rect, v: &View<'_>) {
    let pad_v = 12.0;
    let stub_w = 134.0;
    let time_x = board.x + stub_w + 26.0;
    let right_x = board.right() - 26.0;
    let pal = slot_pal();
    let spec = Spec {
        st: &ROW,
        inner_w: right_x - time_x,
        avail: board.h - pad_v * 2.0,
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
    let mut ry = board.y + pad_v;
    for (i, cell) in fit.cells.iter().enumerate() {
        let wd = weekday(cell.d.date);
        if wd == 2 {
            c.fill(
                &Rect::new(board.x + 10.0, ry + 3.0, board.w - 20.0, cell.h - 6.0).rrect(12.0),
                hex(0xFFF8E0),
            );
        } else if cell.d.off() {
            c.fill(
                &Rect::new(board.x + 10.0, ry + 3.0, board.w - 20.0, cell.h - 6.0).rrect(12.0),
                hex(0xFFF5F3),
            );
        }
        if i > 0 {
            c.stroke(
                &line(&[board.x + 22.0, ry, board.right() - 22.0, ry]),
                1.3,
                hex(0xF0DFCE),
            );
        }
        day_row(c, (board.x, stub_w, &pal), cell, (ctx, ry));
        ry += cell.h;
    }
}

fn day_row(
    c: &mut Canvas<'_>,
    stub: (f64, f64, &SlotPalette),
    cell: &crate::schedulecard::smartrows::Cell,
    at: (RowCtx, f64),
) {
    let ((bx, stub_w, pal), (ctx, ry)) = (stub, at);
    let cy = ry + cell.h / 2.0;
    day_stub(c, Rect::new(bx, ry, stub_w, cell.h), &cell.d);
    if cell.d.slots.is_empty() {
        empty_dash(c, ctx.time_x, cy, hex(0xE8C9B5));
    } else if cell.d.off() {
        off_row(c, &cell.d, (ctx, cy), pal.mark);
    } else {
        draw_slot_list(
            c,
            cell,
            ctx,
            (pal, &ROW, ry + (cell.h - cell.content) / 2.0),
        );
    }
}

fn day_stub(c: &mut Canvas<'_>, b: Rect, d: &Day) {
    let wd = weekday(d.date);
    let (bar_c, num_c, dow_c) = match wd {
        2 => (ORANGE, hex(0xD45A00), hex(0xB84E00)),
        6 => (SKY, hex(0x0E84B3), hex(0x1897C7)),
        0 => (CORAL, hex(0xD93467), hex(0xE65380)),
        _ => (hex(0xF2C288), ESPRESSO, SUB),
    };
    let dk = (b.h / 76.0).min(1.0);
    let bpad = (14.0 * dk).max(4.0);
    c.fill(
        &Rect::new(b.x + 18.0, b.y + bpad, 5.5, (b.h - 2.0 * bpad).max(12.0)).rrect(2.75),
        bar_c,
    );
    let cx = b.x + 76.0;
    let cy = b.cy();
    let day = format!("{:02}", d.date.day());
    let dow = format!("{} · {}", DOW_EN[wd], DOW_KO[wd]);
    c.text_mid(
        center(txt(38.0 * dk, Face::Sign), &day, cx, cy - 11.0 * dk),
        num_c,
    );
    c.text_mid(
        center(txt(14.0 * dk, Face::XBold), &dow, cx, cy + 20.0 * dk),
        dow_c,
    );
    let pad = (16.0 * dk).max(4.0);
    c.stroke(
        &line(&[b.right(), b.y + pad, b.right(), b.bottom() - pad]),
        1.2,
        hex(0xF0DFCE),
    );
}

fn off_row(c: &mut Canvas<'_>, d: &Day, at: (RowCtx, f64), mark: Rgba) {
    let (ctx, cy) = at;
    let sx = ctx.time_x + 11.0;
    for k in 0..8u8 {
        let a = deg(f64::from(k) * 45.0);
        c.stroke(
            &line(&[
                sx + 8.5 * a.cos(),
                cy + 8.5 * a.sin(),
                sx + 12.2 * a.cos(),
                cy + 12.2 * a.sin(),
            ]),
            2.0,
            ORANGE,
        );
    }
    c.fill(&circle(sx, cy, 6.2), SUN);
    c.stroke(&circle(sx, cy, 6.2), 1.6, ORANGE);
    let max_w = (ctx.right - ctx.time_x - 42.0).max(120.0);
    let off_inks = OffInks {
        main: CORAL,
        sub: SUB,
        mark,
    };
    draw_off_inline(
        c,
        &d.slots[0],
        (pt(ctx.time_x + 34.0, cy), max_w),
        (ROW.main.scaled(ctx.k), ROW.sub.scaled(ctx.k), off_inks),
    );
}

fn footer(c: &mut Canvas<'_>, updated: &str) {
    c.text_mid(
        left(
            tracked(16.5, Face::XBold, 1.2),
            "HAKUI KOYORI",
            46.0,
            1413.0,
        ),
        hex(0xFFE8D6),
    );
    c.text_mid(
        right(tracked(17.5, Face::Bold, 0.2), updated, 1034.0, 1413.0),
        hex(0xFFD8B8),
    );
}
