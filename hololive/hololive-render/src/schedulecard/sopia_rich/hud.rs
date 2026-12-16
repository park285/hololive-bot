use super::ring_grad;
use super::{CYAN, P, Style, WHITE, YELLOW, antenna_pin, table};
use crate::draw::canvas::{Canvas, Linear, Medallion, Tint, drop, stop};
use crate::draw::color::{hex, rgba};
use crate::draw::geom::{Rect, Shape, circle, dash, deg, pt, rect};
use crate::draw::text::{Face, left, tracked};
use crate::schedulecard::layout::{Pill, pill};
use crate::schedulecard::prepare::View;
use crate::schedulecard::shapes::{draw_rocket, draw_saturn, pose};
use crate::schedulecard::sopia::sky;
use crate::schedulecard::theme::Background;

fn stars(c: &mut Canvas<'_>) {
    let mut seed: u32 = 47;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        f64::from(seed >> 8) / f64::from(1u32 << 24)
    };
    let (mut dim, mut bright) = (Shape::default(), Shape::default());
    for _ in 0..288 {
        let x = next() * c.w;
        let y = next() * c.h;
        let r = 0.65 + next() * 1.15;
        let star = circle(x, y, r);
        if !(262.0..=1159.0).contains(&x) || y < 226.0 {
            bright.add(star);
        } else {
            dim.add(star);
        }
    }
    c.fill(&dim, hex(0x453A66));
    c.fill(&bright, hex(0x655984));
}

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    let (w, h) = (c.w, c.h);
    let vb = Rect::new(30.0, 30.0, w - 60.0, 290.0);
    let tb = Rect::new(
        30.0,
        vb.bottom() + 20.0,
        w - 60.0,
        h - 28.0 - vb.bottom() - 20.0,
    );
    bg.paint(c, |c| {
        backdrop_b(c);
        header_frame_b(c, vb);
    });
    let r = vb.h / 2.0 - 34.0;
    let pcx = vb.right() - 44.0 - r;
    avatar_b(c, v, vb, (pcx, r));
    title_b(c, v, vb, (pcx, r));
    table(c, tb, v, &style_b());
}

fn style_b() -> Style {
    Style {
        card_fill: hex(0x22255C),
        card_quiet: hex(0x1A1D4A),
        card_border: hex(0x6D78E0),
        halo_fill: rgba(0x5CEAD8, 0.10),
        halo_stroke: rgba(0x5CEAD8, 0.36),
        node_fill: YELLOW,
        node_ring: CYAN,
        accent_bar: CYAN,
        ink: hex(0xFAF8FF),
        sub: hex(0xC6CAFA),
        muted: hex(0x888CC8),
        time_bg: hex(0x363B85),
        time_fg: YELLOW,
        unsure: CYAN,
        change_bg: YELLOW,
        change_fg: hex(0x1E2054),
        change_ring: CYAN,
        sep: rgba(0x7B84E8, 0.42),
        sep_dot: CYAN,
        foot_ink: hex(0xDBDDFD),
        card_radius: 20.0,
        dark: true,
        hex_badge: false,
        hud_rail: true,
    }
}

fn backdrop_b(c: &mut Canvas<'_>) {
    let (w, h) = (c.w, c.h);
    let stops = [
        stop(0.0, hex(0x14163D)),
        stop(0.55, hex(0x232262)),
        stop(1.0, hex(0x121333)),
    ];
    c.fill_linear(
        &rect(0.0, 0.0, w, h),
        &Linear {
            from: pt(0.0, 0.0),
            to: pt(w, h),
            stops: &stops,
        },
    );
    glows(c, w, h);
    stars(c);
    c.stroke(
        &Rect::new(14.0, 14.0, w - 28.0, h - 28.0).rrect(36.0),
        2.2,
        rgba(0x5CEAD8, 0.42),
    );
    c.stroke_butt(
        &dash(
            &Rect::new(22.0, 22.0, w - 44.0, h - 44.0).rrect(30.0),
            14.0,
            10.0,
        ),
        1.4,
        rgba(0xA9AFF8, 0.32),
    );
}

fn glows(c: &mut Canvas<'_>, w: f64, h: f64) {
    c.glow(
        pt(w * 0.82, 160.0),
        340.0,
        Tint {
            v: 0x4CE6D8,
            alpha: 0.30,
        },
    );
    c.glow(
        pt(140.0, h * 0.56),
        360.0,
        Tint {
            v: 0x8F65FF,
            alpha: 0.26,
        },
    );
    c.glow(
        pt(w * 0.65, h - 60.0),
        320.0,
        Tint {
            v: 0xFFEE58,
            alpha: 0.14,
        },
    );
}

