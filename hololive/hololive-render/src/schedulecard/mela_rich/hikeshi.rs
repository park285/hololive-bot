use super::{DarkInks, Style, WHITE, dark_title, shimenawa, sparkles, table, top_band};
use crate::draw::canvas::{Canvas, Linear, Medallion, Tint, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Rect, circle, deg, place, pt, rect, xf};
use crate::draw::text::{Face, txt};
use crate::schedulecard::mela::boxes;
use crate::schedulecard::prepare::View;
use crate::schedulecard::shapes::{draw_flame, pose, seigaiha, wafu_cloud_line};
use crate::schedulecard::theme::Background;

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    let (w, h) = (c.w, c.h);
    bg.paint(c, |c| {
        let stops = [stop(0.0, hex(0x132663)), stop(1.0, hex(0x091334))];
        c.fill_linear(
            &rect(0.0, 0.0, w, h),
            &Linear {
                from: pt(0.0, 0.0),
                to: pt(0.0, h),
                stops: &stops,
            },
        );
        c.clip(&rect(0.0, 0.0, w, h), 0.14, |l| {
            seigaiha(
                l,
                Rect::new(0.0, 0.0, w, h),
                (40.0, 1.6),
                (hex(0x0D1E52), hex(0x5EE9F6)),
            );
        });
        c.fill(&rect(0.0, 0.0, 18.0, h), hex(0x0D1B4A));
        c.fill(&rect(18.0, 0.0, 3.0, h), hex(0xF0CA73));
        glows(c, w, h);
        top_band(
            c,
            28.0,
            (hex(0x1B5488), rgba(0xF0CA73, 0.45), 0.9),
            (hex(0xF0CA73), 0.0),
        );
    });
    let (vb, tb) = boxes(c);
    header_b(c, v, vb);
    table(c, tb, (&v.days, &v.updated, h), &style_b());
}

fn glows(c: &mut Canvas<'_>, w: f64, h: f64) {
    c.glow(
        pt(190.0, 175.0),
        320.0,
        Tint {
            v: 0x3FD6F5,
            alpha: 0.34,
        },
    );
    c.glow(
        pt(w - 180.0, 160.0),
        290.0,
        Tint {
            v: 0xFFF08A,
            alpha: 0.18,
        },
    );
    c.glow(
        pt(160.0, h * 0.68),
        340.0,
        Tint {
            v: 0x22B8A8,
            alpha: 0.18,
        },
    );
}

fn header_b(c: &mut Canvas<'_>, v: &View<'_>, vb: Rect) {
    let ink = hex(0x091334);
    shimenawa(
        c,
        (vb.x + 285.0, c.w, 29.0, 18.0),
        [ink, hex(0xFFF3B2), hex(0xD6B456)],
    );
    c.stroke(
        &wafu_cloud_line(vb.right() - 210.0, vb.y + 206.0, 220.0, 56.0),
        2.0,
        rgba(0xF0CA73, 0.32),
    );
    let r = vb.h / 2.0 - 26.0;
    let pcx = vb.x + r + 32.0;
    let cy = vb.cy() + 6.0;
    portrait(c, v, (pcx, cy, r), ink);
    let nx = pcx + r + 42.0;
    let nw = vb.right() - nx - 58.0;
    let inks = DarkInks {
        rim: rgba(0x5EE9F6, 0.52),
        shadow: ink,
        pill_bg: hex(0xFFF18E),
        pill_out: hex(0xF0CA73),
        pill_fg: hex(0x0F2054),
    };
    dark_title(c, v, (pt(nx + nw / 2.0, vb.cy() - 18.0), nw, 100.0), inks);
    fire_stamp(c, vb);
    sparkles(
        c,
        &[
            [vb.right() - 48.0, vb.bottom() - 32.0, 11.0],
            [nx + 18.0, vb.y + 84.0, 10.0],
        ],
        3.6,
        hex(0xFF72BA),
    );
}

fn portrait(c: &mut Canvas<'_>, v: &View<'_>, at: (f64, f64, f64), ink: Rgba) {
    let (pcx, cy, r) = at;
    c.fill(&circle(pcx, cy, r + 13.0), hex(0xF0CA73));
    c.fill(&circle(pcx, cy, r + 6.0), WHITE);
    c.medallion(
        v.photo,
        Medallion {
            cx: pcx,
            cy,
            r,
            angle: 0.0,
            tint: Tint {
                v: 0x62E2F5,
                alpha: 0.48,
            },
        },
    );
    draw_flame(
        c,
        pose(pcx + r * 0.86, cy - r * 0.66, r * 0.66, deg(14.0)),
        ink,
        4.0,
    );
    draw_flame(
        c,
        pose(pcx - r * 0.86, cy + r * 0.62, r * 0.48, deg(-12.0)),
        ink,
        3.5,
    );
}

fn fire_stamp(c: &mut Canvas<'_>, vb: Rect) {
    let sm = place(vb.right() - 38.0, vb.cy() - 16.0, 1.0, deg(-4.5));
    c.fill(
        &xf(&Rect::new(-26.0, -26.0, 52.0, 52.0).rrect(7.0), sm),
        hex(0xD63558),
    );
    c.stroke(
        &xf(&Rect::new(-21.0, -21.0, 42.0, 42.0).rrect(4.5), sm),
        2.0,
        hex(0xFFF3B2),
    );
    c.fill(
        &xf(&c.text_mid_shape(txt(27.0, Face::Fat), "火"), sm),
        hex(0xFFF3B2),
    );
}

fn style_b() -> Style {
    Style {
        cap_shadow: hex(0x050B24),
        cap_outline: hex(0x5EE9F6),
        cap_fill: hex(0x162E70),
        cap_cancel_fill: hex(0x112254),
        cap_inset: rgba(0xF0CA73, 0.34),
        ink: hex(0xF6FDFF),
        sub: hex(0xA9C8EC),
        muted: hex(0x7B96C4),
        tag_fill: hex(0xFFF18E),
        tag_ink: hex(0x0F2054),
        change_fill: hex(0xFF72BA),
        change_ink: hex(0x0F2054),
        group_bg: rgba(0x5EE9F6, 0.12),
        group_stroke: rgba(0xF0CA73, 0.42),
        bracket: hex(0xF0CA73),
        pillar_out: hex(0xF0CA73),
        pillar_in: hex(0x1D4FA8),
        off_bg: hex(0x0F2054),
        off_wave: hex(0x2D5CC4),
        off_pill_bg: hex(0x5EE9F6),
        off_pill_ink: hex(0x0F2054),
        diamond_a: hex(0x2D76D6),
        diamond_b: hex(0x19479C),
        diamond_out: hex(0xF0CA73),
        foot_ink: hex(0xA9C8EC),
        talisman_plate: false,
    }
}
