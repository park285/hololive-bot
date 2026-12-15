use super::{Style, table};
use crate::draw::canvas::{Canvas, Linear, drop, stop};
use crate::draw::color::Rgba;
use crate::draw::color::{hex, rgba};
use crate::draw::geom::{Rect, circle, deg, line, place, pt, rect, xf};
use crate::draw::text::{Face, center, tracked, txt};
use crate::schedulecard::prepare::View;
use crate::schedulecard::shapes::{
    BellInks, EnvelopeStyle, bookmark_ribbon, dots, draw_bell, draw_envelope, draw_leaf_sprig,
    goat_postmark, goat_silhouette, pose,
};
use crate::schedulecard::theme::Background;
use crate::schedulecard::tsuzuri::{COLORS, stamp};

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    let (w, h) = (c.w, c.h);
    let board = Rect::new(24.0, 24.0, w - 48.0, h - 48.0);
    bg.paint(c, |c| {
        uniform_board(c, board);
        c.fill(
            &xf(&goat_silhouette(), place(w * 0.62, h * 0.60, 7.2, 0.0)),
            rgba(0xF0CA73, 0.055),
        );
    });
    let vb = Rect::new(board.x + 24.0, board.y + 24.0, board.w - 48.0, 274.0);
    let tb = Rect::new(
        board.x + 24.0,
        vb.bottom() + 18.0,
        board.w - 48.0,
        board.bottom() - 18.0 - vb.bottom() - 18.0,
    );
    header_c(c, v, vb);
    c.fill(
        &rect(vb.x, vb.bottom() + 4.0, vb.w, 2.0),
        rgba(0xF0CA73, 0.48),
    );
    table(c, tb, v, &style_c());
}

fn style_c() -> Style {
    Style {
        row_fill: hex(0x28223C),
        row_quiet: hex(0x211B31),
        row_border: rgba(0xF0CA73, 0.48),
        sep: rgba(0xF0CA73, 0.30),
        date_bg: hex(0x3A2034),
        date_sat_bg: hex(0x1E3A6E),
        date_sun_bg: hex(0x7A1E30),
        date_ink: UNI_GOLD,
        date_sat_ink: hex(0xA6CEFF),
        date_sun_ink: hex(0xFFD6DE),
        heart: UNI_RED,
        ink: IVORY,
        sub: hex(0xD8C1C6),
        muted: hex(0x9C868D),
        time_bg: hex(0x3C2D4F),
        time_fg: UNI_GOLD,
        unsure: UNI_GOLD,
        change_bg: UNI_RED,
        change_border: UNI_GOLD,
        change_fg: IVORY,
        off_bg: hex(0x36243B),
        off_border: UNI_GOLD,
        off_fg: hex(0xD8C1C6),
        foot_ink: hex(0xE8D4AC),
        foot_box_bg: hex(0x1D172B),
        foot_box_border: rgba(0xF0CA73, 0.55),
        main_face: Face::XBold,
        sub_face: Face::Bold,
        main_size: 34.0,
        sub_size: 22.0,
        dark: true,
        stamp_date: true,
        gold_rivets: true,
    }
}

fn uniform_board(c: &mut Canvas<'_>, board: Rect) {
    let (w, h) = (c.w, c.h);
    let bg = [stop(0.0, hex(0x9E2034)), stop(1.0, hex(0x62111F))];
    c.fill_linear(
        &rect(0.0, 0.0, w, h),
        &Linear {
            from: pt(0.0, 0.0),
            to: pt(w, h),
            stops: &bg,
        },
    );
    dots(
        c,
        Rect::new(0.0, 0.0, w, h),
        (28.0, 2.2),
        rgba(0xF0CA73, 0.16),
    );
    let br = board.rrect(28.0);
    c.shadow(&br, drop(0.0, 8.0, 18.0, rgba(0x000000, 0.5)));
    let fill = [stop(0.0, hex(0x1E2544)), stop(1.0, hex(0x2A1725))];
    c.fill_linear(
        &br,
        &Linear {
            from: pt(0.0, board.y),
            to: pt(0.0, board.bottom()),
            stops: &fill,
        },
    );
    c.stroke(&br, 3.8, UNI_GOLD);
    c.stroke(&board.inset(7.0).rrect(22.0), 1.5, rgba(0xF0CA73, 0.58));
    trim(c, board);
}

