use super::layout::{
    TimeKind, TitleBlock, TitleLimits, layout_off, layout_title, mark_ink, time_label,
};
use super::prepare::{DOW_KO, Day, Slot, View, fit_folded, weekday};
use super::shapes::{checker, draw_flame, pose, puffy_star, seigaiha, sparkle};
use crate::Photo;
use crate::draw::canvas::{Canvas, Linear, Medallion, Tint, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{
    Affine, Pt, Rect, Shape, circle, dash, deg, mv, place, poly, pt, rect, xf,
};
use crate::draw::num::float;
use crate::draw::text::{Face, Fonts, Txt, right, tracked, txt};
use crate::schedulecard::theme::Background;

pub struct Pal {
    pub navy: Rgba,
    pub navy_d: Rgba,
    pub teal: Rgba,
    pub cyan_d: Rgba,
    pub cream: Rgba,
    pub pink: Rgba,
    pub sub: Rgba,
    pub white: Rgba,
}

pub const COLORS: Pal = Pal {
    navy: hex(0x1B3D92),
    navy_d: hex(0x15307A),
    teal: hex(0x27B5A4),
    cyan_d: hex(0x2A9FD8),
    cream: hex(0xFFF2A6),
    pink: hex(0xFFA3D5),
    sub: hex(0x3F5FB0),
    white: hex(0xFFFFFF),
};

const P: &Pal = &COLORS;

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
        c.clip(&rect(0.0, 0.0, w, 30.0), 1.0, |l| {
            l.fill(&rect(0.0, 0.0, w, 30.0), hex(0x86E2DA));
            checker(l, Rect::new(0.0, 0.0, w, 30.0), 15.0, rgba(0xFFFFFF, 0.55));
        });
        c.fill(&rect(0.0, 30.0, w, 3.0), rgba(0x1B3D92, 0.20));
    });
    let (vb, tb) = boxes(c);
    if c.tall() {
        band(c, vb, v);
    } else {
        column(c, vb, v);
    }
    table(c, tb, &v.days);
    c.text_mid(
        right(
            tracked(19.0, Face::Bold, 0.2),
            &v.updated,
            tb.right() - 4.0,
            h - 27.0,
        ),
        P.navy_d,
    );
}

pub fn boxes(c: &Canvas<'_>) -> (Rect, Rect) {
    let (w, h) = (c.w, c.h);
    if c.tall() {
        let vb = Rect::new(28.0, 46.0, w - 56.0, 290.0);
        return (
            vb,
            Rect::new(
                28.0,
                vb.bottom() + 20.0,
                w - 56.0,
                h - 56.0 - vb.bottom() - 20.0,
            ),
        );
    }
    let vb = Rect::new(w - 28.0 - 372.0, 48.0, 372.0, h - 48.0 - 28.0);
    (
        vb,
        Rect::new(28.0, 52.0, vb.x - 36.0 - 28.0, h - 52.0 - 56.0),
    )
}

fn column(c: &mut Canvas<'_>, vb: Rect, v: &View<'_>) {
    let r = (vb.w / 2.0 - 34.0).min(150.0);
    let pcy = vb.y + 24.0 + r;
    window(c, v.photo, pt(vb.cx(), pcy), r);
    let ny = pcy + r + 74.0;
    name(c, v, (pt(vb.cx(), ny), vb.w - 6.0, 72.0));
    let top = ny + 126.0;
    waves(
        c,
        Rect::new(vb.x + 6.0, top, vb.w - 12.0, vb.bottom() - top),
    );
}

fn band(c: &mut Canvas<'_>, vb: Rect, v: &View<'_>) {
    let r = vb.h / 2.0 - 26.0;
    let pcx = vb.right() - r - 34.0;
    window(c, v.photo, pt(pcx, vb.cy()), r);
    let nw = pcx - r - 60.0 - vb.x;
    name(c, v, (pt(vb.x + nw / 2.0 + 8.0, vb.cy() - 34.0), nw, 104.0));
    for (x, y, r) in [
        (vb.x + 30.0, vb.y + 34.0, 11.0),
        (pcx - r - 34.0, vb.bottom() - 30.0, 10.0),
    ] {
        let sp = sparkle(x, y, r);
        c.stroke(&sp, 4.0, P.white);
        c.fill(&sp, P.pink);
    }
}

