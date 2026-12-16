use std::f64::consts::PI;

use super::{
    HASHTAG, OffInks, RowCtx, SlotPalette, StickerLayer, crescent_moon, draw_off_inline,
    draw_photo_clipped, draw_slot_list, draw_sticker_name, empty_dash, fit_name, needle_star,
    std_row_style,
};
use crate::draw::canvas::{Canvas, Linear, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Arc, Rect, Shape, circle, dash, ellipse, line, pt, rect};
use crate::draw::text::{Face, center, tracked, txt};
use crate::schedulecard::layout::{K_MAX, RowStyle};
use crate::schedulecard::prepare::{DOW_EN, DOW_KO, Day, View, weekday};
use crate::schedulecard::smartrows::{Spec, fit_rows};
use crate::schedulecard::theme::Background;

const SAPPHIRE_0: Rgba = hex(0x173472);
const SAPPHIRE_1: Rgba = hex(0x0A173B);
const CARD: Rgba = hex(0x14295C);
const CARD_OFF: Rgba = hex(0x0F214C);
const BORDER: Rgba = hex(0x3B62B5);
const PEARL: Rgba = hex(0xF6FAFF);
const SUB: Rgba = hex(0xB6CDF2);
const MUTED: Rgba = hex(0x728EC2);
const SAKURA: Rgba = hex(0xFF80B5);
const CYAN: Rgba = hex(0x5CF0FA);
const STAR_GOLD: Rgba = hex(0xFFE68A);
const ROW: RowStyle = std_row_style(Face::XBold, Face::Bold);

fn slot_pal() -> SlotPalette {
    SlotPalette {
        ink: PEARL,
        sub: SUB,
        muted: MUTED,
        time_bg: hex(0x213E82),
        time_fg: CYAN,
        time_border: Some(hex(0x4B74CE)),
        unsure_bg: hex(0x142C5E),
        unsure_fg: STAR_GOLD,
        unsure_border: STAR_GOLD,
        changed_bg: SAKURA,
        changed_fg: hex(0x0B1636),
        changed_border: None,
        cancelled_bg: hex(0x182D5E),
        tag_bg: hex(0x1E3A7A),
        tag_border: Some(hex(0x5D8AE6)),
        tag_fg: hex(0xC9E6FF),
        mark: rgba(0xFF80B5, 0.38),
        sep: hex(0x2A4A8F),
        sep_solid: false,
        cap_rx: 16.0,
        cap_h_base: 32.0,
    }
}

const STAR_DOTS: [(f64, f64, f64); 8] = [
    (176.0, 66.0, 2.0),
    (264.0, 88.0, 1.6),
    (348.0, 60.0, 2.2),
    (732.0, 62.0, 2.0),
    (820.0, 84.0, 1.8),
    (904.0, 68.0, 2.2),
    (96.0, 212.0, 1.8),
    (986.0, 206.0, 1.8),
];

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    bg.paint(c, backdrop);
    header(c, v);
    rows(c, Rect::new(62.0, 298.0, c.w - 124.0, 1052.0), v);
    footer(c, &v.updated);
}

fn proscenium_arch(b: Rect, r: f64) -> Shape {
    let mut s = Shape::default();
    s.move_to(b.x, b.y + r);
    s.arc(Arc {
        cx: b.x + r,
        cy: b.y + r,
        rx: r,
        ry: r,
        a0: PI,
        a1: 1.5 * PI,
    });
    s.line_to(b.right() - r, b.y);
    s.arc(Arc {
        cx: b.right() - r,
        cy: b.y + r,
        rx: r,
        ry: r,
        a0: 1.5 * PI,
        a1: 2.0 * PI,
    });
    s.line_to(b.right(), b.bottom());
    s.line_to(b.x, b.bottom());
    s.close();
    s
}

fn backdrop(c: &mut Canvas<'_>) {
    let (w, h) = (c.w, c.h);
    let stops = [stop(0.0, SAPPHIRE_0), stop(1.0, SAPPHIRE_1)];
    c.fill_linear(
        &rect(0.0, 0.0, w, h),
        &Linear {
            from: pt(0.0, 0.0),
            to: pt(0.0, h),
            stops: &stops,
        },
    );
    c.stroke(
        &proscenium_arch(Rect::new(32.0, 32.0, 1016.0, 1376.0), 94.0),
        1.8,
        rgba(0x5CF0FA, 0.45),
    );
    c.stroke(
        &proscenium_arch(Rect::new(42.0, 42.0, 996.0, 1356.0), 84.0),
        1.2,
        rgba(0xFF80B5, 0.38),
    );
    c.stroke(
        &ellipse(540.0, 124.0, 220.0, 62.0),
        1.5,
        rgba(0x5CF0FA, 0.24),
    );
    c.stroke(
        &ellipse(540.0, 124.0, 140.0, 102.0),
        1.3,
        rgba(0xFF80B5, 0.22),
    );
    c.stroke(&line(&[120.0, 122.0, 364.0, 122.0]), 1.3, BORDER);
    c.stroke(&line(&[716.0, 122.0, 960.0, 122.0]), 1.3, BORDER);
    sky_stars(c);
}

