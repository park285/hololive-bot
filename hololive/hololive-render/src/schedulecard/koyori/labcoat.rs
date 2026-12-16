use super::{
    HASHTAG, OffInks, RowCtx, SlotPalette, draw_off_inline, draw_photo_clipped, draw_slot_list,
    empty_dash, fit_name, necktie_charm, std_row_style,
};
use crate::draw::canvas::Canvas;
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Rect, deg, line, poly, pt, rect};
use crate::draw::text::{Face, center, left, right, tracked, txt};
use crate::schedulecard::layout::{K_MAX, RowStyle};
use crate::schedulecard::prepare::{DOW_EN, DOW_KO, Day, View, weekday};
use crate::schedulecard::shapes::pose;
use crate::schedulecard::smartrows::{Spec, fit_rows};
use crate::schedulecard::theme::Background;

const OBS: Rgba = hex(0x14141C);
const OBS_ALT: Rgba = hex(0x1B1B26);
const COAT: Rgba = hex(0xF8F7FA);
const MAGENTA: Rgba = hex(0xF43B7D);
const CYAN: Rgba = hex(0x18D6D6);
const SUB: Rgba = hex(0xA7ACC2);
const MUTED: Rgba = hex(0x6B7088);
const RULE: Rgba = hex(0x2D2F40);
const WHITE: Rgba = hex(0xFFFFFF);
const ROW: RowStyle = std_row_style(Face::XBold, Face::Bold);

fn slot_pal() -> SlotPalette {
    SlotPalette {
        ink: COAT,
        sub: SUB,
        muted: MUTED,
        time_bg: COAT,
        time_fg: OBS,
        time_border: None,
        unsure_bg: OBS,
        unsure_fg: CYAN,
        unsure_border: CYAN,
        changed_bg: MAGENTA,
        changed_fg: WHITE,
        changed_border: None,
        cancelled_bg: hex(0x242636),
        tag_bg: hex(0x232536),
        tag_border: Some(hex(0x4B506E)),
        tag_fg: CYAN,
        mark: rgba(0xF43B7D, 0.44),
        sep: hex(0x252738),
        sep_solid: true,
        cap_rx: 4.0,
        cap_h_base: 32.0,
    }
}

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    bg.paint(c, backdrop);
    header(c, v);
    rows(c, Rect::new(48.0, 322.0, 984.0, 1034.0), v);
    footer(c, &v.updated);
}

fn backdrop(c: &mut Canvas<'_>) {
    let (w, h) = (c.w, c.h);
    c.fill(&rect(0.0, 0.0, w, h), OBS);
    let lapel = poly(&[
        0.0, 0.0, w, 0.0, w, 294.0, 748.0, 294.0, 712.0, 262.0, 0.0, 262.0,
    ]);
    c.fill(&lapel, COAT);
    c.stroke(
        &line(&[0.0, 262.0, 712.0, 262.0, 748.0, 294.0, w, 294.0]),
        8.5,
        MAGENTA,
    );
    c.stroke(
        &line(&[0.0, 273.0, 708.0, 273.0, 744.0, 305.0, w, 305.0]),
        2.0,
        CYAN,
    );
    c.fill(&rect(52.0, 40.0, 84.0, 26.0), MAGENTA);
    c.fill(&Rect::new(800.0, 52.0, 222.0, 222.0).rrect(4.0), MAGENTA);
    c.fill(&Rect::new(786.0, 38.0, 230.0, 230.0).rrect(6.0), OBS);
    c.stroke(&line(&[48.0, 1364.0, 1032.0, 1364.0]), 2.0, COAT);
}