pub fn window(c: &mut Canvas<'_>, photo: Option<&Photo>, at: Pt, r: f64) {
    let (cx, cy) = (at.x, at.y);
    c.fill(&circle(cx + 7.0, cy + 8.0, r + 12.0), P.cyan_d);
    c.fill(&circle(cx, cy, r + 12.0), P.navy);
    c.fill(&circle(cx, cy, r + 6.0), P.white);
    c.medallion(
        photo,
        Medallion {
            cx,
            cy,
            r,
            angle: 0.0,
            tint: Tint {
                v: 0xB4F0F8,
                alpha: 0.62,
            },
        },
    );
    draw_flame(
        c,
        pose(cx - r * 0.88, cy - r * 0.66, r * 0.64, deg(-14.0)),
        P.navy,
        4.0,
    );
    draw_flame(
        c,
        pose(cx + r * 0.92, cy + r * 0.62, r * 0.46, deg(12.0)),
        P.navy,
        3.5,
    );
    let sp = sparkle(cx + r * 0.94, cy - r * 0.80, r * 0.09);
    c.stroke(&sp, 4.0, P.white);
    c.fill(&sp, P.pink);
}

pub fn name(c: &mut Canvas<'_>, v: &View<'_>, at: (Pt, f64, f64)) {
    const TILT: f64 = -3.5;
    let (Pt { x: cx, y: cy }, max_w, max_size) = at;
    let name_t = c.f.fit_size(
        tracked(max_size, Face::Fat, 1.0),
        &v.name,
        (max_w - 26.0, 36.0),
    );
    let shown = c.f.clamp(name_t, &v.name, max_w - 26.0);
    let ns = xf(
        &c.text_mid_shape(name_t, &shown),
        place(cx, cy, 1.0, deg(TILT)),
    );
    let no = c.text_outline(&ns, (name_t.size * 0.25).max(13.0));
    c.stamp(&no, (5.0, 6.0), P.cyan_d);
    c.stamp(&no, (0.0, 0.0), P.navy);
    c.fill(&ns, P.white);
    let per_t = tracked(26.0, Face::XBold, 0.8);
    let pw = c.f.width(per_t, &v.period) + 50.0;
    let pm = place(cx + 8.0, cy + name_t.size * 0.5 + 46.0, 1.0, deg(TILT));
    c.fill(
        &xf(
            &Rect::new(-pw / 2.0 + 4.0, -23.0 + 5.0, pw, 46.0).rrect(8.0),
            pm,
        ),
        P.navy_d,
    );
    c.fill(
        &xf(&Rect::new(-pw / 2.0, -23.0, pw, 46.0).rrect(8.0), pm),
        P.navy,
    );
    c.fill(
        &xf(
            &Rect::new(-pw / 2.0 + 3.5, -19.5, pw - 7.0, 39.0).rrect(5.0),
            pm,
        ),
        P.cream,
    );
    c.fill(&xf(&c.text_mid_shape(per_t, &v.period), pm), P.navy);
}

fn waves(c: &mut Canvas<'_>, b: Rect) {
    if b.h < 120.0 {
        return;
    }
    let wh = (b.h * 0.5).min(170.0);
    let wb = Rect::new(b.x, b.bottom() - wh, b.w, wh);
    let fh = ((b.h - wh - 6.0) / 0.88).min(250.0);
    draw_flame(
        c,
        pose(b.cx() - b.w * 0.30, wb.y - fh * 0.12, fh * 0.62, deg(-10.0)),
        P.navy,
        4.0,
    );
    draw_flame(
        c,
        pose(b.cx() + b.w * 0.31, wb.y - fh * 0.16, fh * 0.70, deg(9.0)),
        P.navy,
        4.0,
    );
    draw_flame(c, pose(b.cx(), wb.y - fh * 0.30, fh, 0.0), P.navy, 5.0);
    c.fill(
        &Rect::new(wb.x + 5.0, wb.y + 6.0, wb.w, wb.h).rrect(26.0),
        P.cyan_d,
    );
    c.fill(&wb.rrect(26.0), P.navy_d);
    let inner = wb.inset(4.0).rrect(22.0);
    c.clip(&inner, 1.0, |l| {
        l.fill(&inner, P.navy);
        seigaiha(l, wb, (30.0, 1.8), (P.navy, hex(0x3F66C4)));
    });
    for (sx, sy) in [(0.16, 0.36), (0.84, 0.30), (0.60, 0.74)] {
        c.fill(
            &puffy_star(
                pt(wb.x + wb.w * sx, wb.y + wb.h * sy),
                (11.0, 5.5),
                deg(10.0),
            ),
            hex(0x8FC2FA),
        );
    }
}

