use std::f64::consts::PI;

use super::{
    HASHTAG, OffInks, RowCtx, SlotPalette, TagMode, TimeMode, draw_off_inline, draw_photo_clipped,
    draw_slot_list, empty_dash, fit_name, necktie_charm,
};
use crate::draw::canvas::{Canvas, Linear, Tint, drop, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Arc, Rect, Shape, dash, deg, line, poly, pt, rect};
use crate::draw::text::{Face, center, left, right, tracked, txt};
use crate::schedulecard::layout::{K_MAX, RowStyle};
use crate::schedulecard::prepare::{DOW_EN, DOW_KO, Day, View, weekday};
use crate::schedulecard::shapes::{crescent, pose};
use crate::schedulecard::smartrows::{Spec, fit_rows};
use crate::schedulecard::theme::Background;

const STAGE_BG_0: Rgba = hex(0x161024);
const STAGE_BG_1: Rgba = hex(0x0D0917);
const SHEET: Rgba = hex(0x1D162E);
const GOLD: Rgba = hex(0xE6C474);
const GOLD_DIM: Rgba = hex(0xAE8B47);
const IVORY: Rgba = hex(0xFAF5EE);
const SUB: Rgba = hex(0xBEB0CC);
const MUTED: Rgba = hex(0x7B6C8D);
const ROSE: Rgba = hex(0xFF5C8D);
const ROSE_SOFT: Rgba = hex(0xFF94B5);
const AQUA: Rgba = hex(0x70D8DC);
const ROW: RowStyle = RowStyle {
    main: txt(29.5, Face::XBold),
    sub: txt(18.8, Face::Bold),
    time: tracked(22.0, Face::XBold, 0.3),
    pill: tracked(21.0, Face::Sign, 0.4),
    cap_pad: 4.0,
    gutter: 16.0,
    min_slot: 38.0,
    slot_gap: 8.8,
};

const NOTCH_Y: f64 = 296.0;
const NOTCH_R: f64 = 16.0;

fn slot_pal() -> SlotPalette {
    SlotPalette {
        ink: IVORY,
        sub: SUB,
        muted: MUTED,
        time_fg: hex(0xF0D284),
        unsure_fg: AQUA,
        unsure_line: AQUA,
        changed_bg: ROSE,
        changed_fg: hex(0xFF75A0),
        time_mode: TimeMode::TypoOnly,
        tag_mode: TagMode::BoldText {
            fg: GOLD,
            dot: GOLD_DIM,
        },
        mark: rgba(0xE6C474, 0.28),
        sep: rgba(0xE6C474, 0.18),
        sep_solid: false,
        cap_h_base: 32.0,
    }
}

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    let sheet = Rect::new(40.0, 36.0, c.w - 80.0, c.h - 72.0);
    bg.paint(c, |c| backdrop(c, sheet));
    header(c, v);
    rows(c, Rect::new(64.0, NOTCH_Y + 20.0, c.w - 128.0, 1018.0), v);
    footer(c, &v.updated);
}

fn ticket_sheet(b: Rect, cut: f64, ny: f64, nr: f64) -> Shape {
    let mut s = Shape::default();
    s.move_to(b.x + cut, b.y);
    s.line_to(b.right() - cut, b.y);
    s.line_to(b.right(), b.y + cut);
    s.line_to(b.right(), ny - nr);
    s.arc(Arc {
        cx: b.right(),
        cy: ny,
        rx: nr,
        ry: nr,
        a0: 1.5 * PI,
        a1: 0.5 * PI,
    });
    s.line_to(b.right(), b.bottom() - cut);
    s.line_to(b.right() - cut, b.bottom());
    s.line_to(b.x + cut, b.bottom());
    s.line_to(b.x, b.bottom() - cut);
    s.line_to(b.x, ny + nr);
    s.arc(Arc {
        cx: b.x,
        cy: ny,
        rx: nr,
        ry: nr,
        a0: 0.5 * PI,
        a1: -0.5 * PI,
    });
    s.line_to(b.x, b.y + cut);
    s.close();
    s
}

fn deco_rect(b: Rect, cut: f64) -> Shape {
    poly(&[
        b.x + cut,
        b.y,
        b.right() - cut,
        b.y,
        b.right(),
        b.y + cut,
        b.right(),
        b.bottom() - cut,
        b.right() - cut,
        b.bottom(),
        b.x + cut,
        b.bottom(),
        b.x,
        b.bottom() - cut,
        b.x,
        b.y + cut,
    ])
}