fn header(c: &mut Canvas<'_>, v: &View<'_>) {
    c.text_mid(
        center(tracked(14.0, Face::XBold, 1.5), "holoX", 94.0, 53.0),
        WHITE,
    );
    c.text_mid(
        left(
            tracked(14.5, Face::XBold, 2.2),
            "HAKUI KOYORI  /  NO. 06",
            152.0,
            53.0,
        ),
        OBS,
    );
    let (name_t, shown) = fit_name(c, tracked(88.0, Face::Impact, 1.5), &v.name, 708.0);
    c.text_mid(left(name_t, &shown, 48.0, 132.0), OBS);
    let per_t = tracked(38.0, Face::Sign, 1.5);
    c.text_mid(left(per_t, &v.period, 52.0, 210.0), MAGENTA);
    let div_x = (52.0 + c.f.width(per_t, &v.period) + 22.0).min(520.0);
    c.fill(&rect(div_x, 194.0, 3.5, 32.0), OBS);
    c.text_mid(
        left(txt(21.0, Face::XBold), HASHTAG, div_x + 22.0, 210.0),
        OBS,
    );
    let av = Rect::new(790.0, 42.0, 222.0, 222.0);
    draw_photo_clipped(c, v.photo, &av.rrect(4.0), (av, hex(0x282A3A)));
    necktie_charm(c, pose(788.0, 248.0, 1.06, deg(-10.0)), MAGENTA, COAT);
}

fn rows(c: &mut Canvas<'_>, area: Rect, v: &View<'_>) {
    let time_x = 196.0;
    let right_x = 1028.0;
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
            c.fill(&rect(area.x, ry, area.w, cell.h), OBS_ALT);
        }
        if i > 0 {
            c.stroke(&line(&[area.x, ry, area.right(), ry]), 1.8, RULE);
        }
        day_row(c, cell, (ctx, ry), &pal);
        ry += cell.h;
    }
}

fn day_row(
    c: &mut Canvas<'_>,
    cell: &crate::schedulecard::smartrows::Cell,
    at: (RowCtx, f64),
    pal: &SlotPalette,
) {
    let (ctx, ry) = at;
    let cy = ry + cell.h / 2.0;
    date_column(c, &cell.d, (ry, cell.h, cy));
    if cell.d.slots.is_empty() {
        empty_dash(c, ctx.time_x, cy, RULE);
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

fn date_column(c: &mut Canvas<'_>, d: &Day, at: (f64, f64, f64)) {
    let (ry, rh, cy) = at;
    let wd = weekday(d.date);
    let (num_c, dow_c, bar_c) = match wd {
        6 => (CYAN, CYAN, CYAN),
        0 => (MAGENTA, hex(0xFF82AF), MAGENTA),
        _ => (COAT, SUB, hex(0x41455E)),
    };
    c.fill(&rect(48.0, ry + 12.0, 5.0, (rh - 24.0).max(20.0)), bar_c);
    let day = format!("{:02}", d.date.day());
    let dow = format!("{} / {}", DOW_EN[wd], DOW_KO[wd]);
    c.text_mid(
        center(txt(50.0, Face::Impact), &day, 114.0, cy - 10.0),
        num_c,
    );
    c.text_mid(
        center(tracked(13.0, Face::XBold, 1.2), &dow, 114.0, cy + 24.0),
        dow_c,
    );
}

fn off_row(c: &mut Canvas<'_>, d: &Day, at: (RowCtx, f64), mark: Rgba) {
    let (ctx, cy) = at;
    c.fill(
        &Rect::new(ctx.time_x, cy - 15.0, 54.0, 30.0).rrect(3.0),
        MAGENTA,
    );
    c.text_mid(
        center(
            tracked(13.0, Face::XBold, 1.2),
            "OFF",
            ctx.time_x + 27.0,
            cy,
        ),
        WHITE,
    );
    let max_w = (ctx.right - ctx.time_x - 84.0).max(120.0);
    let off_inks = OffInks {
        main: COAT,
        sub: SUB,
        mark,
    };
    draw_off_inline(
        c,
        &d.slots[0],
        (pt(ctx.time_x + 72.0, cy), max_w),
        (ROW.main.scaled(ctx.k), ROW.sub.scaled(ctx.k), off_inks),
    );
}

fn footer(c: &mut Canvas<'_>, updated: &str) {
    c.text_mid(
        left(
            tracked(15.0, Face::XBold, 1.8),
            "06 / HAKUI KOYORI  ·  SECRET SOCIETY holoX",
            50.0,
            1396.0,
        ),
        SUB,
    );
    c.text_mid(
        right(tracked(17.0, Face::Bold, 0.2), updated, 1030.0, 1396.0),
        SUB,
    );
}