pub const PLATE_W: f64 = 124.0;
const MIN_CAP_H: f64 = 40.0;
const MIN_K: f64 = 0.8;
const FIT_ROUNDS: usize = 6;

#[derive(Clone)]
pub struct Rows {
    days: Vec<Day>,
    pub day_units: Vec<f64>,
    pub slot_units: Vec<Vec<f64>>,
    pub pitch: f64,
    pub cap_h: f64,
}

pub fn lines(f: &Fonts<'_>, k_max: f64, days: &[Day], t: Rect) -> (Rows, bool) {
    let mut r = Rows {
        days: days.to_vec(),
        day_units: days.iter().map(|d| float(d.slots.len().max(1))).collect(),
        slot_units: days.iter().map(|d| vec![1.0; d.slots.len()]).collect(),
        pitch: 0.0,
        cap_h: 0.0,
    };
    r.measure(t);
    if r.cap_h < MIN_CAP_H {
        return (r, false);
    }
    for _ in 0..FIT_ROUNDS {
        let mut next = r.clone();
        if !next.grow(f, k_max, t) {
            break;
        }
        next.measure(t);
        if next.cap_h < MIN_CAP_H {
            break;
        }
        r = next;
    }
    (r, true)
}

impl Rows {
    fn measure(&mut self, t: Rect) {
        let mut total = 0.0;
        for u in &self.day_units {
            total += u;
        }
        self.pitch = t.h / total;
        self.cap_h = (self.pitch - 16.0).min(104.0);
    }

    fn grow(&mut self, f: &Fonts<'_>, k_max: f64, t: Rect) -> bool {
        let mut grew = false;
        let unit = UnitSpec {
            k_max,
            t,
            pitch: self.pitch,
            cap_h: self.cap_h,
        };
        let slots = self
            .days
            .iter()
            .enumerate()
            .filter(|(_, d)| !d.off())
            .flat_map(|(i, d)| d.slots.iter().enumerate().map(move |(j, s)| (i, j, s)));
        for (i, j, s) in slots {
            let u = slot_units(f, s, unit);
            if u > self.slot_units[i][j] {
                self.day_units[i] += u - self.slot_units[i][j];
                self.slot_units[i][j] = u;
                grew = true;
            }
        }
        grew
    }
}

#[derive(Clone, Copy)]
struct UnitSpec {
    k_max: f64,
    t: Rect,
    pitch: f64,
    cap_h: f64,
}

#[derive(Clone, Copy)]
struct Fits {
    t: Rect,
    h: f64,
    cap_h: f64,
    k_top: f64,
    k_min: f64,
}

fn slot_units(f: &Fonts<'_>, s: &Slot, u: UnitSpec) -> f64 {
    let cap_h = u.cap_h;
    let k_top = u.k_max.min((cap_h / 84.0).max(1.0));
    if fits(
        f,
        s,
        Fits {
            t: u.t,
            h: cap_h,
            cap_h,
            k_top,
            k_min: MIN_K,
        },
    ) {
        return 1.0;
    }
    let mut h = cap_h + 4.0;
    while h <= 3.0 * cap_h {
        if fits(
            f,
            s,
            Fits {
                t: u.t,
                h,
                cap_h,
                k_top,
                k_min: k_top.min(1.0),
            },
        ) {
            return 1.0 + ((h - cap_h) / u.pitch * 8.0).ceil() / 8.0;
        }
        h += 4.0;
    }
    1.0
}

fn fits(f: &Fonts<'_>, s: &Slot, x: Fits) -> bool {
    let b = Rect::new(x.t.x + PLATE_W + 34.0, 0.0, capsule_w(x.t), x.h);
    let w = b.right() - 66.0 - title_x(f, b, x.cap_h, s);
    let ft = TitleFit {
        w,
        max_h: x.h - 16.0,
        k_top: x.k_top,
        k_min: x.k_min,
        with_tags: true,
    };
    if fit_title(f, s, ft).is_some() {
        return true;
    }
    !s.tags.is_empty()
        && fit_title(
            f,
            s,
            TitleFit {
                with_tags: false,
                ..ft
            },
        )
        .is_some()
}

fn capsule_w(t: Rect) -> f64 {
    t.right() - (t.x + PLATE_W + 34.0)
}

