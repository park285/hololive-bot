use hololive_render::draw::num::float;
use hololive_render::draw::text::{Fonts, Txt};

use super::card::Status;
use super::layout::{
    Attempt, RowStyle, SOFT_MIN, Spec, TimeKind, TitleBlock, compact_scale, day_limits, fit_scale,
    layout_title, time_label,
};
use super::prepare::{Day, Slot};

pub struct MeasuredSlot<'a> {
    pub s: &'a Slot,
    pub tb: TitleBlock,
    pub h: f64,
    pub cap_w: f64,
}

pub struct Cell<'a> {
    pub d: &'a Day,
    pub slots: Vec<MeasuredSlot<'a>>,
    pub h: f64,
    pub content: f64,
}

pub struct Fit<'a> {
    pub cells: Vec<Cell<'a>>,
    pub k: f64,
    pub time_w: f64,
    pub title_x: f64,
}

fn slot_cap(f: &Fonts<'_>, st: &RowStyle, s: &Slot, k: f64) -> (TimeKind, f64) {
    let (label, kind) = time_label(s);
    let pad = 2.0 * st.cap_pad * k;
    let width = match kind {
        TimeKind::Plain | TimeKind::Cancelled => f.width(st.time.scaled(k), &label) + pad,
        TimeKind::Unsure | TimeKind::Changed => f.width(st.pill.scaled(k), &label) + pad,
        TimeKind::None if s.status == Status::Off => f.width(st.pill.scaled(k), "OFF") + pad,
        TimeKind::None => 0.0,
    };
    (kind, width)
}

fn col_widths(f: &Fonts<'_>, days: &[Day], st: &RowStyle, k: f64) -> (f64, f64) {
    let mut bpw = f.width(st.time.scaled(k), "00:00") + 2.0 * st.cap_pad * k;
    let mut time_w = bpw;
    for s in days
        .iter()
        .filter(|d| !d.off())
        .flat_map(|d| d.slots.iter())
    {
        let (kind, w) = slot_cap(f, st, s, k);
        time_w = time_w.max(w);
        if kind != TimeKind::Changed {
            bpw = bpw.max(w);
        }
    }
    (bpw, time_w)
}

#[derive(Clone, Copy)]
struct State {
    k: f64,
    bpw: f64,
    title_x: f64,
    tight: bool,
}

fn measure_cell<'a>(
    f: &Fonts<'_>,
    spec: &Spec<'_>,
    d: &'a Day,
    state: State,
) -> (Cell<'a>, usize, bool) {
    let (k, st) = (state.k, spec.st);
    let ts: (Txt, Txt) = (st.main.scaled(k), st.sub.scaled(k));
    let lim = day_limits(d, spec.inner_w - state.title_x, state.tight);
    let (row_slots, mut content) = st.slots_and_base_height(d, k);
    let mut slots = Vec::with_capacity(row_slots.len());
    let (mut ok, mut lines) = (true, 0);
    for s in row_slots {
        let tb = layout_title(f, s, ts, lim);
        let sh = tb.height().max(st.min_slot * k);
        content += sh;
        lines += tb.main.len();
        ok = ok && (!tb.cut || k <= SOFT_MIN);
        slots.push(MeasuredSlot {
            s,
            tb,
            h: sh,
            cap_w: slot_cap(f, st, s, k).1.max(state.bpw),
        });
    }
    let cs = compact_scale(k);
    let h = (spec.min_row * cs).max(content + 2.0 * spec.pad * cs);
    (
        Cell {
            d,
            slots,
            h,
            content,
        },
        lines,
        ok,
    )
}

fn build<'a>(
    f: &Fonts<'_>,
    days: &'a [Day],
    spec: &Spec<'_>,
    k: f64,
    tight: bool,
) -> Attempt<Fit<'a>> {
    let (bpw, time_w) = col_widths(f, days, spec.st, k);
    let title_x = time_w + spec.st.gutter * k;
    let state = State {
        k,
        bpw,
        title_x,
        tight,
    };
    let mut cells = Vec::with_capacity(days.len());
    let mut total = spec.gap * (float(days.len()) - 1.0);
    let (mut ok, mut lines) = (true, 0);
    for d in days {
        let (cell, n, cell_ok) = measure_cell(f, spec, d, state);
        total += cell.h;
        lines += n;
        ok = ok && cell_ok;
        cells.push(cell);
    }
    Attempt {
        value: Fit {
            cells,
            k,
            time_w,
            title_x,
        },
        lines,
        fits: ok && total <= spec.avail,
    }
}

pub fn fit_rows<'a>(f: &Fonts<'_>, days: &'a [Day], spec: &Spec<'_>) -> Fit<'a> {
    let (mut fit, _) = fit_scale(|k, tight| build(f, days, spec, k, tight));
    let mut total = spec.gap * (float(fit.cells.len()) - 1.0);
    for c in &fit.cells {
        total += c.h;
    }
    let extra = (spec.avail - total).max(0.0) / float(fit.cells.len());
    for c in &mut fit.cells {
        c.h += extra;
    }
    fit
}
