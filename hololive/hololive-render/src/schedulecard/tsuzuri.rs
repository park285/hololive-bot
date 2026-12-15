use super::layout::{
    RowStyle, SlotPaint, TableRow, TableSpec, draw_table_slots, fit_week, layout_off,
};
use super::prepare::{DOW_EN, Day, View, weekday};
use super::shapes::{
    EnvelopeStyle, Tape, dots, draw_envelope, heart, perforated, pose, scallop, washi,
};
use crate::Photo;
use crate::draw::canvas::{Canvas, Linear, Medallion, Tint, drop, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{
    Affine, Pt, Rect, Shape, circle, dash, deg, ellipse, line, place, poly, pt, rect, xf,
};
use crate::draw::num::trunc;
use crate::draw::text::{Face, center, right, tracked, txt};
use crate::schedulecard::theme::Background;

pub struct Pal {
    pub bg: Rgba,
    pub page: Rgba,
    pub grid: Rgba,
    pub line: Rgba,
    pub burgundy: Rgba,
    pub ink: Rgba,
    pub sub: Rgba,
    pub red: Rgba,
    pub ribbon: Rgba,
    pub rose: Rgba,
    pub white: Rgba,
}

pub const COLORS: Pal = Pal {
    bg: hex(0xF7D3D6),
    page: hex(0xFFFAF6),
    grid: hex(0xFAEBE7),
    line: hex(0xF1C2C8),
    burgundy: hex(0x8A2D3B),
    ink: hex(0x4B3836),
    sub: hex(0x86655F),
    red: hex(0xD64A5B),
    ribbon: hex(0xC8394D),
    rose: hex(0xF2A0AC),
    white: hex(0xFFFFFF),
};

const PAGE_X: f64 = 46.0;

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    let p = &COLORS;
    let (w, h) = (c.w, c.h);
    bg.paint(c, |c| {
        c.fill(&rect(0.0, 0.0, w, h), p.bg);
        c.clip(&rect(0.0, 0.0, w, h), 1.0, |l| {
            dots(
                l,
                Rect::new(0.0, 0.0, w, h),
                (38.0, 3.4),
                rgba(0xFFFFFF, 0.40),
            );
        });
        page_rings(c, p, |_| {});
    });
    let (vb, tb) = boxes(c);
    if c.tall() {
        let y = vb.bottom() + 2.0;
        c.stroke_butt(
            &dash(&line(&[vb.x, y, vb.right(), y]), 7.0, 7.0),
            2.0,
            p.line,
        );
        band(c, p, vb, v);
    } else {
        let x = vb.right() + 19.0;
        c.stroke_butt(&dash(&line(&[x, 62.0, x, h - 62.0]), 7.0, 7.0), 2.0, p.line);
        column(c, p, vb, v);
    }
    table(c, p, tb, v);
}

pub fn page_rings(c: &mut Canvas<'_>, p: &Pal, extra: impl FnOnce(&mut Canvas<'_>)) {
    let (w, h, px) = (c.w, c.h, PAGE_X);
    let pg = Rect::new(px, 20.0, w - px - 20.0, h - 40.0).rrect(24.0);
    c.shadow(&pg, drop(0.0, 5.0, 14.0, rgba(0xB8606A, 0.30)));
    c.fill(&pg, p.page);
    c.clip(&pg, 1.0, |l| {
        let mut g = Shape::default();
        let mut x = px + 24.0;
        while x < w - 20.0 {
            g.add(rect(x, 20.0, 1.0, h - 40.0));
            x += 24.0;
        }
        let mut y = 44.0;
        while y < h - 20.0 {
            g.add(rect(px, y, w - px - 20.0, 1.0));
            y += 24.0;
        }
        l.fill(&g, p.grid);
        extra(l);
    });
    c.stroke(
        &Rect::new(px + 10.0, 30.0, w - px - 40.0, h - 60.0).rrect(16.0),
        1.6,
        p.line,
    );
    rings(c, px, (20.0, h - 20.0));
}

fn boxes(c: &Canvas<'_>) -> (Rect, Rect) {
    let (w, h, px) = (c.w, c.h, PAGE_X);
    if c.tall() {
        let vb = Rect::new(px + 62.0, 40.0, w - px - 62.0 - 44.0, 296.0);
        return (
            vb,
            Rect::new(
                vb.x,
                vb.bottom() + 12.0,
                vb.w,
                h - 44.0 - vb.bottom() - 12.0,
            ),
        );
    }
    let vb = Rect::new(px + 58.0, 44.0, 372.0, h - 88.0);
    (
        vb,
        Rect::new(
            vb.right() + 38.0,
            44.0,
            w - 46.0 - vb.right() - 38.0,
            h - 88.0,
        ),
    )
}