fn table(c: &mut Canvas<'_>, t: Rect, all: &[Day]) {
    let k_max = c.k_max();
    let (rows, days) = fit_folded(all, |d| lines(c.f, k_max, d, t));
    let (pitch, cap_h) = (rows.pitch, rows.cap_h);
    let pcx = t.x + PLATE_W / 2.0;
    let (x0, x1) = (t.x + PLATE_W + 34.0, t.right());
    let mut cys = Vec::with_capacity(days.len());
    let mut row_y = t.y;
    for u in &rows.day_units {
        cys.push(row_y + pitch * u / 2.0);
        row_y += pitch * u;
    }
    let (first, last) = (cys[0], cys[cys.len() - 1]);
    c.fill(&rect(pcx - 11.0, first, 22.0, last - first), P.navy);
    c.fill(&rect(pcx - 6.5, first, 13.0, last - first), P.teal);
    for (i, d) in days.iter().enumerate() {
        let cy = cys[i];
        let block_top = cy - pitch * rows.day_units[i] / 2.0;
        if d.off() {
            off_bar(
                c,
                Rect::new(x0, cy - cap_h / 2.0, x1 - x0, cap_h),
                &d.slots[0],
            );
        } else if d.slots.is_empty() {
            let sh = Rect::new(x0, cy - cap_h / 2.0, x1 - x0, cap_h).rrect(cap_h / 2.0);
            c.fill(&sh, rgba(0xFFFFFF, 0.35));
            c.stroke_butt(&dash(&sh, 9.0, 7.0), 2.4, rgba(0x1B3D92, 0.45));
        } else {
            let mut before = 0.0;
            for (j, s) in d.slots.iter().enumerate() {
                let u = rows.slot_units[i][j];
                let h = cap_h + pitch * (u - 1.0);
                capsule(
                    c,
                    Rect::new(
                        x0,
                        block_top + pitch * (before + u / 2.0) - h / 2.0,
                        x1 - x0,
                        h,
                    ),
                    cap_h,
                    s,
                );
                before += u;
            }
        }
        plate(c, Rect::new(pcx, cy, PLATE_W, cap_h.min(84.0)), d);
    }
}

fn hex6(at: Rect, inset: f64) -> Shape {
    let (cx, cy, w, h) = (at.x, at.y, at.w, at.h);
    let (hw, hh, sl) = (w / 2.0 - inset, h / 2.0 - inset, h * 0.36);
    poly(&[
        cx - hw,
        cy,
        cx - hw + sl,
        cy - hh,
        cx + hw - sl,
        cy - hh,
        cx + hw,
        cy,
        cx + hw - sl,
        cy + hh,
        cx - hw + sl,
        cy + hh,
    ])
}

pub fn plate(c: &mut Canvas<'_>, at: Rect, d: &Day) {
    let (cx, cy, w, h) = (at.x, at.y, at.w, at.h);
    c.fill(&xf(&hex6(at, -3.0), mv(4.0, 5.0)), P.cyan_d);
    c.fill(&hex6(at, -3.0), P.navy);
    c.fill(&hex6(at, 3.0), P.teal);
    c.stroke(&hex6(at, 10.0), 1.8, rgba(0xFFFFFF, 0.85));
    let num_t = txt(h * 0.56, Face::Fat);
    let num = xf(
        &c.text_mid_shape(num_t, &d.date.day().to_string()),
        mv(cx - w * 0.13, cy - 1.0),
    );
    c.stroke(&num, 7.0, P.navy);
    c.fill(&num, P.white);
    let ts = h * 0.40;
    let tm = place(cx + w * 0.27, cy + h * 0.14, 1.0, deg(8.0));
    c.fill(
        &xf(
            &Rect::new(-ts / 2.0 - 3.5, -ts / 2.0 - 3.5, ts + 7.0, ts + 7.0).rrect(7.0),
            tm,
        ),
        P.navy,
    );
    c.fill(
        &xf(&Rect::new(-ts / 2.0, -ts / 2.0, ts, ts).rrect(4.5), tm),
        P.cream,
    );
    c.fill(
        &xf(
            &c.text_mid_shape(txt(ts * 0.68, Face::XBold), DOW_KO[weekday(d.date)]),
            tm,
        ),
        P.navy,
    );
}

fn style(k: f64) -> (Txt, Txt) {
    (txt(37.0 * k, Face::Sign), txt(26.0 * k, Face::Bold))
}

