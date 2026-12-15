use super::ring_grad;
use super::{P, Style, WHITE, antenna_pin, signal_bars, table};
use crate::draw::canvas::{Canvas, Linear, Medallion, Tint, drop, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Rect, circle, deg, poly, pt, rect};
use crate::draw::text::{Face, tracked};
use crate::schedulecard::prepare::View;
use crate::schedulecard::shapes::{dots, draw_rocket, draw_saturn, pose, puffy_star, stripes};
use crate::schedulecard::sopia::name as sopia_name;
use crate::schedulecard::theme::Background;

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    let (w, h) = (c.w, c.h);
    let board = Rect::new(26.0, 26.0, w - 52.0, h - 52.0);
    let vb = Rect::new(board.x + 20.0, board.y + 24.0, board.w - 40.0, 268.0);
    let tb = Rect::new(
        board.x + 20.0,
        vb.bottom() + 18.0,
        board.w - 40.0,
        board.bottom() - 18.0 - vb.bottom() - 18.0,
    );
    bg.paint(c, |c| {
        backdrop_c(c, board);
        c.fill(&vb.rrect(24.0), POP_COBALT);
        c.clip(&vb.rrect(24.0), 0.18, |l| dots(l, vb, (18.0, 3.0), WHITE));
        c.stroke(&vb.rrect(24.0), 3.4, POP_NAVY);
    });
    header_c(c, v, vb);
    table(c, tb, v, &style_c());
}

fn style_c() -> Style {
    Style {
        card_fill: WHITE,
        card_quiet: hex(0xE9ECFF),
        card_border: POP_NAVY,
        halo_fill: rgba(0x4CE6D8, 0.24),
        halo_stroke: rgba(0x2843C8, 0.50),
        node_fill: POP_YEL,
        node_ring: POP_NAVY,
        accent_bar: Rgba::default(),
        ink: POP_NAVY,
        sub: hex(0x4A559E),
        muted: hex(0x7C84BA),
        time_bg: POP_COBALT,
        time_fg: WHITE,
        unsure: POP_COBALT,
        change_bg: POP_YEL,
        change_fg: POP_NAVY,
        change_ring: POP_NAVY,
        sep: rgba(0x2843C8, 0.36),
        sep_dot: POP_PINK,
        foot_ink: POP_NAVY,
        card_radius: 16.0,
        dark: false,
        hex_badge: true,
        hud_rail: false,
    }
}

fn backdrop_c(c: &mut Canvas<'_>, board: Rect) {
    let (w, h) = (c.w, c.h);
    let stops = [stop(0.0, hex(0x2B44CC)), stop(1.0, hex(0x1A257E))];
    c.fill_linear(
        &rect(0.0, 0.0, w, h),
        &Linear {
            from: pt(0.0, 0.0),
            to: pt(w, h),
            stops: &stops,
        },
    );
    dots(
        c,
        Rect::new(0.0, 0.0, w, h),
        (24.0, 3.2),
        rgba(0xFFFFFF, 0.12),
    );
    c.fill(&poly(&[0.0, 0.0, 290.0, 0.0, 0.0, 230.0]), POP_YEL);
    c.fill(&poly(&[w, h, w - 200.0, h, w, h - 160.0]), POP_CYAN);
    c.fill(&poly(&[w, 0.0, w - 190.0, 0.0, w, 170.0]), POP_PINK);
    let br = board.rrect(28.0);
    c.shadow(&br, drop(0.0, 8.0, 18.0, rgba(0x0B1040, 0.48)));
    c.fill(&br, hex(0xF7F8FF));
    c.stroke(&br, 4.2, POP_NAVY);
    let tape = Rect::new(board.cx() - 180.0, board.y + 4.0, 360.0, 12.0);
    c.clip(&tape.shape(), 1.0, |l| {
        l.fill(&tape.shape(), POP_YEL);
        stripes(l, tape, (10.0, 10.0, deg(38.0)), POP_COBALT);
    });
}

fn header_c(c: &mut Canvas<'_>, v: &View<'_>, vb: Rect) {
    let r = vb.h / 2.0 - 28.0;
    let pcx = vb.x + 36.0 + r;
    let cy = vb.cy();
    portrait(c, v, (pcx, cy, r));
    let nx = pcx + r + 38.0;
    let nw = vb.right() - 138.0 - nx;
    sopia_name(c, v, (pt(nx + nw / 2.0, cy - 26.0), nw, 86.0));
    let pw = c.f.width(tracked(25.0, Face::Round, 1.4), &v.period) + 84.0;
    let name_t =
        c.f.fit_size(tracked(86.0, Face::Round, 1.0), &v.name, (nw - 18.0, 34.0));
    signal_bars(
        c,
        pt(nx + nw / 2.0, cy - 26.0 + name_t.size * 0.5 + 42.0),
        pw,
        (POP_CYAN, POP_NAVY),
    );
    draw_rocket(
        c,
        pose(vb.right() - 78.0, cy + 6.0, 1.15, deg(28.0)),
        POP_NAVY,
    );
    P.sticker(
        c,
        &puffy_star(pt(vb.right() - 132.0, vb.y + 42.0), (14.0, 7.0), deg(-12.0)),
        POP_YEL,
    );
}

fn portrait(c: &mut Canvas<'_>, v: &View<'_>, at: (f64, f64, f64)) {
    let (pcx, cy, r) = at;
    ring_grad(
        c,
        pt(pcx, cy),
        r,
        &[stop(0.0, POP_CYAN), stop(0.5, POP_YEL), stop(1.0, POP_PINK)],
    );
    c.fill(&circle(pcx, cy, r + 6.0), WHITE);
    c.medallion(
        v.photo,
        Medallion {
            cx: pcx,
            cy,
            r,
            angle: 0.0,
            tint: Tint {
                v: 0xC8D2FF,
                alpha: 0.50,
            },
        },
    );
    antenna_pin(c, pt(pcx + r * 0.76, cy - r * 0.74), 20.0);
    draw_saturn(
        c,
        pose(pcx - r * 0.78, cy + r * 0.70, r * 0.26, deg(-18.0)),
        P.saturn(),
    );
}

const POP_COBALT: Rgba = hex(0x2843C8);

const POP_NAVY: Rgba = hex(0x162270);

const POP_YEL: Rgba = hex(0xFFE840);

const POP_CYAN: Rgba = hex(0x4CE6D8);

const POP_PINK: Rgba = hex(0xFF7AC6);