fn rings(c: &mut Canvas<'_>, x: f64, span: (f64, f64)) {
    let (y0, y1) = span;
    let n = trunc((y1 - y0) / 96.0).max(1);
    let step = (y1 - y0) / f64::from(n);
    for i in 0..n {
        let y = y0 + step * (f64::from(i) + 0.5);
        c.fill(&ellipse(x + 27.0, y, 8.5, 7.5), hex(0xE3B7B3));
        for dy in [-5.5, 5.5] {
            let wire = Rect::new(x - 24.0, y + dy - 3.2, 56.0, 6.4).rrect(3.2);
            c.shadow(&wire, drop(0.0, 1.6, 2.0, rgba(0x7A4B50, 0.28)));
            let stops = [
                stop(0.0, hex(0xEFD7B8)),
                stop(0.5, hex(0xCFA57C)),
                stop(1.0, hex(0xB0855E)),
            ];
            let g = Linear {
                from: pt(0.0, y + dy - 3.2),
                to: pt(0.0, y + dy + 3.2),
                stops: &stops,
            };
            c.fill_linear(&wire, &g);
        }
    }
}

fn column(c: &mut Canvas<'_>, p: &Pal, vb: Rect, v: &View<'_>) {
    const NAME_H: f64 = 150.0;
    let sw = (vb.w - 24.0).min(348.0);
    let sh = sw * 1.13;
    let doodle_s = (vb.h - sh - NAME_H - 60.0).min(250.0);
    let gap = (vb.h - sh - NAME_H - doodle_s) / 3.0;
    let top = vb.y + gap * 0.7;
    stamp(c, p, v.photo, (vb.cx(), top + sh / 2.0, sw));
    name(c, p, v, (pt(vb.cx(), top + sh + gap + 46.0), vb.w, 72.0));
    doodle(
        c,
        p,
        pt(
            vb.cx(),
            top + sh + gap + NAME_H + gap * 0.9 + doodle_s / 2.0,
        ),
        doodle_s,
    );
}

fn band(c: &mut Canvas<'_>, p: &Pal, vb: Rect, v: &View<'_>) {
    const SW: f64 = 228.0;
    stamp(c, p, v.photo, (vb.x + SW / 2.0 + 14.0, vb.cy(), SW));
    let nx = vb.x + SW + 44.0;
    let nw = vb.right() - nx - 110.0;
    name(c, p, v, (pt(nx + nw / 2.0, vb.y + 112.0), nw, 96.0));
    postmark(
        c,
        pt(vb.right() - 52.0, vb.y + 62.0),
        40.0,
        rgba(0x8A2D3B, 0.24),
    );
    let st = EnvelopeStyle {
        fill: p.white,
        ink: hex(0xE08C99),
        seal: p.red,
        line_w: 2.2,
    };
    draw_envelope(
        c,
        pose(vb.right() - 56.0, vb.bottom() - 62.0, 78.0, deg(10.0)),
        st,
    );
    c.fill(&heart(vb.right() - 112.0, vb.bottom() - 110.0, 8.0), p.rose);
}

pub fn name(c: &mut Canvas<'_>, p: &Pal, v: &View<'_>, at: (Pt, f64, f64)) {
    let (Pt { x: cx, y: cy }, max_w, max_size) = at;
    let name_t =
        c.f.fit_size(txt(max_size, Face::Hand), &v.name, (max_w, 34.0));
    let shown = c.f.clamp(name_t, &v.name, max_w);
    c.text_mid(center(name_t, &shown, cx, cy), p.burgundy);
    let nw = max_w.min(c.f.width(name_t, &v.name));
    let uy = cy + name_t.size * 0.56;
    c.stroke_butt(
        &dash(
            &line(&[cx - nw / 2.0 + 18.0, uy, cx + nw / 2.0 - 18.0, uy]),
            7.0,
            6.0,
        ),
        2.4,
        p.rose,
    );
    c.fill(&heart(cx - nw / 2.0 + 2.0, uy, 7.0), p.red);
    c.fill(&heart(cx + nw / 2.0 - 2.0, uy, 7.0), p.red);
    ribbon(c, p, pt(cx, uy + 44.0), &v.period);
}

