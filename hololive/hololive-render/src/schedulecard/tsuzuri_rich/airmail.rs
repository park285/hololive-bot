use super::{Style, table, wavy_cancel_lines};
use crate::draw::canvas::{Canvas, drop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Rect, Shape, deg, line, poly, pt, rect};
use crate::draw::text::{Face, center, left, tracked, txt};
use crate::schedulecard::prepare::View;
use crate::schedulecard::shapes::{
    BellInks, EnvelopeStyle, draw_bell, draw_envelope, goat_postmark, heart, pose, scallop,
};
use crate::schedulecard::theme::Background;
use crate::schedulecard::tsuzuri::{COLORS, Pal, stamp};

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    let p = &COLORS;
    let board = Rect::new(22.0, 22.0, c.w - 44.0, c.h - 44.0);
    let vb = Rect::new(board.x + 24.0, board.y + 20.0, board.w - 48.0, 266.0);
    let tb = Rect::new(
        board.x + 24.0,
        vb.bottom() + 30.0,
        board.w - 48.0,
        board.bottom() - 18.0 - vb.bottom() - 30.0,
    );
    bg.paint(c, |c| {
        envelope_board(c, board);
        let seal_y = board.y + 280.0;
        let seal = scallop(pt(board.cx(), seal_y), 21.0, 2.2, 14);
        c.shadow(&seal, drop(0.0, 3.0, 5.0, rgba(0x8A2D3B, 0.30)));
        c.fill(&seal, POST_RED);
        c.fill(&heart(board.cx(), seal_y, 8.2), hex(0xFFFFFF));
    });
    header_b(c, p, v, vb);
    table(c, tb, v, &style_b(p));
}

const fn style_b(p: &Pal) -> Style {
    Style {
        row_fill: hex(0xFFFFFF),
        row_quiet: hex(0xF6EFF2),
        row_border: hex(0xD8DCEB),
        sep: hex(0xE0C5CB),
        date_bg: hex(0xFFF6F7),
        date_sat_bg: hex(0xEAF2FF),
        date_sun_bg: hex(0xFFE9EE),
        date_ink: POST_NAVY,
        date_sat_ink: hex(0x2B5FA3),
        date_sun_ink: POST_RED,
        heart: POST_RED,
        ink: hex(0x2A2328),
        sub: hex(0x6D5A62),
        muted: hex(0x96858C),
        time_bg: hex(0xEEF2FA),
        time_fg: POST_NAVY,
        unsure: POST_RED,
        change_bg: hex(0xFDE2E6),
        change_border: POST_RED,
        change_fg: p.burgundy,
        off_bg: hex(0xF9EDF0),
        off_border: p.rose,
        off_fg: hex(0x6D5A62),
        foot_ink: POST_NAVY,
        foot_box_bg: hex(0xFFF8F9),
        foot_box_border: POST_NAVY,
        main_face: Face::XBold,
        sub_face: Face::Bold,
        main_size: 34.0,
        sub_size: 22.0,
        dark: false,
        stamp_date: true,
        gold_rivets: false,
    }
}

fn envelope_board(c: &mut Canvas<'_>, board: Rect) {
    let h = c.h;
    c.tile((56.0, 56.0), stripes);
    let br = board.rrect(22.0);
    c.shadow(&br, drop(0.0, 5.0, 14.0, rgba(0x3B1D24, 0.25)));
    c.fill(&br, hex(0xFFFBF7));
    c.stroke(&br, 2.5, POST_NAVY);
    c.clip(&br, 1.0, |l| {
        let mut g = Shape::default();
        let mut y = 48.0;
        while y < h - 24.0 {
            g.add(rect(board.x, y, board.w, 1.0));
            y += 32.0;
        }
        l.fill(&g, rgba(0xD89EA8, 0.16));
        l.fill(
            &poly(&[
                board.x,
                board.y,
                board.right(),
                board.y,
                board.cx(),
                board.y + 280.0,
            ]),
            rgba(0xF8E3E7, 0.45),
        );
        let flap = line(&[
            board.x,
            board.y,
            board.cx(),
            board.y + 280.0,
            board.right(),
            board.y,
        ]);
        l.stroke(&flap, 2.0, rgba(0xC9384D, 0.30));
    });
}