fn arch_frame(x0: f64, y0: f64, r: f64, bot: f64) -> Shape {
    let mut s = Shape::default();
    let cy = y0 + r;
    s.move_to(x0, cy);
    s.arc(Arc {
        cx: x0 + r,
        cy,
        rx: r,
        ry: r,
        a0: PI,
        a1: 2.0 * PI,
    });
    s.line_to(x0 + 2.0 * r, bot);
    s.line_to(x0, bot);
    s.close();
    s
}

fn backdrop(c: &mut Canvas<'_>, sheet: Rect) {
    let (w, h) = (c.w, c.h);
    let stops = [stop(0.0, STAGE_BG_0), stop(1.0, STAGE_BG_1)];
    c.fill_linear(
        &rect(0.0, 0.0, w, h),
        &Linear {
            from: pt(0.0, 0.0),
            to: pt(0.0, h),
            stops: &stops,
        },
    );
    let card = ticket_sheet(sheet, 18.0, NOTCH_Y, NOTCH_R);
    c.shadow(&card, drop(0.0, 10.0, 18.0, rgba(0x05030A, 0.55)));
    c.fill(&card, SHEET);
    curtain_flutes(c, sheet, &card);
    c.stroke(&card, 2.0, rgba(0xE6C474, 0.72));
    let top_inner = Rect::new(
        sheet.x + 10.0,
        sheet.y + 10.0,
        sheet.w - 20.0,
        NOTCH_Y - sheet.y - 22.0,
    );
    let body_inner = Rect::new(
        sheet.x + 10.0,
        NOTCH_Y + 12.0,
        sheet.w - 20.0,
        sheet.bottom() - NOTCH_Y - 22.0,
    );
    c.stroke(&deco_rect(top_inner, 10.0), 1.0, rgba(0xE6C474, 0.30));
    c.stroke(&deco_rect(body_inner, 10.0), 1.0, rgba(0xE6C474, 0.30));
    tear_line_and_rules(c, sheet);
}

fn curtain_flutes(c: &mut Canvas<'_>, sheet: Rect, card: &Shape) {
    c.clip(card, 1.0, |l| {
        let mut x = sheet.x;
        let mut idx = 0u32;
        while x < sheet.right() {
            if idx.is_multiple_of(2) {
                l.fill(
                    &rect(x, sheet.y, 26.0, NOTCH_Y - sheet.y),
                    rgba(0xFF5C8D, 0.032),
                );
            }
            x += 26.0;
            idx += 1;
        }
        l.glow(
            pt(870.0, 166.0),
            210.0,
            Tint {
                v: 0xFF6B9D,
                alpha: 0.11,
            },
        );
        l.glow(
            pt(280.0, 148.0),
            240.0,
            Tint {
                v: 0xE6C474,
                alpha: 0.06,
            },
        );
    });
}

fn tear_line_and_rules(c: &mut Canvas<'_>, sheet: Rect) {
    c.stroke_butt(
        &dash(
            &line(&[
                sheet.x + NOTCH_R + 10.0,
                NOTCH_Y,
                sheet.right() - NOTCH_R - 10.0,
                NOTCH_Y,
            ]),
            7.0,
            7.0,
        ),
        1.5,
        rgba(0xE6C474, 0.52),
    );
    c.stroke(
        &line(&[64.0, 1348.0, c.w - 64.0, 1348.0]),
        1.4,
        rgba(0xE6C474, 0.45),
    );
    c.stroke(
        &line(&[64.0, 1353.0, c.w - 64.0, 1353.0]),
        0.9,
        rgba(0xFF5C8D, 0.35),
    );
    c.stroke(
        &line(&[194.0, NOTCH_Y + 24.0, 194.0, 1332.0]),
        1.1,
        rgba(0xE6C474, 0.24),
    );
}

fn header(c: &mut Canvas<'_>, v: &View<'_>) {
    c.fill(&rect(74.0, 82.0, 26.0, 3.0), ROSE);
    c.text_mid(
        left(
            tracked(14.5, Face::XBold, 2.4),
            "HAKUI KOYORI  ·  SECRET SOCIETY holoX",
            112.0,
            84.0,
        ),
        GOLD,
    );
    let (name_t, shown) = fit_name(c, tracked(78.0, Face::XBold, 1.4), &v.name, 676.0);
    c.text_mid(left(name_t, &shown, 72.0, 162.0), IVORY);
    c.fill(&rect(74.0, 210.0, 88.0, 3.2), GOLD);
    c.fill(&rect(168.0, 210.0, 24.0, 3.2), ROSE);
    let per_t = tracked(34.0, Face::Sign, 1.4);
    c.text_mid(left(per_t, &v.period, 74.0, 250.0), GOLD);
    let dx = 74.0 + c.f.width(per_t, &v.period) + 22.0;
    c.fill(&rect(dx, 238.0, 2.0, 24.0), rgba(0xE6C474, 0.48));
    c.text_mid(
        left(txt(21.5, Face::Bold), HASHTAG, dx + 22.0, 250.0),
        ROSE_SOFT,
    );
    stage_portrait(c, v);
}