fn ribbon(c: &mut Canvas<'_>, p: &Pal, at: Pt, period: &str) {
    let (cx, ry) = (at.x, at.y);
    let per_t = tracked(24.0, Face::XBold, 0.8);
    let pw = c.f.width(per_t, period) + 52.0;
    for sg in [-1.0, 1.0] {
        let ex = cx + sg * pw / 2.0;
        let tail = [
            ex - sg * 14.0,
            ry - 13.0,
            ex + sg * 30.0,
            ry - 13.0,
            ex + sg * 18.0,
            ry + 9.0,
            ex + sg * 30.0,
            ry + 31.0,
            ex - sg * 14.0,
            ry + 31.0,
        ];
        c.fill(&poly(&tail), hex(0xE98593));
        c.fill(
            &poly(&[
                ex - sg * 14.0,
                ry + 22.0,
                ex,
                ry + 22.0,
                ex - sg * 14.0,
                ry + 31.0,
            ]),
            p.burgundy,
        );
    }
    let band = Rect::new(cx - pw / 2.0, ry - 22.0, pw, 44.0).rrect(4.0);
    c.shadow(&band, drop(0.0, 2.0, 4.0, rgba(0x8A2D3B, 0.20)));
    c.fill(&band, p.ribbon);
    for dy in [-16.0, 16.0] {
        let l = line(&[cx - pw / 2.0 + 8.0, ry + dy, cx + pw / 2.0 - 8.0, ry + dy]);
        c.stroke_butt(&dash(&l, 4.0, 4.0), 1.2, rgba(0xFFFFFF, 0.55));
    }
    c.text_mid(center(per_t, period, cx, ry), p.white);
}

const TILT: f64 = -3.5;

pub fn stamp(c: &mut Canvas<'_>, p: &Pal, photo: Option<&Photo>, at: (f64, f64, f64)) {
    let (cx, cy, w) = at;
    let h = w * 1.13;
    let m = place(cx, cy, 1.0, deg(TILT));
    let (nx, ny) = (trunc(w / 23.0), trunc(h / 23.0));
    let (ux, uy) = (
        usize::try_from(nx).unwrap_or(0),
        usize::try_from(ny).unwrap_or(0),
    );
    let body = xf(&perforated((w, h), w / f64::from(nx) * 0.27, (ux, uy)), m);
    c.shadow(&body, drop(2.0, 8.0, 12.0, rgba(0x8A2D3B, 0.26)));
    c.fill(&body, p.white);
    let inset = w * 0.075;
    stamp_frame(c, m, (w, h, inset));
    let r = w * 0.35;
    let pc = m.pt(0.0, -h * 0.055);
    c.fill(&scallop(pc, r + 11.0, 3.2, 28), p.white);
    c.fill(&circle(pc.x, pc.y, r + 4.0), p.red);
    let tint = Tint {
        v: 0xF9CDD3,
        alpha: 0.62,
    };
    c.medallion(
        photo,
        Medallion {
            cx: pc.x,
            cy: pc.y,
            r,
            angle: deg(TILT),
            tint,
        },
    );
    stamp_foot(c, p, m, (w, h, inset));
    stamp_tapes(c, m, (w, h));
}

fn stamp_frame(c: &mut Canvas<'_>, m: Affine, size: (f64, f64, f64)) {
    let (w, h, inset) = size;
    c.fill(
        &xf(
            &Rect::new(
                -w / 2.0 + inset,
                -h / 2.0 + inset,
                w - 2.0 * inset,
                h - 2.0 * inset,
            )
            .rrect(4.0),
            m,
        ),
        hex(0xFCE3E6),
    );
    let frame = Rect::new(
        -w / 2.0 + inset + 7.0,
        -h / 2.0 + inset + 7.0,
        w - 2.0 * inset - 14.0,
        h - 2.0 * inset - 14.0,
    );
    c.stroke(&xf(&frame.rrect(2.0), m), 1.4, rgba(0xD64A5B, 0.55));
}

fn stamp_foot(c: &mut Canvas<'_>, p: &Pal, m: Affine, size: (f64, f64, f64)) {
    let (w, h, inset) = size;
    let fy = h / 2.0 - inset - w * 0.085;
    let foot = m.pt(0.0, fy);
    let st = EnvelopeStyle {
        fill: p.white,
        ink: p.red,
        seal: p.red,
        line_w: 1.6,
    };
    draw_envelope(c, pose(foot.x, foot.y, w * 0.11, deg(TILT)), st);
    for (dx, r, col) in [
        (-0.13, 0.02, p.red),
        (0.13, 0.02, p.red),
        (-0.21, 0.014, p.rose),
        (0.21, 0.014, p.rose),
    ] {
        let hp = m.pt(dx * w, fy);
        c.fill(&heart(hp.x, hp.y, w * r), col);
    }
}