fn sky_stars(c: &mut Canvas<'_>) {
    let stars = [
        (106.0, 98.0, 18.0, 26.0, rgba(0xF6FAFF, 0.90)),
        (140.0, 122.0, 9.0, 12.0, rgba(0x5CF0FA, 0.85)),
        (974.0, 96.0, 18.0, 26.0, rgba(0xF6FAFF, 0.90)),
        (940.0, 124.0, 9.0, 12.0, rgba(0xFF80B5, 0.85)),
        (414.0, 72.0, 12.0, 16.0, rgba(0xFFE68A, 0.90)),
        (666.0, 72.0, 12.0, 16.0, rgba(0x5CF0FA, 0.90)),
        (224.0, 246.0, 10.0, 14.0, rgba(0xFF80B5, 0.75)),
        (856.0, 246.0, 10.0, 14.0, rgba(0x5CF0FA, 0.75)),
    ];
    for (x, y, rx, ry, col) in stars {
        c.fill(&needle_star(x, y, rx, ry), col);
    }
    let mut dots = Shape::default();
    for (sx, sy, sr) in STAR_DOTS {
        dots.add(circle(sx, sy, sr));
    }
    c.fill(&dots, rgba(0xF6FAFF, 0.55));
}

fn header(c: &mut Canvas<'_>, v: &View<'_>) {
    c.text_mid(
        center(
            tracked(13.5, Face::XBold, 2.2),
            "DREAM SPARK  ·  WEEKLY",
            242.0,
            104.0,
        ),
        CYAN,
    );
    c.text_mid(
        center(tracked(31.0, Face::Sign, 1.5), &v.period, 242.0, 152.0),
        STAR_GOLD,
    );
    c.text_mid(
        center(
            tracked(13.5, Face::XBold, 2.2),
            "SECRET SOCIETY holoX",
            838.0,
            104.0,
        ),
        SAKURA,
    );
    c.text_mid(center(txt(22.0, Face::Bold), HASHTAG, 838.0, 152.0), PEARL);
    hero_medallion(c, v);
    hero_title(c, &v.name);
}

fn hero_medallion(c: &mut Canvas<'_>, v: &View<'_>) {
    c.stroke_butt(&dash(&circle(540.0, 124.0, 88.0), 6.0, 5.0), 1.8, CYAN);
    c.fill(&circle(540.0, 124.0, 81.0), SAKURA);
    c.fill(&circle(540.0, 124.0, 77.0), PEARL);
    let clip = circle(540.0, 124.0, 74.0);
    draw_photo_clipped(
        c,
        v.photo,
        &clip,
        (Rect::new(466.0, 50.0, 148.0, 148.0), hex(0x274B94)),
    );
    c.fill(&needle_star(540.0, 36.0, 10.0, 14.0), PEARL);
    c.fill(&needle_star(622.0, 168.0, 12.0, 16.0), STAR_GOLD);
}

fn hero_title(c: &mut Canvas<'_>, name: &str) {
    let (name_t, shown) = fit_name(c, tracked(60.0, Face::Fat, 2.5), name, 488.0);
    draw_sticker_name(
        c,
        center(name_t, &shown, 540.0, 246.0),
        PEARL,
        &[
            StickerLayer {
                col: hex(0x091430),
                stroke: 12.0,
                offset: pt(0.0, 4.0),
            },
            StickerLayer {
                col: SAKURA,
                stroke: 6.0,
                offset: pt(0.0, 0.0),
            },
        ],
    );
    let span = (c.f.width(name_t, &shown) / 2.0 + 36.0).clamp(150.0, 280.0);
    c.fill(&needle_star(540.0 - span, 246.0, 12.0, 16.0), CYAN);
    c.fill(&needle_star(540.0 + span, 246.0, 12.0, 16.0), SAKURA);
}