fn trim(c: &mut Canvas<'_>, board: Rect) {
    for [cx, cy, dx, dy] in [
        [board.x + 18.0, board.y + 18.0, 1.0, 1.0],
        [board.right() - 18.0, board.y + 18.0, -1.0, 1.0],
        [board.x + 18.0, board.bottom() - 18.0, 1.0, -1.0],
        [board.right() - 18.0, board.bottom() - 18.0, -1.0, -1.0],
    ] {
        c.fill(&circle(cx, cy, 4.0), UNI_GOLD);
        c.stroke(
            &line(&[cx, cy + dy * 24.0, cx, cy, cx + dx * 24.0, cy]),
            2.2,
            rgba(0xF0CA73, 0.72),
        );
    }
    let rb = bookmark_ribbon(Rect::new(board.right() - 96.0, board.y, 52.0, 82.0), 15.0);
    c.shadow(&rb, drop(0.0, 4.0, 6.0, rgba(0x000000, 0.35)));
    c.fill(&rb, UNI_RED);
    c.stroke(&rb, 2.0, UNI_GOLD);
    let env = EnvelopeStyle {
        fill: IVORY,
        ink: UNI_GOLD,
        seal: UNI_RED,
        line_w: 1.4,
    };
    draw_envelope(
        c,
        pose(board.right() - 70.0, board.y + 34.0, 28.0, 0.0),
        env,
    );
}

fn header_c(c: &mut Canvas<'_>, v: &View<'_>, vb: Rect) {
    const SW: f64 = 212.0;
    stamp(c, &COLORS, v.photo, (vb.x + SW / 2.0 + 12.0, vb.cy(), SW));
    let bell = BellInks {
        gold: UNI_GOLD,
        shade: hex(0xB88222),
        ink: hex(0x42141E),
    };
    draw_bell(c, pose(vb.x + SW + 2.0, vb.y + 52.0, 0.58, deg(16.0)), bell);
    let nx = vb.x + SW + 46.0;
    let nw = vb.right() - nx - 118.0;
    let name_t = c.f.fit_size(txt(90.0, Face::Hand), &v.name, (nw, 40.0));
    let shown = c.f.clamp(name_t, &v.name, nw);
    c.text_mid(center(name_t, &shown, nx + nw / 2.0, vb.y + 100.0), IVORY);
    let per_t = tracked(24.0, Face::XBold, 0.8);
    let pw = c.f.width(per_t, &v.period) + 54.0;
    let ry = vb.y + 188.0;
    let band = Rect::new(nx + nw / 2.0 - pw / 2.0, ry - 22.0, pw, 44.0).rrect(6.0);
    c.fill(&band, UNI_RED);
    c.stroke(&band, 2.0, UNI_GOLD);
    c.text_mid(center(per_t, &v.period, nx + nw / 2.0, ry), IVORY);
    draw_leaf_sprig(c, pt(nx + nw / 2.0 - pw / 2.0 - 28.0, ry), true, UNI_GOLD);
    draw_leaf_sprig(c, pt(nx + nw / 2.0 + pw / 2.0 + 28.0, ry), false, UNI_GOLD);
    goat_postmark(
        c,
        pt(vb.right() - 126.0, vb.y + 54.0),
        28.0,
        rgba(0xF0CA73, 0.34),
    );
    let env = EnvelopeStyle {
        fill: IVORY,
        ink: UNI_GOLD,
        seal: UNI_RED,
        line_w: 2.2,
    };
    draw_envelope(
        c,
        pose(vb.right() - 56.0, vb.bottom() - 54.0, 66.0, deg(10.0)),
        env,
    );
}

const UNI_RED: Rgba = hex(0xB82B41);

const UNI_GOLD: Rgba = hex(0xF0CA73);

const IVORY: Rgba = hex(0xFFF8F0);
