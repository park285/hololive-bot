use super::{DarkInks, Style, WHITE, dark_title, table};
use crate::draw::canvas::{Canvas, Linear, Medallion, Tint, drop, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Rect, circle, deg, line, pt, rect};
use crate::schedulecard::prepare::View;
use crate::schedulecard::shapes::{checker, draw_flame, pose, wafu_cloud_line};
use crate::schedulecard::theme::Background;

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    let (w, h) = (c.w, c.h);
    let board = Rect::new(22.0, 22.0, w - 44.0, h - 44.0);
    bg.paint(c, |c| {
        let stops = [
            stop(0.0, hex(0x3B237A)),
            stop(0.48, hex(0x282975)),
            stop(0.52, hex(0x1E7CA8)),
            stop(1.0, hex(0x5CE0EB)),
        ];
        c.fill_linear(
            &rect(0.0, 0.0, w, h),
            &Linear {
                from: pt(0.0, 0.0),
                to: pt(w, h),
                stops: &stops,
            },
        );
        checker(c, Rect::new(0.0, 0.0, w, h), 44.0, rgba(0xFFFFFF, 0.10));
        c.shadow(
            &board.rrect(30.0),
            drop(0.0, 8.0, 16.0, rgba(0x0E0B28, 0.45)),
        );
        c.fill(&board.rrect(30.0), hex(0x18153E));
        c.stroke(&board.rrect(30.0), 4.0, hex(0x66EEFF));
        c.stroke(&board.inset(6.0).rrect(25.0), 1.6, rgba(0xFF72BA, 0.55));
        c.fill(&circle(board.cx(), board.y + 16.0, 6.5), hex(0xFF72BA));
        c.stroke(
            &line(&[
                board.cx() - 110.0,
                board.y,
                board.cx(),
                board.y + 16.0,
                board.cx() + 110.0,
                board.y,
            ]),
            3.4,
            hex(0xFF72BA),
        );
    });
    let vb = Rect::new(board.x + 20.0, board.y + 24.0, board.w - 40.0, 272.0);
    let tb = Rect::new(
        board.x + 20.0,
        vb.bottom() + 18.0,
        board.w - 40.0,
        board.bottom() - 28.0 - vb.bottom() - 18.0,
    );
    header_c(c, v, vb);
    table(c, tb, (&v.days, &v.updated, h - 16.0), &style_c());
}

fn header_c(c: &mut Canvas<'_>, v: &View<'_>, vb: Rect) {
    c.stroke(
        &wafu_cloud_line(vb.x + 220.0, vb.y + 60.0, 240.0, 56.0),
        1.8,
        rgba(0xFF72BA, 0.36),
    );
    c.stroke(
        &wafu_cloud_line(vb.x + 470.0, vb.bottom() - 44.0, 190.0, 44.0),
        1.6,
        rgba(0x66EEFF, 0.36),
    );
    let r = vb.h / 2.0 - 26.0;
    let pcx = vb.right() - r - 28.0;
    let cy = vb.cy();
    portrait(c, v, (pcx, cy, r));
    let nw = pcx - r - 56.0 - vb.x;
    let inks = DarkInks {
        rim: rgba(0xFF72BA, 0.56),
        shadow: hex(0x18153E),
        pill_bg: hex(0x66EEFF),
        pill_out: hex(0xFF72BA),
        pill_fg: hex(0x18153E),
    };
    dark_title(
        c,
        v,
        (pt(vb.x + nw / 2.0 + 12.0, cy - 18.0), nw, 96.0),
        inks,
    );
}

fn portrait(c: &mut Canvas<'_>, v: &View<'_>, at: (f64, f64, f64)) {
    let (pcx, cy, r) = at;
    let stops = [
        stop(0.0, hex(0xFF72BA)),
        stop(0.5, hex(0x946BFF)),
        stop(1.0, hex(0x66EEFF)),
    ];
    c.fill_linear(
        &circle(pcx, cy, r + 13.0),
        &Linear {
            from: pt(pcx - r, cy),
            to: pt(pcx + r, cy),
            stops: &stops,
        },
    );
    c.fill(&circle(pcx, cy, r + 5.0), WHITE);
    c.medallion(
        v.photo,
        Medallion {
            cx: pcx,
            cy,
            r,
            angle: 0.0,
            tint: Tint {
                v: 0x8CEAF6,
                alpha: 0.45,
            },
        },
    );
    draw_flame(
        c,
        pose(pcx - r * 0.86, cy - r * 0.64, r * 0.62, deg(-14.0)),
        hex(0x18153E),
        3.5,
    );
}

fn style_c() -> Style {
    Style {
        cap_shadow: hex(0x0B0924),
        cap_outline: hex(0x9C7CFF),
        cap_fill: hex(0x252059),
        cap_cancel_fill: hex(0x1D1947),
        cap_inset: rgba(0x66EEFF, 0.30),
        ink: hex(0xFAF8FF),
        sub: hex(0xC5C2F0),
        muted: hex(0x8D8AB8),
        tag_fill: hex(0x66EEFF),
        tag_ink: hex(0x18153E),
        change_fill: hex(0xFF72BA),
        change_ink: hex(0x18153E),
        group_bg: rgba(0xFF72BA, 0.14),
        group_stroke: rgba(0xFF72BA, 0.42),
        bracket: hex(0xFF72BA),
        pillar_out: hex(0xFF72BA),
        pillar_in: hex(0x66EEFF),
        off_bg: hex(0x2A1A59),
        off_wave: hex(0x523AA0),
        off_pill_bg: hex(0xFF72BA),
        off_pill_ink: hex(0x18153E),
        diamond_a: Rgba::default(),
        diamond_b: Rgba::default(),
        diamond_out: Rgba::default(),
        foot_ink: hex(0xC5C2F0),
        talisman_plate: true,
    }
}
