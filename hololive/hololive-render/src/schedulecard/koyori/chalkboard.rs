use std::f64::consts::PI;

use super::{
    HASHTAG, KokoroInks, OffInks, RowCtx, SlotPalette, benzene_double, draw_off_inline,
    draw_photo_clipped, draw_slot_list, empty_dash, fit_name, kokoro, std_row_style,
};
use crate::draw::canvas::{Canvas, Linear, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Arc, Rect, Shape, circle, dash, deg, line, place, pt, rect, xf};
use crate::draw::text::{Face, center, left, right, tracked, txt};
use crate::schedulecard::layout::{K_MAX, RowStyle};
use crate::schedulecard::prepare::{DOW_EN, DOW_KO, Day, View, weekday};
use crate::schedulecard::shapes::pose;
use crate::schedulecard::smartrows::{Spec, fit_rows};
use crate::schedulecard::theme::Background;

const BOARD_0: Rgba = hex(0x1E3B33);
const BOARD_1: Rgba = hex(0x152B25);
const WOOD_L: Rgba = hex(0xC68F56);
const WOOD_M: Rgba = hex(0xA6713E);
const WOOD_D: Rgba = hex(0x754B24);
const CHALK_W: Rgba = hex(0xF4F2E8);
const CHALK_P: Rgba = hex(0xFF9CC2);
const CHALK_C: Rgba = hex(0x82ECF5);
const CHALK_Y: Rgba = hex(0xFFE57A);
const CHALK_M: Rgba = hex(0x9AB8AD);
const DUST: Rgba = hex(0x6F8E84);
const ROW: RowStyle = std_row_style(Face::Bold, Face::Bold);

fn slot_pal() -> SlotPalette {
    SlotPalette {
        ink: CHALK_W,
        sub: CHALK_M,
        muted: DUST,
        time_bg: rgba(0x82ECF5, 0.14),
        time_fg: CHALK_C,
        time_border: Some(CHALK_C),
        unsure_bg: rgba(0xFFE57A, 0.10),
        unsure_fg: CHALK_Y,
        unsure_border: CHALK_Y,
        changed_bg: CHALK_P,
        changed_fg: hex(0x1A2E28),
        changed_border: None,
        cancelled_bg: rgba(0xF4F2E8, 0.08),
        tag_bg: rgba(0xFFE57A, 0.14),
        tag_border: Some(CHALK_Y),
        tag_fg: CHALK_Y,
        mark: rgba(0xFFE57A, 0.30),
        sep: rgba(0xF4F2E8, 0.22),
        sep_solid: false,
        cap_rx: 7.0,
        cap_h_base: 32.0,
    }
}

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    let grid = Rect::new(54.0, 286.0, 972.0, 1044.0);
    bg.paint(c, |c| backdrop(c, grid));
    header(c, v);
    rows(c, grid, v);
    footer(c, &v.updated);
}

fn backdrop(c: &mut Canvas<'_>, grid: Rect) {
    let (w, h) = (c.w, c.h);
    let slate = [stop(0.0, BOARD_0), stop(1.0, BOARD_1)];
    c.fill_linear(
        &rect(0.0, 0.0, w, h),
        &Linear {
            from: pt(0.0, 0.0),
            to: pt(0.0, h),
            stops: &slate,
        },
    );
    chalk_dust_and_formulas(c);
    wood_frame_and_tray(c, w, h);
    chalk_flask_sketch(c);
    c.stroke(&grid.rrect(8.0), 2.4, rgba(0xF4F2E8, 0.72));
    c.stroke(
        &line(&[grid.x + 128.0, grid.y, grid.x + 128.0, grid.bottom()]),
        2.0,
        rgba(0xF4F2E8, 0.58),
    );
}

fn chalk_dust_and_formulas(c: &mut Canvas<'_>) {
    c.fill(&rect(60.0, 90.0, 940.0, 44.0), rgba(0xFFFFFF, 0.025));
    c.fill(&rect(120.0, 540.0, 820.0, 62.0), rgba(0xFFFFFF, 0.022));
    c.fill(&rect(80.0, 1020.0, 880.0, 54.0), rgba(0xFFFFFF, 0.020));
    benzene_double(
        c,
        pose(790.0, 96.0, 22.0, deg(-12.0)),
        rgba(0xF4F2E8, 0.16),
        1.8,
    );
    benzene_double(
        c,
        pose(790.0, 860.0, 74.0, deg(-18.0)),
        rgba(0xF4F2E8, 0.06),
        2.2,
    );
}