fn rows(c: &mut Canvas<'_>, area: Rect, v: &View<'_>) {
    let time_x = area.x + 144.0;
    let right_x = area.right() - 22.0;
    let pal = slot_pal();
    let spec = Spec {
        st: &ROW,
        inner_w: right_x - time_x,
        avail: area.h,
        gap: 9.0,
        min_row: 74.0,
        pad: 11.0,
        cap_h_base: pal.cap_h_base,
    };
    let fit = fit_rows(c.f, &v.days, &spec, K_MAX);
    let ctx = RowCtx {
        k: fit.k,
        time_x,
        right: right_x,
    };
    let mut ry = area.y;
    for cell in &fit.cells {
        row_card(c, Rect::new(area.x, ry, area.w, cell.h), cell, (ctx, &pal));
        ry += cell.h + spec.gap;
    }
}

fn row_card(
    c: &mut Canvas<'_>,
    b: Rect,
    cell: &crate::schedulecard::smartrows::Cell,
    layout: (RowCtx, &SlotPalette),
) {
    let (ctx, pal) = layout;
    let card = b.rrect(18.0);
    c.fill(&card, if cell.d.off() { CARD_OFF } else { CARD });
    c.stroke(&card, 1.8, BORDER);
    c.stroke(
        &line(&[b.x + 24.0, b.y + 1.5, b.right() - 24.0, b.y + 1.5]),
        1.2,
        rgba(0x6895F0, 0.35),
    );
    date_badge(c, b, &cell.d);
    let cy = b.cy();
    if cell.d.slots.is_empty() {
        empty_dash(c, ctx.time_x, cy, BORDER);
    } else if cell.d.off() {
        off_row(c, &cell.d, (ctx, cy), pal.mark);
    } else {
        draw_slot_list(c, cell, ctx, (pal, &ROW, b.y + (b.h - cell.content) / 2.0));
    }
}

fn date_badge(c: &mut Canvas<'_>, b: Rect, d: &Day) {
    let wd = weekday(d.date);
    let (bg, bdr, num_c, dow_c) = match wd {
        6 => (hex(0x1A5276), CYAN, CYAN, PEARL),
        0 => (hex(0x6E2351), SAKURA, hex(0xFF9EC8), PEARL),
        _ => (hex(0x1D3B7D), hex(0x5882DB), PEARL, SUB),
    };
    let cy = b.cy();
    let bh = (b.h - 18.0).min(88.0);
    let badge = Rect::new(b.x + 14.0, cy - bh / 2.0, 108.0, bh);
    let shape = badge.rrect(12.0);
    c.fill(&shape, bg);
    c.stroke(&shape, 1.8, bdr);
    c.fill(&needle_star(badge.cx(), badge.y, 6.5, 6.5), bdr);
    let dk = (bh / 74.0).min(1.0);
    let day = format!("{:02}", d.date.day());
    let dow = format!("{} · {}", DOW_EN[wd], DOW_KO[wd]);
    c.text_mid(
        center(
            txt((34.0 * dk).max(26.0), Face::Sign),
            &day,
            badge.cx(),
            cy - 7.5 * dk,
        ),
        num_c,
    );
    c.text_mid(
        center(
            txt((13.0 * dk).max(11.0), Face::XBold),
            &dow,
            badge.cx(),
            cy + 17.5 * dk,
        ),
        dow_c,
    );
}

fn off_row(c: &mut Canvas<'_>, d: &Day, at: (RowCtx, f64), mark: Rgba) {
    let (ctx, cy) = at;
    c.fill(&crescent_moon(ctx.time_x + 16.0, cy, 12.0), STAR_GOLD);
    c.fill(&needle_star(ctx.time_x + 27.0, cy - 9.0, 5.5, 5.5), CYAN);
    let max_w = (ctx.right - ctx.time_x - 56.0).max(120.0);
    let off_inks = OffInks {
        main: SAKURA,
        sub: SUB,
        mark,
    };
    draw_off_inline(
        c,
        &d.slots[0],
        (pt(ctx.time_x + 44.0, cy), max_w),
        (ROW.main.scaled(ctx.k), ROW.sub.scaled(ctx.k), off_inks),
    );
}

fn footer(c: &mut Canvas<'_>, updated: &str) {
    c.fill(&needle_star(160.0, 1374.0, 8.0, 10.0), CYAN);
    c.fill(&needle_star(920.0, 1374.0, 8.0, 10.0), SAKURA);
    let line_str = format!("HAKUI KOYORI  ·  DREAM SPARK STAGE  ·  {updated}");
    c.text_mid(
        center(tracked(15.5, Face::Bold, 1.2), &line_str, 540.0, 1374.0),
        SUB,
    );
}
