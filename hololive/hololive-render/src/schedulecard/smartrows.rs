use super::Status;
use super::layout::{
    K_MIN, RowStyle, SOFT_MIN, SlotBox, TimeKind, TitleLimits, layout_title, time_label,
};
use super::prepare::{Day, Slot, fit_folded};
use crate::draw::num::float;
use crate::draw::text::{Fonts, Txt};

pub struct Cell {
    pub d: Day,
    pub slots: Vec<SlotBox>,
    pub stack: Vec<bool>,
    pub cap_w: Vec<f64>,
    pub title_xs: Vec<f64>,
    pub h: f64,
    pub content: f64,
}

#[derive(Clone, Copy)]
pub struct Spec<'s> {
    pub st: &'s RowStyle,
    pub inner_w: f64,
    pub avail: f64,
    pub gap: f64,
    pub min_row: f64,
    pub pad: f64,
    pub cap_h_base: f64,
}

pub struct Fit {
    pub cells: Vec<Cell>,
    pub k: f64,
    pub bpw: f64,
}

struct Build {
    cells: Vec<Cell>,
    lines: usize,
    ok: bool,
    bpw: f64,
}

fn slot_cap_w(f: &Fonts<'_>, st: &RowStyle, s: &Slot, k: f64) -> f64 {
    let (label, kind) = time_label(s);
    match kind {
        TimeKind::Plain | TimeKind::Cancelled => f.width(st.time.scaled(k), &label) + 28.0 * k,
        TimeKind::Unsure => f.width(st.pill.scaled(k), &label) + 2.0 * st.cap_pad * k,
        TimeKind::None if s.status == Status::Off => {
            f.width(st.pill.scaled(k), "OFF") + 2.0 * st.cap_pad * k
        }
        TimeKind::None | TimeKind::Changed => 0.0,
    }
}

fn base_pw(f: &Fonts<'_>, days: &[Day], st: &RowStyle, k: f64) -> f64 {
    let mut w = f.width(st.time.scaled(k), "00:00") + 28.0 * k;
    for s in days
        .iter()
        .filter(|d| !d.off())
        .flat_map(|d| d.slots.iter())
    {
        w = w.max(slot_cap_w(f, st, s, k));
    }
    w
}

struct Offset {
    cw: f64,
    tx: f64,
    stacked: bool,
}

fn slot_offset(f: &Fonts<'_>, spec: &Spec<'_>, s: &Slot, kb: (f64, f64)) -> Offset {
    let ((k, bpw), st) = (kb, spec.st);
    let (label, kind) = time_label(s);
    if kind != TimeKind::Changed {
        return Offset {
            cw: bpw,
            tx: bpw + st.gutter * k,
            stacked: false,
        };
    }
    let cw = f.width(st.pill.scaled(k), &label) + 2.0 * st.cap_pad * k;
    let inline_w = spec.inner_w - (cw + st.gutter * k);
    let lim = TitleLimits {
        max_w: inline_w,
        max_main: 1,
        max_sub: 1,
        with_tags: true,
    };
    let tb = layout_title(f, s, (st.main.scaled(k), st.sub.scaled(k)), lim);
    if !tb.cut && tb.main.len() == 1 && tb.sub.is_empty() && !tb.tag_row {
        return Offset {
            cw,
            tx: cw + st.gutter * k,
            stacked: false,
        };
    }
    Offset {
        cw,
        tx: 0.0,
        stacked: true,
    }
}

fn limits(d: &Day, max_w: f64) -> TitleLimits {
    let mut lim = TitleLimits {
        max_w,
        max_main: 2,
        max_sub: 1,
        with_tags: true,
    };
    if d.off() {
        (lim.max_main, lim.max_sub, lim.with_tags) = (1, 0, false);
    } else if d.slots.len() == 1 {
        lim.max_sub = 2;
    }
    lim
}

fn measure_cell(f: &Fonts<'_>, spec: &Spec<'_>, d: &Day, kb: (f64, f64)) -> (Cell, usize, bool) {
    let (k, st) = (kb.0, spec.st);
    let ts: (Txt, Txt) = (st.main.scaled(k), st.sub.scaled(k));
    let mut cell = Cell {
        d: d.clone(),
        slots: Vec::new(),
        stack: Vec::new(),
        cap_w: Vec::new(),
        title_xs: Vec::new(),
        h: 0.0,
        content: 0.0,
    };
    let mut content = st.slot_gap * k * float(d.slots.len().saturating_sub(1));
    let (mut ok, mut lines) = (true, 0);
    for s in &d.slots {
        let off = slot_offset(f, spec, s, kb);
        let tb = layout_title(f, s, ts, limits(d, spec.inner_w - off.tx));
        let sh = if off.stacked {
            spec.cap_h_base * k + 7.0 * k + tb.height()
        } else {
            tb.height().max(st.min_slot * k)
        };
        content += sh;
        lines += tb.main.len();
        ok = ok && (!tb.cut || k <= SOFT_MIN);
        cell.slots.push(SlotBox {
            s: s.clone(),
            tb,
            h: sh,
        });
        cell.stack.push(off.stacked);
        cell.cap_w.push(off.cw);
        cell.title_xs.push(off.tx);
    }
    cell.content = content;
    cell.h = spec.min_row.max(content + 2.0 * spec.pad);
    (cell, lines, ok)
}

fn build(f: &Fonts<'_>, days: &[Day], spec: &Spec<'_>, k: f64) -> Build {
    let bpw = base_pw(f, days, spec.st, k);
    let mut cells = Vec::with_capacity(days.len());
    let mut total = spec.gap * (float(days.len()) - 1.0);
    let (mut ok, mut lines) = (true, 0);
    for d in days {
        let (cell, n, cell_ok) = measure_cell(f, spec, d, (k, bpw));
        total += cell.h;
        lines += n;
        ok = ok && cell_ok;
        cells.push(cell);
    }
    Build {
        cells,
        lines,
        ok: ok && total <= spec.avail,
        bpw,
    }
}

fn fit_scale(f: &Fonts<'_>, days: &[Day], spec: &Spec<'_>, k_max: f64) -> (Fit, bool) {
    let mut base: Option<usize> = None;
    let mut k = k_max;
    loop {
        let l = build(f, days, spec, k);
        let mut ok = l.ok;
        if k > 1.0 {
            let base = *base.get_or_insert_with(|| build(f, days, spec, 1.0).lines);
            ok = ok && l.lines <= base;
        }
        if ok || k <= K_MIN {
            return (
                Fit {
                    cells: l.cells,
                    k,
                    bpw: l.bpw,
                },
                l.ok,
            );
        }
        k -= 0.03;
    }
}

pub fn fit_rows(f: &Fonts<'_>, days: &[Day], spec: &Spec<'_>, k_max: f64) -> Fit {
    let (mut fit, _) = fit_folded(days, |d| fit_scale(f, d, spec, k_max));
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
