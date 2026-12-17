use std::f64::consts::PI;

use super::{
    HASHTAG, OffInks, RowCtx, SlotPalette, TagMode, TimeMode, benzene_ring, chalk_kokoro,
    chalk_stroke, draw_off_inline, draw_slot_list, fit_name,
};
use crate::draw::canvas::{Canvas, Linear, drop, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Arc, Rect, Shape, circle, deg, line, place, pt, rect, rot_at, xf};
use crate::draw::text::{Face, center, left, right, tracked, txt};
use crate::schedulecard::layout::{K_MAX, RowStyle};
use crate::schedulecard::prepare::{DOW_EN, DOW_KO, Day, View, weekday};
use crate::schedulecard::shapes::{Tape, pose, washi};
use crate::schedulecard::smartrows::{Spec, fit_rows};
use crate::schedulecard::theme::Background;

const BOARD_0: Rgba = hex(0x1E3931);
const BOARD_1: Rgba = hex(0x142822);
const WOOD_L: Rgba = hex(0xC68F56);
const WOOD_M: Rgba = hex(0xA6713E);
const WOOD_D: Rgba = hex(0x754B24);
const CHALK_W: Rgba = hex(0xF3F0E4);
const CHALK_P: Rgba = hex(0xFFA0C5);
const CHALK_C: Rgba = hex(0x88EBF2);
const CHALK_Y: Rgba = hex(0xFFE680);
const CHALK_M: Rgba = hex(0x9BB8AC);
const DUST: Rgba = hex(0x6E8D82);

const ROW: RowStyle = RowStyle {
    main: txt(29.5, Face::Bold),
    sub: txt(18.6, Face::Bold),
    time: tracked(23.5, Face::Round, 0.5),
    pill: tracked(21.5, Face::Round, 0.4),
    cap_pad: 8.0,
    gutter: 12.0,
    min_slot: 38.0,
    slot_gap: 9.0,
};

fn slot_pal() -> SlotPalette {
    SlotPalette {
        ink: CHALK_W,
        sub: CHALK_M,
        muted: DUST,
        time_fg: CHALK_C,
        unsure_fg: CHALK_Y,
        unsure_line: CHALK_Y,
        changed_bg: CHALK_P,
        changed_fg: CHALK_P,
        time_mode: TimeMode::Chalk,
        tag_mode: TagMode::Bracket { fg: CHALK_Y },
        mark: CHALK_Y,
        sep: rgba(0xF3F0E4, 0.22),
        sep_solid: false,
        cap_h_base: 32.0,
    }
}

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    let grid = Rect::new(56.0, 290.0, 968.0, 1036.0);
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
    chalk_smudges_and_sketches(c);
    wood_frame_and_tray(c, w, h);
    chalk_flask_sketch(c);
    chalk_stroke(
        c,
        (pt(grid.x - 8.0, grid.y), pt(grid.right() + 8.0, grid.y)),
        (2.6, rgba(0xF3F0E4, 0.72)),
    );
    chalk_stroke(
        c,
        (
            pt(grid.x - 4.0, grid.y + 5.5),
            pt(grid.right() + 4.0, grid.y + 5.5),
        ),
        (1.2, rgba(0xF3F0E4, 0.34)),
    );
    chalk_stroke(
        c,
        (
            pt(grid.x - 8.0, grid.bottom()),
            pt(grid.right() + 8.0, grid.bottom()),
        ),
        (2.4, rgba(0xF3F0E4, 0.66)),
    );
    chalk_stroke(
        c,
        (
            pt(grid.x + 126.0, grid.y - 6.0),
            pt(grid.x + 126.0, grid.bottom() + 6.0),
        ),
        (2.0, rgba(0xF3F0E4, 0.50)),
    );
}