fn header_frame_b(c: &mut Canvas<'_>, vb: Rect) {
    c.shadow(&vb.rrect(40.0), drop(0.0, 8.0, 18.0, rgba(0x07081C, 0.55)));
    c.fill(&vb.rrect(40.0), CYAN);
    c.fill(&vb.inset(3.0).rrect(37.0), hex(0x161945));
    sky(c, vb.inset(7.0));
    c.clip(&vb.inset(7.0).rrect(32.0), 0.12, |l| {
        let mut sl = Shape::default();
        let mut y = vb.y + 12.0;
        while y < vb.bottom() - 12.0 {
            sl.add(rect(vb.x, y, vb.w, 2.0));
            y += 10.0;
        }
        l.fill(&sl, CYAN);
    });
}

fn avatar_b(c: &mut Canvas<'_>, v: &View<'_>, vb: Rect, pr: (f64, f64)) {
    let (pcx, r) = pr;
    let cy = vb.cy();
    ring_grad(
        c,
        pt(pcx, cy),
        r,
        &[
            stop(0.0, CYAN),
            stop(0.55, YELLOW),
            stop(1.0, hex(0xFF7AC6)),
        ],
    );
    c.fill(&circle(pcx, cy, r + 5.0), hex(0x161945));
    c.medallion(
        v.photo,
        Medallion {
            cx: pcx,
            cy,
            r,
            angle: 0.0,
            tint: Tint {
                v: 0x5CEAD8,
                alpha: 0.45,
            },
        },
    );
    antenna_pin(c, pt(pcx - r * 0.76, cy - r * 0.74), 22.0);
    draw_saturn(
        c,
        pose(pcx + r * 0.72, cy + r * 0.70, r * 0.26, deg(-16.0)),
        P.saturn(),
    );
}

const BAR_H: [f64; 5] = [12.0, 22.0, 32.0, 20.0, 14.0];

fn title_b(c: &mut Canvas<'_>, v: &View<'_>, vb: Rect, pr: (f64, f64)) {
    let (pcx, r) = pr;
    let nx = vb.x + 44.0;
    let nw = pcx - r - 56.0 - nx;
    let log = "ORBITAL LOG // WEEKLY";
    pill(
        c,
        Pill {
            x: nx,
            cy: vb.y + 52.0,
            h: 30.0,
            pad: 16.0,
            t: tracked(16.0, Face::XBold, 2.0),
            s: log,
        },
        rgba(0x5CEAD8, 0.22),
        CYAN,
    );
    let name_t =
        c.f.fit_size(tracked(88.0, Face::Round, 1.0), &v.name, (nw, 34.0));
    let shown = c.f.clamp(name_t, &v.name, nw);
    let ns = c.text_shape(left(name_t, &shown, nx, vb.cy() + 6.0 + c.f.mid(name_t)));
    c.stamp(&c.text_outline(&ns, 13.0), (0.0, 0.0), hex(0x121333));
    c.stamp(&c.text_outline(&ns, 7.0), (0.0, 0.0), CYAN);
    c.fill(&ns, YELLOW);
    let per = Pill {
        x: nx,
        cy: vb.bottom() - 54.0,
        h: 44.0,
        pad: 24.0,
        t: tracked(24.0, Face::Round, 1.4),
        s: &v.period,
    };
    let pw = pill(c, per, hex(0x282E7A), WHITE);
    c.stroke(
        &Rect::new(nx, vb.bottom() - 76.0, pw, 44.0).rrect(22.0),
        2.0,
        CYAN,
    );
    for (k, bh) in BAR_H.iter().enumerate() {
        let bx = nx + pw + 22.0 + 12.0 * f64::from(u8::try_from(k).unwrap_or(0));
        c.fill(
            &Rect::new(bx, vb.bottom() - 54.0 - bh / 2.0, 6.0, *bh).rrect(3.0),
            if k == 2 { YELLOW } else { CYAN },
        );
    }
    draw_rocket(
        c,
        pose(pcx - r - 68.0, vb.y + 64.0, 0.88, deg(32.0)),
        hex(0x161945),
    );
}