fn stripes(c: &mut Canvas<'_>) {
    let h = f64::from(c.img.rect.dx()) / c.s;
    let phase = -(c.h % 56.0);
    let square = rect(0.0, 0.0, h, h);
    c.fill(&square, hex(0xFFFBF6));
    c.clip(&square, 0.94, |l| {
        let mut d = phase;
        while d < 2.0 * h {
            l.fill(
                &poly(&[d, 0.0, d + 20.0, 0.0, d - h + 20.0, h, d - h, h]),
                POST_RED,
            );
            l.fill(
                &poly(&[
                    d + 28.0,
                    0.0,
                    d + 48.0,
                    0.0,
                    d - h + 48.0,
                    h,
                    d - h + 28.0,
                    h,
                ]),
                POST_NAVY,
            );
            d += 56.0;
        }
    });
}

fn header_b(c: &mut Canvas<'_>, p: &Pal, v: &View<'_>, vb: Rect) {
    const SW: f64 = 212.0;
    stamp(c, p, v.photo, (vb.right() - SW / 2.0 - 14.0, vb.cy(), SW));
    let bell = BellInks {
        gold: AIR_GOLD,
        shade: hex(0xB88222),
        ink: p.burgundy,
    };
    draw_bell(
        c,
        pose(vb.right() - 12.0, vb.y + 48.0, 0.56, deg(18.0)),
        bell,
    );
    goat_postmark(
        c,
        pt(vb.right() - SW - 84.0, vb.y + 64.0),
        30.0,
        rgba(0x284A8A, 0.30),
    );
    wavy_cancel_lines(
        c,
        pt(vb.right() - SW - 210.0, vb.y + 48.0),
        3,
        rgba(0x284A8A, 0.24),
    );
    let nx = vb.x + 16.0;
    let nw = vb.right() - SW - 120.0 - nx;
    title(c, p, v, (nx, nw, vb.y));
}

fn title(c: &mut Canvas<'_>, p: &Pal, v: &View<'_>, at: (f64, f64, f64)) {
    let (nx, nw, top) = at;
    c.stroke(
        &Rect::new(nx, top + 14.0, 146.0, 30.0).rrect(6.0),
        2.0,
        POST_NAVY,
    );
    c.text_mid(
        center(
            tracked(16.0, Face::XBold, 2.2),
            "AIR MAIL",
            nx + 73.0,
            top + 29.0,
        ),
        POST_NAVY,
    );
    let name_t = c.f.fit_size(txt(84.0, Face::Hand), &v.name, (nw, 40.0));
    let shown = c.f.clamp(name_t, &v.name, nw);
    c.text_mid(left(name_t, &shown, nx, top + 104.0), p.burgundy);
    let per_t = tracked(24.0, Face::XBold, 0.8);
    let pw = c.f.width(per_t, &v.period) + 46.0;
    c.fill(&Rect::new(nx, top + 166.0, pw, 42.0).rrect(21.0), POST_NAVY);
    c.text_mid(
        center(per_t, &v.period, nx + pw / 2.0, top + 187.0),
        hex(0xFFFFFF),
    );
    let env = EnvelopeStyle {
        fill: hex(0xFFFFFF),
        ink: POST_RED,
        seal: POST_RED,
        line_w: 2.0,
    };
    draw_envelope(c, pose(nx + pw + 46.0, top + 187.0, 46.0, deg(-8.0)), env);
}

const POST_RED: Rgba = hex(0xC9384D);

const POST_NAVY: Rgba = hex(0x284A8A);

const AIR_GOLD: Rgba = hex(0xE2AE46);