fn wood_frame_and_tray(c: &mut Canvas<'_>, w: f64, h: f64) {
    wood_side_rails(c, w, h);
    let wood = [stop(0.0, WOOD_L), stop(0.55, WOOD_M), stop(1.0, WOOD_D)];
    c.fill_linear(
        &rect(0.0, 0.0, w, 24.0),
        &Linear {
            from: pt(0.0, 0.0),
            to: pt(0.0, 24.0),
            stops: &wood,
        },
    );
    c.fill_linear(
        &rect(0.0, h - 44.0, w, 44.0),
        &Linear {
            from: pt(0.0, h - 44.0),
            to: pt(0.0, h),
            stops: &wood,
        },
    );
    c.stroke(
        &rect(24.0, 24.0, w - 48.0, h - 68.0),
        5.0,
        rgba(0x0C1915, 0.65),
    );
    let ledge = Rect::new(16.0, h - 44.0, w - 32.0, 10.0).rrect(3.0);
    c.fill(&ledge, WOOD_L);
    c.stroke(&ledge, 1.6, WOOD_D);
    chalk_sticks_and_eraser(c, h);
}

fn wood_side_rails(c: &mut Canvas<'_>, w: f64, h: f64) {
    let strips = [
        (0.0, 6.0, WOOD_L),
        (6.0, 6.0, hex(0xB8814B)),
        (12.0, 6.0, WOOD_M),
        (18.0, 6.0, WOOD_D),
    ];
    for (ox, sw, col) in strips {
        c.fill(&rect(ox, 24.0, sw, h - 68.0), col);
        c.fill(&rect(w - 24.0 + ox, 24.0, sw, h - 68.0), col);
    }
}

fn chalk_sticks_and_eraser(c: &mut Canvas<'_>, h: f64) {
    let sticks = [
        (128.0, 64.0, CHALK_P, hex(0xC96B91)),
        (206.0, 52.0, CHALK_C, hex(0x4BB5C2)),
        (272.0, 58.0, CHALK_Y, hex(0xC7AC42)),
    ];
    for (x, w, fill, bdr) in sticks {
        let r = Rect::new(x, h - 52.0, w, 9.0).rrect(3.0);
        c.fill(&r, fill);
        c.stroke(&r, 1.2, bdr);
    }
    let body = Rect::new(854.0, h - 64.0, 118.0, 21.0).rrect(4.0);
    c.fill(&body, hex(0x2A2B30));
    c.stroke(&body, 1.8, hex(0x121316));
    c.fill(
        &Rect::new(862.0, h - 61.0, 102.0, 9.0).rrect(2.0),
        hex(0xE87A35),
    );
    c.fill(&rect(854.0, h - 48.0, 118.0, 5.0), hex(0xD4D2C8));
}

fn chalk_flask_sketch(c: &mut Canvas<'_>) {
    let m = place(932.0, 166.0, 1.0, 0.0);
    let mut flask = Shape::default();
    flask.move_to(-8.0, -38.0);
    flask.line_to(-8.0, -14.0);
    flask.line_to(-34.0, 32.0);
    flask.quad_to(pt(-38.0, 40.0), pt(-26.0, 40.0));
    flask.line_to(26.0, 40.0);
    flask.quad_to(pt(38.0, 40.0), pt(34.0, 32.0));
    flask.line_to(8.0, -14.0);
    flask.line_to(8.0, -38.0);
    c.stroke(&xf(&flask, m), 3.2, CHALK_W);
    c.stroke(&xf(&line(&[-14.0, -38.0, 14.0, -38.0]), m), 3.6, CHALK_W);
    chalk_flask_contents(c, m);
    chalk_tube_sketch(c);
}

