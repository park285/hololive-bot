use hololive_render::draw::canvas::Canvas;
use hololive_render::draw::color::{Rgba, rgba};
use hololive_render::draw::geom::{Affine, Pt, Rect, Shape, dash, xf};
use hololive_render::draw::num::float;
use hololive_render::draw::text::{Fonts, Label, Txt, center, left};

use super::Status;
use super::prepare::{Day, Slot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeKind {
    Plain,
    Unsure,
    Cancelled,
    None,
    Changed,
}

pub fn time_label(s: &Slot) -> (String, TimeKind) {
    if s.status == Status::Off {
        return (String::new(), TimeKind::None);
    }
    if s.status == Status::Cancelled {
        if s.start.is_empty() {
            return (String::new(), TimeKind::None);
        }
        return (s.start.clone(), TimeKind::Cancelled);
    }
    let mut now = s.start.clone();
    if now.is_empty() {
        "미정".clone_into(&mut now);
    } else if s.status == Status::Tentative {
        now.push_str(" ?");
    }
    if !s.from.is_empty() {
        return (format!("{} → {now}", s.from), TimeKind::Changed);
    }
    if s.start.is_empty() || s.status == Status::Tentative {
        return (now, TimeKind::Unsure);
    }
    (now, TimeKind::Plain)
}

pub fn time_column_widths(days: &[Day], measure: impl Fn(&str) -> f64) -> (f64, f64) {
    let mut base = measure("00:00");
    let mut widest = base;
    for slot in days
        .iter()
        .filter(|day| !day.off())
        .flat_map(|day| &day.slots)
    {
        let (label, kind) = time_label(slot);
        if kind == TimeKind::None {
            continue;
        }
        let width = measure(&label);
        widest = widest.max(width);
        if kind != TimeKind::Changed {
            base = base.max(width);
        }
    }
    (base, widest)
}

#[derive(Clone, Debug)]
pub struct TitleBlock {
    pub main: Vec<String>,
    pub inline: String,
    pub sub: Vec<String>,
    pub tags: Vec<String>,
    pub main_t: Txt,
    pub sub_t: Txt,
    pub tag_t: Txt,
    pub main_lh: f64,
    pub sub_lh: f64,
    pub tag_lh: f64,
    pub tag_x: f64,
    pub tag_row: bool,
    pub status: Status,
    pub marked: bool,
    pub cut: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct TitleLimits {
    pub max_w: f64,
    pub max_main: usize,
    pub max_sub: usize,
    pub with_tags: bool,
}

const fn main_line_height(t: Txt) -> f64 {
    t.size * 1.24
}

impl TitleBlock {
    pub fn new(s: &Slot, main_t: Txt, sub_t: Txt) -> Self {
        Self {
            main: Vec::new(),
            inline: String::new(),
            sub: Vec::new(),
            tags: Vec::new(),
            main_t,
            sub_t,
            tag_t: sub_t.scaled(0.8),
            main_lh: main_line_height(main_t),
            sub_lh: sub_t.size * 1.32,
            tag_lh: 0.0,
            tag_x: 0.0,
            tag_row: false,
            status: s.status,
            marked: s.highlight,
            cut: false,
        }
    }

    fn last_line_width(&self, f: &Fonts<'_>) -> f64 {
        if let Some(l) = self.sub.last() {
            return f.width(self.sub_t, l);
        }
        let Some(l) = self.main.last() else {
            return 0.0;
        };
        if !self.inline.is_empty() {
            return f.width(self.main_t, l)
                + self.main_t.size * 0.35
                + f.width(self.sub_t, &self.inline);
        }
        f.width(self.main_t, l)
    }

    pub fn place_chips(&mut self, f: &Fonts<'_>, tags: &[String], max_w: f64) {
        if tags.is_empty() {
            return;
        }
        let lead = self.last_line_width(f) + self.main_t.size * 0.35;
        let inline = fit_chips(f, self.tag_t, tags, max_w - lead);
        if inline.len() == tags.len() {
            self.tags = inline;
            self.tag_x = lead;
            return;
        }
        self.tags = fit_chips(f, self.tag_t, tags, max_w);
        self.tag_x = 0.0;
        self.tag_row = true;
        if !self.tags.is_empty() {
            self.tag_lh = self.tag_t.size * 1.5 + self.sub_t.size * 0.3;
        }
    }

    pub fn height(&self) -> f64 {
        float(self.main.len()) * self.main_lh + float(self.sub.len()) * self.sub_lh + self.tag_lh
    }

    fn struck(&self) -> bool {
        self.status == Status::Cancelled
    }

    fn draw_main_line(&self, c: &mut Canvas<'_>, line: (&str, bool, Pt), inks: (Rgba, Rgba)) {
        let ((l, last, at), (main_col, sub_col)) = (line, inks);
        let (x, cy) = (at.x, at.y);
        let main_mid = c.f.mid(self.main_t);
        let base = cy + main_mid;
        let lw = c.f.width(self.main_t, l);
        let inline = last && !self.inline.is_empty();
        if self.marked {
            let mark_w = if inline {
                lw + (self.main_t.size * 0.35 + c.f.width(self.sub_t, &self.inline))
            } else {
                lw
            };
            c.fill(&mark_band(x, base, mark_w, self.main_t), mark_ink());
        }
        c.text(left(self.main_t, l, x, base), main_col);
        if inline {
            let ix = x + lw + self.main_t.size * 0.35;
            let sub_base = base - main_mid + c.f.mid(self.sub_t);
            c.text(left(self.sub_t, &self.inline, ix, sub_base), sub_col);
        }
        if self.struck() {
            strike(c, Span { x, cy, w: lw }, self.main_t, main_col);
        }
    }

    pub fn draw(&self, c: &mut Canvas<'_>, at: Pt, inks: (Rgba, Rgba)) {
        let sub_col = inks.1;
        let main_col = if self.struck() { sub_col } else { inks.0 };
        let (x, mut y) = (at.x, at.y);
        let mut last_cy = at.y;
        let sub_mid = c.f.mid(self.sub_t);
        for (i, l) in self.main.iter().enumerate() {
            last_cy = y + self.main_lh / 2.0;
            let last = i + 1 == self.main.len();
            self.draw_main_line(c, (l, last, Pt { x, y: last_cy }), (main_col, sub_col));
            y += self.main_lh;
        }
        for l in &self.sub {
            last_cy = y + self.sub_lh / 2.0;
            c.text(left(self.sub_t, l, x, last_cy + sub_mid - 1.0), sub_col);
            y += self.sub_lh;
        }
        if self.tags.is_empty() {
            return;
        }
        let at = if self.tag_row {
            Pt {
                x,
                y: y + self.tag_lh - self.tag_t.size * 0.75,
            }
        } else {
            Pt {
                x: x + self.tag_x,
                y: last_cy,
            }
        };
        draw_chips(c, self.tag_t, &self.tags, (at, sub_col));
    }
}

pub fn layout_title(f: &Fonts<'_>, s: &Slot, ts: (Txt, Txt), lim: TitleLimits) -> TitleBlock {
    let (main_t, sub_t) = ts;
    let mut b = TitleBlock::new(s, main_t, sub_t);
    if !s.sub.is_empty()
        && f.width(main_t, &s.main) + main_t.size * 0.35 + f.width(sub_t, &s.sub) <= lim.max_w
    {
        b.main = vec![s.main.clone()];
        b.inline.clone_from(&s.sub);
    } else {
        (b.main, b.cut) = f.wrap(main_t, &s.main, (lim.max_w, lim.max_main));
        if !s.sub.is_empty() {
            let (sub, cut) = f.wrap(sub_t, &s.sub, (lim.max_w, lim.max_sub));
            b.sub = sub;
            b.cut = b.cut || cut;
        }
    }
    if lim.with_tags {
        b.place_chips(f, &s.tags, lim.max_w);
    }
    b
}

pub fn chip_pad(t: Txt) -> f64 {
    t.size * 0.5
}

pub fn chip_gap(t: Txt) -> f64 {
    t.size * 0.4
}

fn fit_chips(f: &Fonts<'_>, t: Txt, tags: &[String], max_w: f64) -> Vec<String> {
    let mut out = Vec::new();
    let mut x = 0.0;
    for tag in tags {
        let w = f.width(t, tag) + 2.0 * chip_pad(t);
        if x + w > max_w {
            break;
        }
        out.push(tag.clone());
        x += w + chip_gap(t);
    }
    out
}

fn draw_chips(c: &mut Canvas<'_>, t: Txt, tags: &[String], at: (Pt, Rgba)) {
    let (Pt { mut x, y: cy }, col) = at;
    let h = t.size * 1.5;
    for tag in tags {
        let w = c.f.width(t, tag) + 2.0 * chip_pad(t);
        c.stroke(&Rect::new(x, cy - h / 2.0, w, h).rrect(h / 2.0), 1.4, col);
        c.text_mid(center(t, tag, x + w / 2.0, cy), col);
        x += w + chip_gap(t);
    }
}

pub fn mark_ink() -> Rgba {
    rgba(0xFFD43B, 0.62)
}

pub fn mark_band(x: f64, base: f64, w: f64, t: Txt) -> Shape {
    let h = t.size * 0.42;
    Rect::new(x - t.size * 0.12, base - h * 0.72, w + t.size * 0.24, h).rrect(h * 0.3)
}

#[derive(Clone, Copy, Debug)]
pub struct Span {
    pub x: f64,
    pub cy: f64,
    pub w: f64,
}

pub fn strike(c: &mut Canvas<'_>, sp: Span, t: Txt, col: Rgba) {
    let th = (t.size * 0.07).max(1.6);
    c.fill(
        &Rect::new(sp.x - 2.0, sp.cy - th / 2.0, sp.w + 4.0, th).rrect(th / 2.0),
        col,
    );
}

pub fn text_struck(c: &mut Canvas<'_>, l: Label<'_>, col: Rgba) {
    c.text_mid(l, col);
    let w = c.f.width(l.t, l.s);
    strike(c, Span { x: l.x, cy: l.y, w }, l.t, col);
}

#[derive(Clone, Copy, Debug)]
pub struct RowStyle {
    pub main: Txt,
    pub sub: Txt,
    pub time: Txt,
    pub pill: Txt,
    pub cap_pad: f64,
    pub gutter: f64,
    pub min_slot: f64,
    pub slot_gap: f64,
}

impl RowStyle {
    pub fn slots_and_base_height<'a>(&self, day: &'a Day, k: f64) -> (&'a [Slot], f64) {
        if day.off() {
            let line = main_line_height(self.main.scaled(k));
            return (&[], line.max(self.min_slot * k));
        }
        let gaps = day.slots.len().saturating_sub(1);
        (&day.slots, self.slot_gap * k * float(gaps))
    }
}

#[derive(Clone, Debug)]
pub struct SlotBox {
    pub s: Slot,
    pub tb: TitleBlock,
    pub h: f64,
}

#[derive(Clone, Debug, Default)]
pub struct TableFit {
    pub k: f64,
    pub heights: Vec<f64>,
    pub slots: Vec<Vec<SlotBox>>,
    pub totals: Vec<f64>,
    pub time_w: f64,
    pub title_w: f64,
    pub lines: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct TableSpec {
    pub inner_w: f64,
    pub avail: f64,
    pub gap: f64,
    pub min_row: f64,
    pub pad: f64,
    pub k_max: f64,
}

pub const SOFT_MIN: f64 = 0.86;
pub const K_MAX: f64 = 1.24;
pub const K_MIN: f64 = 0.46;
pub const K_FLOOR: f64 = 0.16;
pub const TIGHT_START: f64 = 0.62;

pub fn compact_scale(k: f64) -> f64 {
    if k < SOFT_MIN {
        (k / SOFT_MIN).max(0.25)
    } else {
        1.0
    }
}

#[cfg(test)]
thread_local! {
    pub static FLOOR_MISSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub fn settle_floor(fits: bool) {
    if !fits {
        FLOOR_MISSES.with(|misses| misses.set(misses.get() + 1));
    }
}

#[cfg(not(test))]
pub const fn settle_floor(_: bool) {}

pub fn k_step(k: f64) -> f64 {
    if k > TIGHT_START { 0.03 } else { 0.02 }
}

fn time_col_w(f: &Fonts<'_>, days: &[Day], st: &RowStyle, k: f64) -> f64 {
    let mut w: f64 = 0.0;
    for s in days.iter().flat_map(|d| d.slots.iter()) {
        let (t, kind) = time_label(s);
        match kind {
            TimeKind::Unsure | TimeKind::Changed => {
                w = w.max(f.width(st.pill.scaled(k), &t) + 2.0 * st.cap_pad * k);
            }
            TimeKind::Plain | TimeKind::Cancelled => w = w.max(f.width(st.time.scaled(k), &t)),
            TimeKind::None => {}
        }
    }
    w
}

pub const fn day_limits(d: &Day, title_w: f64, tight: bool) -> TitleLimits {
    let mut lim = TitleLimits {
        max_w: title_w,
        max_main: 2,
        max_sub: 1,
        with_tags: true,
    };
    if d.slots.len() == 1 {
        lim.max_sub = 2;
    } else if tight {
        lim.max_main = 1;
    }
    lim
}

pub struct Table<'d> {
    pub days: &'d [Day],
    pub st: &'d RowStyle,
    pub sp: TableSpec,
}

fn build_table(f: &Fonts<'_>, tb: &Table<'_>, k: f64, tight: bool) -> (TableFit, f64, bool) {
    let (st, sp) = (tb.st, tb.sp);
    let mut t = TableFit {
        k,
        time_w: time_col_w(f, tb.days, st, k),
        ..TableFit::default()
    };
    t.title_w = sp.inner_w - t.time_w - st.gutter * k;
    let mut total = sp.gap * (float(tb.days.len()) - 1.0);
    let mut cut = false;
    for d in tb.days {
        let lim = day_limits(d, t.title_w, tight);
        let (slots, mut h) = st.slots_and_base_height(d, k);
        let mut boxes = Vec::with_capacity(slots.len());
        for s in slots {
            let b = layout_title(f, s, (st.main.scaled(k), st.sub.scaled(k)), lim);
            let sh = b.height().max(st.min_slot * k);
            h += sh;
            cut = cut || b.cut;
            t.lines += b.main.len();
            boxes.push(SlotBox {
                s: s.clone(),
                tb: b,
                h: sh,
            });
        }
        t.slots.push(boxes);
        t.totals.push(h);
        let cs = compact_scale(k);
        let row = (sp.min_row * cs).max(h + 2.0 * sp.pad * cs);
        t.heights.push(row);
        total += row;
    }
    (t, total, cut)
}

pub fn fit_week(f: &Fonts<'_>, days: &[Day], st: &RowStyle, sp: TableSpec) -> TableFit {
    fit_table(f, &Table { days, st, sp })
}

fn spread(mut t: TableFit, total: f64, avail: f64) -> TableFit {
    let n = float(t.heights.len());
    for h in &mut t.heights {
        *h += (avail - total).max(0.0) / n;
    }
    t
}

pub fn fit_table(f: &Fonts<'_>, tb: &Table<'_>) -> TableFit {
    let avail = tb.sp.avail;
    let mut base: Option<usize> = None;
    let mut k = tb.sp.k_max;
    loop {
        let (t, total, cut) = build_table(f, tb, k, false);
        if k > 1.0 {
            let base = *base.get_or_insert_with(|| build_table(f, tb, 1.0, false).0.lines);
            if total <= avail && !cut && t.lines <= base {
                return spread(t, total, avail);
            }
        } else if total <= avail && (!cut || k <= SOFT_MIN) {
            return spread(t, total, avail);
        }
        if k <= K_MIN {
            break;
        }
        k -= k_step(k);
    }
    let mut k = TIGHT_START;
    loop {
        let (t, total, _) = build_table(f, tb, k, true);
        if total <= avail || k <= K_FLOOR {
            settle_floor(total <= avail);
            return spread(t, total, avail);
        }
        k -= 0.02;
    }
}

#[derive(Clone, Copy)]
pub struct OffInks {
    pub main: Rgba,
    pub sub: Rgba,
    pub mark: Rgba,
}

pub struct OffLine {
    pub main: String,
    pub sub: String,
    pub main_t: Txt,
    pub sub_t: Txt,
    pub marked: bool,
}

pub fn layout_off(f: &Fonts<'_>, s: &Slot, ts: (Txt, Txt), max_w: f64) -> OffLine {
    let (main_t, sub_t) = ts;
    let mut l = OffLine {
        main: f.clamp(main_t, &s.main, max_w),
        sub: String::new(),
        main_t,
        sub_t,
        marked: s.highlight,
    };
    let rest = max_w - f.width(main_t, &l.main) - l.gap();
    if s.sub.is_empty() || rest <= 0.0 {
        return l;
    }
    let sub = f.clamp(sub_t, &s.sub, rest);
    if sub == s.sub || sub.chars().count() > 4 {
        l.sub = sub;
    }
    l
}

impl OffLine {
    pub fn gap(&self) -> f64 {
        self.main_t.size * 0.35
    }

    pub fn width(&self, f: &Fonts<'_>) -> f64 {
        let mut w = f.width(self.main_t, &self.main);
        if !self.sub.is_empty() {
            w += self.gap() + f.width(self.sub_t, &self.sub);
        }
        w
    }

    fn labels(&self, f: &Fonts<'_>, at: Pt) -> (Label<'_>, Option<Label<'_>>) {
        let main = left(self.main_t, &self.main, at.x, at.y + f.mid(self.main_t));
        let sub = (!self.sub.is_empty()).then(|| {
            let x = at.x + f.width(self.main_t, &self.main) + self.gap();
            left(self.sub_t, &self.sub, x, at.y + f.mid(self.sub_t))
        });
        (main, sub)
    }

    fn mark_shape(&self, f: &Fonts<'_>, at: Pt) -> Shape {
        mark_band(at.x, at.y + f.mid(self.main_t), self.width(f), self.main_t)
    }

    pub fn draw(&self, c: &mut Canvas<'_>, at: Pt, inks: (Rgba, Rgba)) {
        let (main, sub) = inks;
        self.draw_with_inks(
            c,
            at,
            OffInks {
                main,
                sub,
                mark: mark_ink(),
            },
        );
    }

    pub fn draw_with_inks(&self, c: &mut Canvas<'_>, at: Pt, inks: OffInks) {
        if self.marked {
            c.fill(&self.mark_shape(c.f, at), inks.mark);
        }
        let (main, sub) = self.labels(c.f, at);
        c.text(main, inks.main);
        if let Some(sub) = sub {
            c.text(sub, inks.sub);
        }
    }

    pub fn draw_transformed(
        &self,
        c: &mut Canvas<'_>,
        placement: (Pt, Affine),
        inks: (Rgba, Rgba),
    ) {
        let (at, transform) = placement;
        if self.marked {
            c.fill(&xf(&self.mark_shape(c.f, at), transform), mark_ink());
        }
        let (main, sub) = self.labels(c.f, at);
        c.transformed_text(main, transform, inks.0);
        if let Some(sub) = sub {
            c.transformed_text(sub, transform, inks.1);
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Pill<'s> {
    pub x: f64,
    pub cy: f64,
    pub h: f64,
    pub pad: f64,
    pub t: Txt,
    pub s: &'s str,
}

pub fn pill(c: &mut Canvas<'_>, p: Pill<'_>, bg: Rgba, fg: Rgba) -> f64 {
    let w = c.f.width(p.t, p.s) + p.pad * 2.0;
    c.fill(
        &Rect::new(p.x, p.cy - p.h / 2.0, w, p.h).rrect(p.h / 2.0),
        bg,
    );
    c.text_mid(center(p.t, p.s, p.x + w / 2.0, p.cy), fg);
    w
}

pub struct SlotPaint<'p> {
    pub time_ink: Rgba,
    pub unsure_ink: Rgba,
    pub ink: Rgba,
    pub sub: Rgba,
    pub changed_fill: Rgba,
    pub changed_ink: Rgba,
    pub changed_ring: Rgba,
    pub cap_h: f64,
    pub dash_on: f64,
    pub dash_off: f64,
    pub dash_w: f64,
    pub separator: Option<Separator<'p>>,
}

type Separator<'p> = &'p dyn Fn(&mut Canvas<'_>, f64);

pub struct TableRow<'a> {
    pub st: &'a RowStyle,
    pub fit: &'a TableFit,
    pub i: usize,
    pub time_x: f64,
}

fn draw_time(c: &mut Canvas<'_>, tr: &TableRow<'_>, s: &Slot, at: (f64, &SlotPaint<'_>)) {
    let (scy, sp) = at;
    let (k, time_x, st) = (tr.fit.k, tr.time_x, tr.st);
    let cap_h = sp.cap_h * k;
    let (label, kind) = time_label(s);
    match kind {
        TimeKind::Unsure => {
            let cap_t = st.pill.scaled(k);
            let w = c.f.width(cap_t, &label) + 2.0 * st.cap_pad * k;
            let body = Rect::new(time_x, scy - cap_h / 2.0, w, cap_h).rrect(cap_h / 2.0);
            c.stroke_butt(
                &dash(&body, sp.dash_on, sp.dash_off),
                sp.dash_w,
                sp.unsure_ink,
            );
            c.text_mid(center(cap_t, &label, time_x + w / 2.0, scy), sp.unsure_ink);
        }
        TimeKind::Changed => {
            let cap_t = st.pill.scaled(k);
            if sp.changed_ring.a > 0 {
                let w = c.f.width(cap_t, &label) + 2.0 * st.cap_pad * k;
                let ring = Rect::new(time_x - 2.5, scy - cap_h / 2.0 - 2.5, w + 5.0, cap_h + 5.0);
                c.fill(&ring.rrect(cap_h / 2.0 + 2.5), sp.changed_ring);
            }
            let p = Pill {
                x: time_x,
                cy: scy,
                h: cap_h,
                pad: st.cap_pad * k,
                t: cap_t,
                s: &label,
            };
            pill(c, p, sp.changed_fill, sp.changed_ink);
        }
        TimeKind::Cancelled => text_struck(c, left(st.time.scaled(k), &label, time_x, scy), sp.sub),
        TimeKind::Plain => c.text_mid(left(st.time.scaled(k), &label, time_x, scy), sp.time_ink),
        TimeKind::None => {}
    }
}

pub fn draw_table_slots(c: &mut Canvas<'_>, tr: &TableRow<'_>, mut sy: f64, sp: &SlotPaint<'_>) {
    let k = tr.fit.k;
    let title_x = tr.time_x + tr.fit.time_w + tr.st.gutter * k;
    for (j, sb) in tr.fit.slots[tr.i].iter().enumerate() {
        let scy = sy + sb.h / 2.0;
        if j > 0
            && let Some(sep) = sp.separator
        {
            sep(c, sy - tr.st.slot_gap * k / 2.0);
        }
        draw_time(c, tr, &sb.s, (scy, sp));
        let top = scy - sb.tb.height() / 2.0;
        sb.tb.draw(c, Pt { x: title_x, y: top }, (sp.ink, sp.sub));
        sy += sb.h + tr.st.slot_gap * k;
    }
}
