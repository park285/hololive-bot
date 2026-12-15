use super::{Style, WHITE, boxes, matoi, shimenawa, sparkles, table, talisman, top_band};
use crate::draw::canvas::{Canvas, Linear, stop};
use crate::draw::color::{hex, rgba};
use crate::draw::geom::{Rect, deg, pt, rect};
use crate::schedulecard::mela::{COLORS, name as mela_name, window};
use crate::schedulecard::prepare::View;
use crate::schedulecard::shapes::{checker, seigaiha, wafu_cloud_line};
use crate::schedulecard::theme::Background;

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    let (w, h) = (c.w, c.h);
    bg.paint(c, |c| {
        let stops = [stop(0.0, hex(0xA9EEF8)), stop(1.0, hex(0x6ED3EE))];
        c.fill_linear(
            &rect(0.0, 0.0, w, h),
            &Linear {
                from: pt(0.0, 0.0),
                to: pt(0.0, h),
                stops: &stops,
            },
        );
        checker(c, Rect::new(0.0, 0.0, w, h), 50.0, rgba(0xFFFFFF, 0.15));
        matoi(c, 92.0, 180.0, rgba(0xFFFFFF, 0.22));
        c.clip(&rect(0.0, h - 210.0, w, 210.0), 0.22, |l| {
            seigaiha(
                l,
                Rect::new(0.0, h - 210.0, w, 210.0),
                (34.0, 2.0),
                (hex(0x2A9FD8), WHITE),
            );
        });
        top_band(
            c,
            30.0,
            (hex(0x86E2DA), rgba(0xFFFFFF, 0.55), 1.0),
            (rgba(0x1B3D92, 0.24), 0.0),
        );
    });
    let (vb, tb) = boxes(c);
    header_a(c, v, vb);
    table(c, tb, (&v.days, &v.updated, h), &style_a());
}

fn header_a(c: &mut Canvas<'_>, v: &View<'_>, vb: Rect) {
    let p = &COLORS;
    shimenawa(
        c,
        (0.0, vb.right() - 295.0, 31.0, 18.0),
        [p.navy, hex(0xF6FDFF), hex(0xB8E5F8)],
    );
    let cloud1 = wafu_cloud_line(vb.x + 130.0, vb.y + 206.0, 220.0, 62.0);
    c.fill(&cloud1, rgba(0xFFFFFF, 0.36));
    c.stroke(&cloud1, 2.0, rgba(0x1B3D92, 0.18));
    let cloud2 = wafu_cloud_line(vb.x + 520.0, vb.y + 92.0, 160.0, 48.0);
    c.fill(&cloud2, rgba(0xFFFFFF, 0.30));
    c.stroke(&cloud2, 1.8, rgba(0x1B3D92, 0.16));
    let r = vb.h / 2.0 - 26.0;
    let pcx = vb.right() - r - 30.0;
    window(c, v.photo, pt(pcx, vb.cy() + 6.0), r);
    talisman(
        c,
        Rect::new(vb.x + 52.0, vb.y + 108.0, 30.0, 50.0),
        deg(-12.0),
        [hex(0xFFF2A6), p.navy, hex(0xDE3D82)],
    );
    let nw = pcx - r - 60.0 - vb.x;
    mela_name(
        c,
        v,
        (pt(vb.x + nw / 2.0 + 24.0, vb.cy() - 18.0), nw - 24.0, 100.0),
    );
    sparkles(
        c,
        &[
            [pcx - r - 38.0, vb.bottom() - 28.0, 11.0],
            [vb.x + nw * 0.88, vb.y + 58.0, 9.0],
        ],
        4.0,
        p.pink,
    );
}

fn style_a() -> Style {
    let p = &COLORS;
    Style {
        cap_shadow: p.cyan_d,
        cap_outline: p.navy,
        cap_fill: p.white,
        cap_cancel_fill: hex(0xEDF5FB),
        cap_inset: hex(0xBFE9F8),
        ink: p.navy,
        sub: p.sub,
        muted: hex(0x6479B8),
        tag_fill: p.cream,
        tag_ink: p.navy,
        change_fill: p.pink,
        change_ink: p.navy,
        group_bg: rgba(0xFFFFFF, 0.28),
        group_stroke: rgba(0x1B3D92, 0.28),
        bracket: p.navy,
        pillar_out: p.navy,
        pillar_in: p.teal,
        off_bg: p.navy,
        off_wave: hex(0x345BBA),
        off_pill_bg: hex(0xA9DCFF),
        off_pill_ink: p.navy,
        diamond_a: hex(0x52D8C8),
        diamond_b: hex(0x27B5A4),
        diamond_out: p.navy,
        foot_ink: p.navy_d,
        talisman_plate: false,
    }
}