#[derive(Clone, Copy)]
struct TitleFit {
    w: f64,
    max_h: f64,
    k_top: f64,
    k_min: f64,
    with_tags: bool,
}

fn fit_title(f: &Fonts<'_>, s: &Slot, x: TitleFit) -> Option<TitleBlock> {
    let lim = TitleLimits {
        max_w: x.w,
        max_main: 2,
        max_sub: 2,
        with_tags: x.with_tags,
    };
    let base = layout_title(f, s, style(1.0), lim);
    let mut k = x.k_top;
    while k >= x.k_min - 0.001 {
        let tb = layout_title(f, s, style(k), lim);
        let grew = k > 1.0 && tb.main.len() > base.main.len();
        if tb.height() <= x.max_h && !tb.cut && !grew {
            return Some(tb);
        }
        k -= 0.04;
    }
    None
}

pub fn title(f: &Fonts<'_>, s: &Slot, wh: (f64, f64), k_top: f64) -> TitleBlock {
    let (w, max_h) = wh;
    let ft = TitleFit {
        w,
        max_h,
        k_top,
        k_min: MIN_K,
        with_tags: true,
    };
    if let Some(tb) = fit_title(f, s, ft) {
        return tb;
    }
    if !s.tags.is_empty()
        && let Some(tb) = fit_title(
            f,
            s,
            TitleFit {
                with_tags: false,
                ..ft
            },
        )
    {
        return tb;
    }
    let (main_t, sub_t) = style(MIN_K);
    let mut tb = TitleBlock::new(s, main_t, sub_t);
    tb.main = vec![f.clamp(main_t, &s.main, w)];
    let rest = w - f.width(main_t, &s.main) - main_t.size * 0.35;
    if !s.sub.is_empty() && rest > 0.0 {
        let sub = f.clamp(sub_t, &s.sub, rest);
        if sub.chars().count() > 4 {
            tb.inline = sub;
        }
    }
    tb.place_chips(f, &s.tags, w);
    if tb.tag_row {
        (tb.tags, tb.tag_lh) = (Vec::new(), 0.0);
    }
    tb
}

fn capsule(c: &mut Canvas<'_>, b: Rect, cap_h: f64, s: &Slot) {
    let r = b.h / 2.0;
    c.fill(
        &Rect::new(b.x + 5.0, b.y + 6.0, b.w, b.h).rrect(r),
        P.cyan_d,
    );
    c.fill(&b.rrect(r), P.navy);
    c.fill(
        &Rect::new(b.x + 3.5, b.y + 3.5, b.w - 7.0, b.h - 7.0).rrect(r - 3.5),
        P.white,
    );
    c.stroke(
        &Rect::new(b.x + 9.5, b.y + 9.5, b.w - 19.0, b.h - 19.0).rrect(r - 9.5),
        1.8,
        hex(0xBFE9F8),
    );
    draw_flame(
        c,
        pose(
            b.right() - 38.0,
            b.y + 3.0,
            (cap_h * 0.58).min(46.0),
            deg(7.0),
        ),
        P.navy,
        3.0,
    );
    let (label, kind) = time_label(s);
    if kind != TimeKind::None {
        tag(c, b, cap_h, (&label, kind));
    }
    let tx = title_x(c.f, b, cap_h, s);
    let tb = title(
        c.f,
        s,
        (b.right() - 66.0 - tx, b.h - 16.0),
        c.k_max().min((cap_h / 84.0).max(1.0)),
    );
    tb.draw(c, pt(tx, b.cy() - tb.height() / 2.0 - 1.0), (P.navy, P.sub));
}

pub fn tag_size(f: &Fonts<'_>, cap_h: f64, label: &str) -> (Txt, f64) {
    let t = tracked((cap_h * 0.38).min(30.0), Face::XBold, 0.4);
    (t, f.width(t, label) + t.size * 1.15)
}

fn title_x(f: &Fonts<'_>, b: Rect, cap_h: f64, s: &Slot) -> f64 {
    let (label, kind) = time_label(s);
    if kind == TimeKind::None {
        return b.x + b.h / 2.0;
    }
    let (_, tag_w) = tag_size(f, cap_h, &label);
    b.x - 10.0 + tag_w + 18.0
}