fn chalk_flask_contents(c: &mut Canvas<'_>, m: crate::draw::geom::Affine) {
    let mut liq = Shape::default();
    liq.move_to(-20.0, 12.0);
    liq.quad_to(pt(0.0, 18.0), pt(20.0, 12.0));
    liq.line_to(29.0, 31.0);
    liq.quad_to(pt(31.0, 36.0), pt(23.0, 36.0));
    liq.line_to(-23.0, 36.0);
    liq.quad_to(pt(-31.0, 36.0), pt(-29.0, 31.0));
    liq.close();
    c.fill(&xf(&liq, m), rgba(0xFF9CC2, 0.42));
    let mut top = Shape::default();
    top.move_to(-20.0, 12.0);
    top.quad_to(pt(0.0, 18.0), pt(20.0, 12.0));
    c.stroke(&xf(&top, m), 2.4, CHALK_P);
    c.stroke(&xf(&circle(-8.0, 26.0, 3.2), m), 1.8, CHALK_W);
    c.stroke(&xf(&circle(9.0, 22.0, 2.4), m), 1.8, CHALK_W);
    c.stroke(&xf(&circle(0.0, -50.0, 4.5), m), 2.0, CHALK_C);
    c.stroke(&xf(&circle(11.0, -62.0, 3.2), m), 1.8, CHALK_Y);
}

fn chalk_tube_sketch(c: &mut Canvas<'_>) {
    let tm = place(876.0, 178.0, 1.0, deg(-18.0));
    let mut tube = Shape::default();
    tube.move_to(-9.0, -28.0);
    tube.line_to(-9.0, 20.0);
    tube.arc(Arc {
        cx: 0.0,
        cy: 20.0,
        rx: 9.0,
        ry: 9.0,
        a0: PI,
        a1: 0.0,
    });
    tube.line_to(9.0, -28.0);
    c.stroke(&xf(&tube, tm), 2.8, CHALK_C);
    c.stroke(&xf(&line(&[-13.0, -28.0, 13.0, -28.0]), tm), 3.2, CHALK_C);
    let mut liq = Shape::default();
    liq.move_to(-6.0, 2.0);
    liq.line_to(-6.0, 19.0);
    liq.arc(Arc {
        cx: 0.0,
        cy: 19.0,
        rx: 6.0,
        ry: 6.0,
        a0: PI,
        a1: 0.0,
    });
    liq.line_to(6.0, 2.0);
    liq.close();
    c.fill(&xf(&liq, tm), rgba(0x82ECF5, 0.38));
}

fn header(c: &mut Canvas<'_>, v: &View<'_>) {
    c.text_mid(
        left(txt(15.0, Face::Bold), "C6H6", 746.0, 120.0),
        rgba(0xF4F2E8, 0.18),
    );
    c.text_mid(
        center(txt(15.5, Face::Bold), "√コヨリニウム", 924.0, 228.0),
        CHALK_Y,
    );
    pinned_photo(c, v);
    c.text_mid(
        left(
            tracked(17.0, Face::Bold, 1.2),
            "코요리 연구실  ·  주간 실험 시간표",
            274.0,
            78.0,
        ),
        CHALK_P,
    );
    let (name_t, shown) = fit_name(c, tracked(76.0, Face::Sign, 1.8), &v.name, 455.0);
    c.text_mid(left(name_t, &shown, 272.0, 144.0), CHALK_W);
    c.stroke(&line(&[274.0, 191.0, 730.0, 191.0]), 3.2, CHALK_P);
    c.stroke_butt(
        &dash(&line(&[286.0, 198.0, 718.0, 198.0]), 10.0, 6.0),
        1.6,
        CHALK_C,
    );
    let per_t = tracked(25.0, Face::XBold, 1.0);
    let pw = (c.f.width(per_t, &v.period) + 46.0).max(224.0);
    c.stroke_butt(
        &dash(&Rect::new(274.0, 214.0, pw, 42.0).rrect(8.0), 10.0, 4.0),
        2.4,
        CHALK_Y,
    );
    c.text_mid(center(per_t, &v.period, 274.0 + pw / 2.0, 235.0), CHALK_Y);
    c.text_mid(
        left(txt(20.5, Face::Bold), HASHTAG, 274.0 + pw + 24.0, 235.0),
        CHALK_C,
    );
}

