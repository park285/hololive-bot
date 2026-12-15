use super::{PAGE_X, Style, table, wavy_cancel_lines};
use crate::draw::canvas::{Canvas, drop};
use crate::draw::color::{hex, rgba};
use crate::draw::geom::{Rect, dash, deg, line, place, pt, rect, xf};
use crate::draw::text::{Face, tracked, txt};
use crate::schedulecard::prepare::View;
use crate::schedulecard::shapes::{
    BellInks, EnvelopeStyle, bookmark_ribbon, dots, draw_bell, draw_envelope, draw_leaf_sprig,
    goat_postmark, goat_silhouette, heart, pose,
};
use crate::schedulecard::theme::Background;
use crate::schedulecard::tsuzuri::{COLORS, Pal, name as tsuzuri_name, page_rings, stamp};

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    let p = &COLORS;
    let (w, h, px) = (c.w, c.h, PAGE_X);
    let vb = Rect::new(px + 62.0, 40.0, w - px - 62.0 - 44.0, 286.0);
    let tb = Rect::new(
        vb.x,
        vb.bottom() + 14.0,
        vb.w,
        h - 38.0 - vb.bottom() - 14.0,
    );
    bg.paint(c, |c| {
        diary(c, p);
        let y = vb.bottom() + 2.0;
        c.stroke_butt(
            &dash(&line(&[vb.x, y, vb.right(), y]), 7.0, 7.0),
            2.0,
            p.line,
        );
    });
    header_a(c, p, v, vb);
    table(c, tb, v, &style_a(p));
}

const fn style_a(p: &Pal) -> Style {
    Style {
        row_fill: hex(0xFFFFFF),
        row_quiet: hex(0xFDF1F3),
        row_border: hex(0xF1C2C8),
        sep: hex(0xF1C2C8),
        date_bg: hex(0xFFF3F5),
        date_sat_bg: hex(0xEDF5FF),
        date_sun_bg: hex(0xFFEBF0),
        date_ink: p.burgundy,
        date_sat_ink: hex(0x3674C4),
        date_sun_ink: hex(0xD63B63),
        heart: p.rose,
        ink: p.ink,
        sub: p.sub,
        muted: hex(0x9E837E),
        time_bg: hex(0xFBE9EC),
        time_fg: p.burgundy,
        unsure: p.burgundy,
        change_bg: hex(0xFBE0E5),
        change_border: p.ribbon,
        change_fg: p.burgundy,
        off_bg: hex(0xFDF1F3),
        off_border: p.rose,
        off_fg: p.sub,
        foot_ink: p.sub,
        foot_box_bg: hex(0xFFFFFF),
        foot_box_border: p.rose,
        main_face: Face::Hand,
        sub_face: Face::Bold,
        main_size: 42.0,
        sub_size: 20.5,
        dark: false,
        stamp_date: false,
        gold_rivets: false,
    }
}

fn diary(c: &mut Canvas<'_>, p: &Pal) {
    let (w, h) = (c.w, c.h);
    c.fill(&rect(0.0, 0.0, w, h), p.bg);
    dots(
        c,
        Rect::new(0.0, 0.0, w, h),
        (38.0, 3.4),
        rgba(0xFFFFFF, 0.45),
    );
    page_rings(c, p, |l| {
        l.fill(
            &xf(&goat_silhouette(), place(w * 0.60, h * 0.60, 7.2, 0.0)),
            rgba(0xD64A5B, 0.045),
        );
    });
    let rb = bookmark_ribbon(Rect::new(w - 98.0, 20.0, 56.0, 86.0), 16.0);
    c.shadow(&rb, drop(0.0, 3.0, 5.0, rgba(0x8A2D3B, 0.22)));
    c.fill(&rb, p.ribbon);
    for x in [w - 92.0, w - 48.0] {
        c.stroke_butt(
            &dash(&line(&[x, 24.0, x, 98.0]), 3.5, 3.5),
            1.3,
            rgba(0xFFFFFF, 0.55),
        );
    }
    let env = EnvelopeStyle {
        fill: p.white,
        ink: p.ribbon,
        seal: p.ribbon,
        line_w: 1.5,
    };
    draw_envelope(c, pose(w - 70.0, 56.0, 32.0, 0.0), env);
}

fn header_a(c: &mut Canvas<'_>, p: &Pal, v: &View<'_>, vb: Rect) {
    const SW: f64 = 220.0;
    stamp(c, p, v.photo, (vb.x + SW / 2.0 + 12.0, vb.cy(), SW));
    let bell = BellInks {
        gold: hex(0xE8BA54),
        shade: hex(0xB88222),
        ink: p.burgundy,
    };
    draw_bell(c, pose(vb.x + SW + 2.0, vb.y + 54.0, 0.56, deg(16.0)), bell);
    let nx = vb.x + SW + 44.0;
    let nw = vb.right() - nx - 122.0;
    tsuzuri_name(c, p, v, (pt(nx + nw / 2.0, vb.y + 108.0), nw, 94.0));
    let pw = c.f.width(tracked(24.0, Face::XBold, 0.8), &v.period) + 52.0;
    let name_t = c.f.fit_size(txt(94.0, Face::Hand), &v.name, (nw, 34.0));
    let ry = vb.y + 108.0 + name_t.size * 0.56 + 44.0;
    draw_leaf_sprig(
        c,
        pt(nx + nw / 2.0 - pw / 2.0 - 34.0, ry + 4.0),
        true,
        p.rose,
    );
    draw_leaf_sprig(
        c,
        pt(nx + nw / 2.0 + pw / 2.0 + 34.0, ry + 4.0),
        false,
        p.rose,
    );
    goat_postmark(
        c,
        pt(vb.right() - 156.0, vb.y + 58.0),
        30.0,
        rgba(0x8A2D3B, 0.25),
    );
    wavy_cancel_lines(
        c,
        pt(vb.right() - 260.0, vb.y + 44.0),
        3,
        rgba(0x8A2D3B, 0.16),
    );
    let env = EnvelopeStyle {
        fill: p.white,
        ink: hex(0xE08C99),
        seal: p.red,
        line_w: 2.2,
    };
    draw_envelope(
        c,
        pose(vb.right() - 54.0, vb.bottom() - 54.0, 70.0, deg(10.0)),
        env,
    );
    c.fill(&heart(vb.right() - 104.0, vb.bottom() - 100.0, 7.5), p.rose);
}