fn tag_body(c: &mut Canvas<'_>, tm: Affine, size: (f64, f64), fill: Rgba) {
    let (tag_w, th) = size;
    c.fill(
        &xf(
            &Rect::new(-tag_w / 2.0 + 3.0, -th / 2.0 + 4.0, tag_w, th).rrect(8.0),
            tm,
        ),
        P.navy_d,
    );
    c.fill(
        &xf(
            &Rect::new(-tag_w / 2.0, -th / 2.0, tag_w, th).rrect(8.0),
            tm,
        ),
        P.navy,
    );
    c.fill(
        &xf(
            &Rect::new(-tag_w / 2.0 + 3.5, -th / 2.0 + 3.5, tag_w - 7.0, th - 7.0).rrect(5.0),
            tm,
        ),
        fill,
    );
}

fn tag(c: &mut Canvas<'_>, b: Rect, cap_h: f64, what: (&str, TimeKind)) {
    let (label, kind) = what;
    let (tag_t, tag_w) = tag_size(c.f, cap_h, label);
    let th = tag_t.size * 1.56;
    let tm = place(b.x - 10.0 + tag_w / 2.0, b.cy() - 1.0, 1.0, deg(-3.0));
    let fill = match kind {
        TimeKind::Unsure | TimeKind::Cancelled => P.white,
        TimeKind::Changed => P.pink,
        TimeKind::Plain | TimeKind::None => P.cream,
    };
    let ink = if kind == TimeKind::Cancelled {
        P.sub
    } else {
        P.navy
    };
    tag_body(c, tm, (tag_w, th), fill);
    if kind == TimeKind::Unsure {
        let inset = tag_t.size * 0.23;
        let ring = Rect::new(
            -tag_w / 2.0 + inset,
            -th / 2.0 + inset,
            tag_w - 2.0 * inset,
            th - 2.0 * inset,
        )
        .rrect(3.0);
        c.stroke_butt(&dash(&xf(&ring, tm), 5.0, 4.0), 1.6, P.navy);
    }
    c.fill(&xf(&c.text_mid_shape(tag_t, label), tm), ink);
    if kind == TimeKind::Cancelled {
        let lw = c.f.width(tag_t, label);
        c.fill(
            &xf(
                &Rect::new(-lw / 2.0 - 2.0, -1.0, lw + 4.0, 2.2).rrect(1.1),
                tm,
            ),
            ink,
        );
    }
}

fn off_bar(c: &mut Canvas<'_>, b: Rect, s: &Slot) {
    let r = b.h / 2.0;
    c.fill(
        &Rect::new(b.x + 5.0, b.y + 6.0, b.w, b.h).rrect(r),
        P.cyan_d,
    );
    c.fill(&b.rrect(r), P.navy_d);
    let inner = Rect::new(b.x + 3.5, b.y + 3.5, b.w - 7.0, b.h - 7.0).rrect(r - 3.5);
    c.clip(&inner, 1.0, |l| {
        l.fill(&inner, P.navy);
        seigaiha(l, b, (27.0, 1.7), (P.navy, hex(0x345BBA)));
    });
    for (x, a) in [(b.x + 104.0, -8.0), (b.right() - 104.0, 8.0)] {
        draw_flame(c, pose(x, b.cy() - 2.0, b.h * 0.62, deg(a)), P.white, 2.6);
    }
    let t = tracked((b.h * 0.42).min(30.0), Face::XBold, 3.0);
    let label = layout_off(c.f, s, (t, txt(t.size * 0.72, Face::Bold)), off_text_w(b));
    let lw = label.width(c.f);
    let (tw, th) = (lw + 56.0, t.size * 1.6);
    let tm = place(b.cx(), b.cy(), 1.0, deg(-4.0));
    c.fill(
        &xf(&Rect::new(-tw / 2.0, -th / 2.0, tw, th).rrect(8.0), tm),
        P.white,
    );
    c.fill(
        &xf(
            &Rect::new(-tw / 2.0 + 3.5, -th / 2.0 + 3.5, tw - 7.0, th - 7.0).rrect(5.0),
            tm,
        ),
        hex(0xA9DCFF),
    );
    c.fill(
        &xf(&label.mark_shape(c, pt(-lw / 2.0, 0.0)), tm),
        mark_ink(),
    );
    let (main_s, sub_s) = label.shape(c, pt(-lw / 2.0, 0.0));
    c.fill(&xf(&main_s, tm), P.navy);
    c.fill(&xf(&sub_s, tm), P.sub);
}

pub fn off_text_w(b: Rect) -> f64 {
    b.w - 264.0 - b.h * 0.62
}