fn pinned_photo(c: &mut Canvas<'_>, v: &View<'_>) {
    c.fill(&circle(158.0, 171.0, 86.0), rgba(0x0B1814, 0.52));
    c.fill(&circle(154.0, 166.0, 86.0), CHALK_W);
    let av = circle(154.0, 166.0, 80.0);
    draw_photo_clipped(
        c,
        v.photo,
        &av,
        (Rect::new(74.0, 86.0, 160.0, 160.0), hex(0x284C42)),
    );
    c.fill(&circle(156.0, 83.0, 14.5), rgba(0x0B1814, 0.45));
    let mag = circle(154.0, 80.0, 14.0);
    c.fill(&mag, hex(0xFE5586));
    c.stroke(&mag, 2.0, hex(0xC92E5E));
    c.fill(&circle(149.5, 75.5, 4.2), rgba(0xFFFFFF, 0.55));
}

fn rows(c: &mut Canvas<'_>, grid: Rect, v: &View<'_>) {
    let stub_w = 128.0;
    let time_x = grid.x + stub_w + 22.0;
    let right_x = grid.right() - 20.0;
    let pal = slot_pal();
    let spec = Spec {
        st: &ROW,
        inner_w: right_x - time_x,
        avail: grid.h,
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
    let mut ry = grid.y;
    for (i, cell) in fit.cells.iter().enumerate() {
        if i > 0 {
            c.stroke(
                &line(&[grid.x, ry, grid.right(), ry]),
                1.8,
                rgba(0xF4F2E8, 0.45),
            );
        }
        day_row(c, (grid.x, stub_w, &pal), cell, (ctx, ry));
        ry += cell.h;
    }
}

fn day_row(
    c: &mut Canvas<'_>,
    stub: (f64, f64, &SlotPalette),
    cell: &crate::schedulecard::smartrows::Cell,
    at: (RowCtx, f64),
) {
    let ((gx, stub_w, pal), (ctx, ry)) = (stub, at);
    let cy = ry + cell.h / 2.0;
    day_stub(c, gx + stub_w / 2.0, &cell.d, cy);
    if cell.d.slots.is_empty() {
        empty_dash(c, ctx.time_x, cy, rgba(0xF4F2E8, 0.35));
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

fn day_stub(c: &mut Canvas<'_>, cx: f64, d: &Day, cy: f64) {
    let wd = weekday(d.date);
    let (n_col, d_col) = match wd {
        6 => (CHALK_C, CHALK_C),
        0 => (CHALK_P, CHALK_P),
        _ => (CHALK_W, CHALK_M),
    };
    let day = format!("{:02}", d.date.day());
    let dow = format!("{} ({})", DOW_EN[wd], DOW_KO[wd]);
    c.text_mid(center(txt(38.0, Face::Sign), &day, cx, cy - 12.0), n_col);
    c.text_mid(center(txt(14.5, Face::Bold), &dow, cx, cy + 20.0), d_col);
}

fn off_row(c: &mut Canvas<'_>, d: &Day, at: (RowCtx, f64), mark: Rgba) {
    let (ctx, cy) = at;
    let inks = KokoroInks {
        line: CHALK_P,
        body: hex(0x183029),
        ear: CHALK_P,
        eye: CHALK_C,
        blush: rgba(0xFF9CC2, 0.45),
    };
    kokoro(c, pose(ctx.time_x + 20.0, cy + 1.0, 0.46, 0.0), inks);
    let max_w = (ctx.right - ctx.time_x - 62.0).max(120.0);
    let off_inks = OffInks {
        main: CHALK_P,
        sub: CHALK_M,
        mark,
    };
    draw_off_inline(
        c,
        &d.slots[0],
        (pt(ctx.time_x + 50.0, cy), max_w),
        (ROW.main.scaled(ctx.k), ROW.sub.scaled(ctx.k), off_inks),
    );
}

fn footer(c: &mut Canvas<'_>, updated: &str) {
    c.text_mid(
        left(
            tracked(15.0, Face::Bold, 1.5),
            "HAKUI KOYORI  ·  LAB CHALKBOARD",
            58.0,
            1358.0,
        ),
        CHALK_M,
    );
    c.text_mid(
        right(tracked(16.8, Face::Bold, 0.2), updated, 1022.0, 1358.0),
        CHALK_M,
    );
}