fn chalk_smudges_and_sketches(c: &mut Canvas<'_>) {
    let mut dust = Shape::default();
    for (x, y, r) in [
        (96.0, 1384.0, 1.5),
        (144.0, 1378.0, 1.2),
        (212.0, 1382.0, 1.6),
        (286.0, 1380.0, 1.3),
        (362.0, 1384.0, 1.2),
        (824.0, 1382.0, 1.5),
        (882.0, 1376.0, 1.3),
        (946.0, 1380.0, 1.4),
        (992.0, 1384.0, 1.1),
        (764.0, 218.0, 1.2),
        (812.0, 152.0, 1.3),
        (968.0, 224.0, 1.2),
    ] {
        dust.add(circle(x, y, r));
    }
    c.fill(&dust, rgba(0xF3F0E4, 0.22));
    benzene_ring(
        c,
        pose(784.0, 102.0, 26.0, deg(-10.0)),
        rgba(0xF3F0E4, 0.24),
        2.0,
    );
    benzene_ring(
        c,
        pose(856.0, 864.0, 68.0, deg(14.0)),
        rgba(0xF3F0E4, 0.06),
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
        rgba(0x0B1713, 0.65),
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
        (108.0, 56.0, CHALK_W, hex(0xC2BEB0)),
        (178.0, 62.0, CHALK_P, hex(0xC96B91)),
        (254.0, 50.0, CHALK_C, hex(0x4BB5C2)),
        (318.0, 54.0, CHALK_Y, hex(0xC7AC42)),
    ];
    for (x, w, fill, bdr) in sticks {
        let r = Rect::new(x, h - 52.0, w, 8.5).rrect(2.5);
        c.fill(&r, fill);
        c.stroke(&r, 1.1, bdr);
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
    let m = place(938.0, 168.0, 1.0, 0.0);
    let mut flask = Shape::default();
    flask.move_to(-8.0, -38.0);
    flask.line_to(-8.0, -14.0);
    flask.line_to(-34.0, 32.0);
    flask.quad_to(pt(-38.0, 40.0), pt(-26.0, 40.0));
    flask.line_to(26.0, 40.0);
    flask.quad_to(pt(38.0, 40.0), pt(34.0, 32.0));
    flask.line_to(8.0, -14.0);
    flask.line_to(8.0, -38.0);
    c.stroke(&xf(&flask, m), 3.0, CHALK_W);
    c.stroke(&xf(&line(&[-14.0, -38.0, 14.0, -38.0]), m), 3.4, CHALK_W);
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
    c.fill(&xf(&liq, m), rgba(0xFFA0C5, 0.36));
    let mut top = Shape::default();
    top.move_to(-20.0, 12.0);
    top.quad_to(pt(0.0, 18.0), pt(20.0, 12.0));
    c.stroke(&xf(&top, m), 2.2, CHALK_P);
    c.stroke(&xf(&circle(-8.0, 26.0, 3.0), m), 1.7, CHALK_W);
    c.stroke(&xf(&circle(9.0, 22.0, 2.3), m), 1.7, CHALK_W);
    c.stroke(&xf(&circle(0.0, -50.0, 4.2), m), 1.9, CHALK_C);
    c.stroke(&xf(&circle(11.0, -61.0, 3.0), m), 1.7, CHALK_Y);
}

fn chalk_tube_sketch(c: &mut Canvas<'_>) {
    let tm = place(882.0, 180.0, 1.0, deg(-18.0));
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
    c.stroke(&xf(&tube, tm), 2.6, CHALK_C);
    c.stroke(&xf(&line(&[-13.0, -28.0, 13.0, -28.0]), tm), 3.0, CHALK_C);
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
    c.fill(&xf(&liq, tm), rgba(0x88EBF2, 0.34));
}

fn header(c: &mut Canvas<'_>, v: &View<'_>) {
    c.text_mid(
        center(txt(15.0, Face::Round), "C6H6", 784.0, 140.0),
        rgba(0xF3F0E4, 0.30),
    );
    taped_photo(c, v);
    c.text_mid(
        left(
            tracked(18.0, Face::Round, 0.8),
            "코요리 연구실 · 주간 일정",
            274.0,
            78.0,
        ),
        CHALK_P,
    );
    let (name_t, shown) = fit_name(c, tracked(78.0, Face::Round, 1.4), &v.name, 470.0);
    c.text_mid(left(name_t, &shown, 272.0, 146.0), CHALK_W);
    chalk_stroke(c, (pt(272.0, 194.0), pt(726.0, 194.0)), (3.0, CHALK_P));
    chalk_stroke(c, (pt(282.0, 201.0), pt(716.0, 201.0)), (1.5, CHALK_C));
    let per_t = tracked(28.0, Face::Round, 0.8);
    let pw = c.f.width(per_t, &v.period);
    c.text_mid(left(per_t, &v.period, 274.0, 238.0), CHALK_Y);
    chalk_stroke(
        c,
        (pt(272.0, 255.0), pt(274.0 + pw + 4.0, 255.0)),
        (2.2, CHALK_Y),
    );
    c.text_mid(
        left(txt(22.0, Face::Round), HASHTAG, 274.0 + pw + 30.0, 238.0),
        CHALK_C,
    );
}

fn taped_photo(c: &mut Canvas<'_>, v: &View<'_>) {
    let angle = deg(-3.2);
    let card = Rect::new(68.0, 74.0, 168.0, 186.0);
    let m = rot_at(angle, card.cx(), card.cy());
    let paper = xf(&card.rrect(3.0), m);
    c.shadow(&paper, drop(4.0, 7.0, 10.0, rgba(0x08130F, 0.45)));
    c.fill(&paper, hex(0xF5F1E6));
    let inner = Rect::new(card.x + 11.0, card.y + 11.0, card.w - 22.0, card.w - 22.0);
    let clip = xf(&inner.rrect(2.0), m);
    if let Some(src) = v.photo {
        c.photo(src, &clip, (inner, angle));
    } else {
        c.fill(&clip, hex(0x1E3931));
        chalk_kokoro(
            c,
            pose(inner.cx(), inner.cy() + 6.0, 1.35, angle),
            CHALK_W,
            CHALK_P,
        );
    }
    washi(
        c,
        Tape {
            m: place(card.cx() - 4.0, card.y + 4.0, 1.0, deg(5.0)),
            w: 74.0,
            h: 22.0,
            base: rgba(0xF0DFC2, 0.80),
        },
        |_, _| {},
    );
}

fn rows(c: &mut Canvas<'_>, grid: Rect, v: &View<'_>) {
    let stub_w = 126.0;
    let time_x = grid.x + stub_w + 22.0;
    let right_x = grid.right() - 18.0;
    let pal = slot_pal();
    let spec = Spec {
        st: &ROW,
        inner_w: right_x - time_x,
        avail: grid.h - 8.0,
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
    let mut ry = grid.y + 8.0;
    for (i, cell) in fit.cells.iter().enumerate() {
        if i > 0 {
            chalk_stroke(
                c,
                (pt(grid.x, ry), pt(grid.right(), ry)),
                (1.6, rgba(0xF3F0E4, 0.36)),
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
    day_stub(c, gx + stub_w / 2.0, &cell.d, (cy, cell.h));
    if cell.d.slots.is_empty() {
        chalk_stroke(
            c,
            (pt(ctx.time_x, cy), pt(ctx.time_x + 26.0, cy)),
            (2.4, rgba(0xF3F0E4, 0.36)),
        );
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

fn day_stub(c: &mut Canvas<'_>, cx: f64, d: &Day, at: (f64, f64)) {
    let (cy, rh) = at;
    let dk = (rh / 76.0).min(1.0);
    let wd = weekday(d.date);
    let (n_col, d_col) = match wd {
        6 => (CHALK_C, CHALK_C),
        0 => (CHALK_P, CHALK_P),
        _ => (CHALK_W, CHALK_M),
    };
    let day = format!("{:02}", d.date.day());
    let dow = format!("{} ({})", DOW_EN[wd], DOW_KO[wd]);
    c.text_mid(
        center(txt(40.0 * dk, Face::Round), &day, cx, cy - 11.0 * dk),
        n_col,
    );
    c.text_mid(
        center(txt(15.0 * dk, Face::Round), &dow, cx, cy + 20.0 * dk),
        d_col,
    );
}

fn off_row(c: &mut Canvas<'_>, d: &Day, at: (RowCtx, f64), mark: Rgba) {
    let (ctx, cy) = at;
    chalk_kokoro(
        c,
        pose(ctx.time_x + 20.0, cy + 1.0, 0.46, 0.0),
        CHALK_W,
        CHALK_P,
    );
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
            tracked(16.0, Face::Round, 1.2),
            "HAKUI KOYORI",
            58.0,
            1356.0,
        ),
        CHALK_M,
    );
    c.text_mid(
        right(tracked(17.0, Face::Round, 0.2), updated, 1022.0, 1356.0),
        CHALK_M,
    );
}