fn stage_portrait(c: &mut Canvas<'_>, v: &View<'_>) {
    let outer = arch_frame(786.0, 62.0, 94.0, 272.0);
    let inner = arch_frame(795.0, 71.0, 85.0, 263.0);
    c.fill(&outer, hex(0x130D20));
    c.stroke(&outer, 2.2, GOLD);
    draw_photo_clipped(
        c,
        v.photo,
        &inner,
        (Rect::new(786.0, 72.0, 188.0, 192.0), hex(0x2A1D42)),
    );
    c.stroke(&inner, 1.3, rgba(0xFF5C8D, 0.60));
    necktie_charm(c, pose(788.0, 248.0, 0.92, deg(-12.0)), ROSE, IVORY);
}

fn rows(c: &mut Canvas<'_>, area: Rect, v: &View<'_>) {
    let time_x = 216.0;
    let right_x = area.right() - 6.0;
    let pal = slot_pal();
    let spec = Spec {
        st: &ROW,
        inner_w: right_x - time_x,
        avail: area.h,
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
    let mut ry = area.y;
    for (i, cell) in fit.cells.iter().enumerate() {
        if cell.d.off() {
            c.fill(
                &Rect::new(area.x, ry + 4.0, area.w, cell.h - 8.0).rrect(8.0),
                rgba(0xFF5C8D, 0.075),
            );
        }
        if i > 0 {
            c.stroke(
                &line(&[area.x, ry, area.right(), ry]),
                1.1,
                rgba(0xE6C474, 0.22),
            );
        }
        day_row(c, (area.x, &pal), cell, (ctx, ry));
        ry += cell.h;
    }
}

fn day_row(
    c: &mut Canvas<'_>,
    band: (f64, &SlotPalette),
    cell: &crate::schedulecard::smartrows::Cell,
    at: (RowCtx, f64),
) {
    let ((ax, pal), (ctx, ry)) = (band, at);
    let cy = ry + cell.h / 2.0;
    date_column(c, ax, &cell.d, (ry, cell.h, cy));
    if cell.d.slots.is_empty() {
        empty_dash(c, ctx.time_x, cy, rgba(0xE6C474, 0.30));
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

fn date_column(c: &mut Canvas<'_>, ax: f64, d: &Day, at: (f64, f64, f64)) {
    let (ry, rh, cy) = at;
    let wd = weekday(d.date);
    let (bar_c, num_c, dow_c) = match wd {
        6 => (AQUA, AQUA, AQUA),
        0 => (ROSE, ROSE_SOFT, ROSE_SOFT),
        _ => (rgba(0xE6C474, 0.45), IVORY, GOLD_DIM),
    };
    let dk = (rh / 76.0).min(1.0);
    let pad = (16.0 * dk).max(4.0);
    c.fill(
        &Rect::new(ax + 4.0, ry + pad, 3.5, (rh - 2.0 * pad).max(12.0)).rrect(1.75),
        bar_c,
    );
    let cx = ax + 68.0;
    let day = format!("{:02}", d.date.day());
    let dow = format!("{} · {}", DOW_EN[wd], DOW_KO[wd]);
    c.text_mid(
        center(txt(40.0 * dk, Face::Sign), &day, cx, cy - 11.0 * dk),
        num_c,
    );
    c.text_mid(
        center(
            tracked(13.5 * dk, Face::XBold, 0.8 * dk),
            &dow,
            cx,
            cy + 21.0 * dk,
        ),
        dow_c,
    );
}

fn off_row(c: &mut Canvas<'_>, d: &Day, at: (RowCtx, f64), mark: Rgba) {
    let (ctx, cy) = at;
    c.fill(&crescent(ctx.time_x + 12.0, cy, 10.5, deg(-22.0)), GOLD);
    let max_w = (ctx.right - ctx.time_x - 42.0).max(120.0);
    let off_inks = OffInks {
        main: ROSE_SOFT,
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
            tracked(15.0, Face::XBold, 2.0),
            "HAKUI KOYORI",
            68.0,
            1376.0,
        ),
        GOLD,
    );
    c.text_mid(
        right(tracked(16.5, Face::Bold, 0.2), updated, c.w - 68.0, 1376.0),
        SUB,
    );
}