fn stamp_tapes(c: &mut Canvas<'_>, m: Affine, size: (f64, f64)) {
    let (w, h) = size;
    let a = m.pt(-w * 0.42, -h * 0.47);
    let ta = Tape {
        m: place(a.x, a.y, 1.0, deg(TILT - 30.0)),
        w: w * 0.40,
        h: w * 0.105,
        base: hex(0xF9BCC7),
    };
    washi(c, ta, |l, tm| {
        polka(l, tm, (rgba(0xFFFFFF, 0.85), w * 0.04, w * 0.0095));
    });
    let b = m.pt(w * 0.44, h * 0.43);
    let tb = Tape {
        m: place(b.x, b.y, 1.0, deg(TILT - 36.0)),
        w: w * 0.34,
        h: w * 0.10,
        base: hex(0xD6ECC0),
    };
    washi(c, tb, |l, tm| {
        gingham(l, tm, (rgba(0xFFFFFF, 0.55), w * 0.036, w * 0.017));
    });
}

pub fn polka(l: &mut Canvas<'_>, m: Affine, spec: (Rgba, f64, f64)) {
    let (col, step, r) = spec;
    let mut s = Shape::default();
    for j in -3..=3i32 {
        for i in -14..=14i32 {
            s.add(circle(
                (f64::from(i) + 0.5 * f64::from(j & 1)) * step,
                f64::from(j) * step * 0.86,
                r,
            ));
        }
    }
    l.fill(&xf(&s, m), col);
}

pub fn gingham(l: &mut Canvas<'_>, m: Affine, spec: (Rgba, f64, f64)) {
    let (col, step, t) = spec;
    let mut s = Shape::default();
    for i in -14..=14i32 {
        s.add(rect(f64::from(i) * step - t / 2.0, -60.0, t, 120.0));
    }
    l.fill(&xf(&s, m), col);
    let mut s = Shape::default();
    for j in -4..=4i32 {
        s.add(rect(-200.0, f64::from(j) * step - t / 2.0, 400.0, t));
    }
    l.fill(&xf(&s, m), col);
}

fn doodle(c: &mut Canvas<'_>, p: &Pal, at: Pt, size: f64) {
    let (cx, cy) = (at.x, at.y);
    postmark(
        c,
        pt(cx - size * 0.40, cy + size * 0.12),
        size * 0.27,
        rgba(0x8A2D3B, 0.24),
    );
    let ew = size * 0.66;
    let at_env = place(cx + size * 0.10, cy + size * 0.04, 1.0, deg(-8.0));
    let env = xf(
        &Rect::new(-ew / 2.0, -ew * 0.34, ew, ew * 0.68).rrect(ew * 0.06),
        at_env,
    );
    c.shadow(&env, drop(2.0, 6.0, 9.0, rgba(0x8A2D3B, 0.20)));
    let st = EnvelopeStyle {
        fill: p.white,
        ink: hex(0xE08C99),
        seal: p.red,
        line_w: 2.6,
    };
    draw_envelope(
        c,
        pose(cx + size * 0.10, cy + size * 0.04, ew, deg(-8.0)),
        st,
    );
    for hh in [
        [0.50, -0.34, 0.058],
        [0.36, -0.44, 0.040],
        [0.58, -0.16, 0.034],
        [-0.44, -0.30, 0.036],
    ] {
        c.fill(
            &heart(cx + size * hh[0], cy + size * hh[1], size * hh[2]),
            p.rose,
        );
    }
}

const fn row_style() -> RowStyle {
    RowStyle {
        main: txt(49.0, Face::Hand),
        sub: txt(32.0, Face::Hand),
        time: tracked(31.0, Face::XBold, 0.2),
        pill: tracked(25.0, Face::XBold, 0.2),
        cap_pad: 15.0,
        gutter: 22.0,
        min_slot: 46.0,
        slot_gap: 14.0,
    }
}

const DATE_W: f64 = 104.0;

fn spec(c: &Canvas<'_>, t: Rect) -> TableSpec {
    TableSpec {
        inner_w: t.w - DATE_W - 12.0 - 14.0,
        avail: t.h - 34.0,
        gap: 0.0,
        min_row: 66.0,
        pad: 9.0,
        k_max: c.k_max(),
    }
}

fn table(c: &mut Canvas<'_>, p: &Pal, t: Rect, v: &View<'_>) {
    let st = row_style();
    let (fit, days) = fit_week(c.f, &v.days, &st, spec(c, t));
    let time_x = t.x + DATE_W + 12.0;
    let mut y = t.y;
    for (i, d) in days.iter().enumerate() {
        let rh = fit.heights[i];
        if i > 0 {
            c.stroke_butt(
                &dash(&line(&[t.x + 6.0, y, t.right() - 6.0, y]), 3.0, 5.0),
                1.8,
                p.line,
            );
        }
        date(
            c,
            p,
            d,
            (t.x + DATE_W / 2.0, y + rh / 2.0, (rh / 104.0).min(1.0)),
        );
        let tr = TableRow {
            st: &st,
            fit: &fit,
            i,
            time_x,
        };
        row(c, p, (&tr, d), (y, rh, t.right()));
        y += rh;
    }
    c.text_mid(
        right(
            tracked(19.0, Face::Bold, 0.2),
            &v.updated,
            t.right() - 4.0,
            t.bottom() - 11.0,
        ),
        p.sub,
    );
}

fn row(c: &mut Canvas<'_>, p: &Pal, at: (&TableRow<'_>, &Day), span: (f64, f64, f64)) {
    let ((tr, d), (y, rh, right_x)) = (at, span);
    let (time_x, fit, st) = (tr.time_x, tr.fit, tr.st);
    if d.slots.is_empty() {
        c.fill(
            &Rect::new(time_x, y + rh / 2.0 - 1.5, 28.0, 3.0).rrect(1.5),
            p.line,
        );
    } else if d.off() {
        c.fill(&heart(time_x + 10.0, y + rh / 2.0, 8.0), p.rose);
        let off = layout_off(
            c.f,
            &d.slots[0],
            (st.main.scaled(fit.k), st.sub.scaled(fit.k)),
            right_x - 10.0 - time_x - 30.0,
        );
        off.draw(c, pt(time_x + 30.0, y + rh / 2.0), (p.sub, p.sub));
    } else {
        let line_ink = p.line;
        let sep = move |c: &mut Canvas<'_>, gy: f64| {
            c.stroke_butt(
                &dash(&line(&[time_x, gy, right_x - 10.0, gy]), 2.0, 6.0),
                1.4,
                line_ink,
            );
        };
        let paint = SlotPaint {
            time_ink: p.burgundy,
            unsure_ink: p.burgundy,
            ink: p.ink,
            sub: p.sub,
            changed_fill: p.ribbon,
            changed_ink: p.white,
            changed_ring: Rgba::default(),
            cap_h: 42.0,
            dash_on: 6.0,
            dash_off: 5.0,
            dash_w: 2.2,
            separator: Some(&sep),
        };
        draw_table_slots(c, tr, y + (rh - fit.totals[tr.i]) / 2.0, &paint);
    }
}

fn date(c: &mut Canvas<'_>, p: &Pal, d: &Day, at: (f64, f64, f64)) {
    let (dcx, cy, dk) = at;
    let wd = weekday(d.date);
    let (dc, hc) = match wd {
        6 => (hex(0x3F7BC8), hex(0x8DB9EC)),
        0 => (hex(0xD8446C), hex(0xF29BB2)),
        _ => (p.burgundy, p.rose),
    };
    c.text_mid(
        center(
            tracked(18.0 * dk, Face::XBold, 1.6),
            DOW_EN[wd],
            dcx,
            cy - 29.0 * dk,
        ),
        dc,
    );
    c.fill(&heart(dcx, cy - 8.0 * dk, 6.0 * dk), hc);
    let day = format!("{:02}", d.date.day());
    c.text_mid(
        center(
            tracked(36.0 * dk, Face::XBold, 0.4),
            &day,
            dcx,
            cy + 21.0 * dk,
        ),
        dc,
    );
}

pub fn postmark(c: &mut Canvas<'_>, at: Pt, r: f64, col: Rgba) {
    c.stroke(&circle(at.x, at.y, r), 2.2, col);
    c.stroke_butt(&dash(&circle(at.x, at.y, r * 0.78), 4.0, 4.0), 1.5, col);
    c.fill(&heart(at.x, at.y + 1.0, r * 0.30), col);
}
