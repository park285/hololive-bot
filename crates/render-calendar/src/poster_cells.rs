use hololive_render::draw::canvas::Canvas;
use hololive_render::draw::color::{Rgba, hex};
use hololive_render::draw::geom::{Rect, rect};
use hololive_render::draw::num::float;
use hololive_render::draw::text::{Face, center, left, right, tracked, txt};

use super::gfx::{clamp, photo_focus, stroke_inset_rect};
use super::layout::{POSTER_COL_W, POSTER_GRID_X, Poster};
use super::model::{ByDay, Celebrant, Spec, initial, shared_group_info};
use super::palette::{
    spot_color,
    tokens::{Palette, PortraitFrame},
};

pub struct Sheet<'a, 'p> {
    pub spec: &'a Spec<'p>,
    pub lay: &'a Poster,
    pub p: &'a Palette,
    pub by_day: &'a ByDay<'a, 'p>,
}

impl Sheet<'_, '_> {
    pub const fn has_entries(&self) -> bool {
        !self.spec.entries.is_empty()
    }

    pub const fn active_days(&self) -> usize {
        self.by_day.len()
    }

    pub fn cells_top(&self) -> f64 {
        self.lay.grid_top() + self.lay.dow_h
    }
}

pub fn column_x(col: i32) -> f64 {
    POSTER_GRID_X + f64::from(col) * POSTER_COL_W
}

const WHITE: Rgba = hex(0xFFFFFF);

#[derive(Clone, Copy)]
struct Cell<'a, 'p> {
    cb: Rect,
    day: i32,
    col: i32,
    list: &'a [&'a Celebrant<'p>],
}

pub fn active_cells(c: &mut Canvas<'_>, sh: &Sheet<'_, '_>) {
    let lay = sh.lay;
    let cal = lay.cal;
    for wk in 0..cal.weeks {
        let ry = sh.cells_top() + f64::from(wk) * lay.row_h;
        for col in 0..7 {
            let day = cal.day_at(wk, col);
            if day < 1 || day > cal.days {
                continue;
            }
            let Some(list) = sh.by_day.get(&day).filter(|l| !l.is_empty()) else {
                continue;
            };
            let slot = Rect::new(column_x(col), ry, POSTER_COL_W, lay.row_h);
            active_cell(
                c,
                sh,
                slot,
                &Cell {
                    cb: slot,
                    day,
                    col,
                    list,
                },
            );
        }
    }
}

fn cell_box(slot: Rect, col: i32, cream_cards: bool) -> Rect {
    let pad = if cream_cards { 2.5 } else { 2.0 };
    let pad_l = if col == 0 { 3.0 } else { pad };
    let pad_r = if col == 6 { 3.0 } else { pad };
    Rect::new(
        slot.x + pad_l,
        slot.y + pad,
        slot.w - pad_l - pad_r,
        slot.h - 2.0 * pad,
    )
}

fn active_cell(c: &mut Canvas<'_>, sh: &Sheet<'_, '_>, base: Rect, at: &Cell<'_, '_>) {
    let p = sh.p;
    c.fill(&base.shape(), p.board_paper);
    let cb = cell_box(base, at.col, p.cream_cards);
    let head_h = 27.0;
    let cap_h = if p.cream_cards { 47.0 } else { 45.0 };
    let photo_h = 52f64.max(cb.h - head_h - cap_h);
    let cap_y = cb.y + head_h + photo_h;
    c.fill(&cb.shape(), p.active_body_bg);
    c.fill(&rect(cb.x, cb.y, cb.w, head_h), p.active_head_bg);
    let e0 = at.list[0];
    let spot = spot_color(e0.hue, e0.chromatic, p.obi_primary, p.card_spot);
    let cell = Cell { cb, ..*at };
    header(c, sh, &cell, head_h);
    let zone = Rect::new(cb.x, cb.y + head_h, cb.w, photo_h);
    photo_zone(c, p, zone, cell.list, spot);
    let cap = Rect::new(cb.x, cap_y, cb.w, cb.bottom() - cap_y);
    nameplate(c, sh, &cell, cap, spot);
}

fn day_number(c: &mut Canvas<'_>, p: &Palette, cell: &Cell<'_, '_>, head_h: f64) {
    let cb = cell.cb;
    let label = cell.day.to_string();
    if let Some(tab) = p.date_tab {
        let blk = Rect::new(cb.x, cb.y, 36.0, head_h);
        c.fill(&blk.shape(), tab.bg);
        let t = tracked(17.5, Face::Impact, -0.4);
        c.text_mid(center(t, &label, blk.cx(), blk.cy() + 0.5), tab.fg);
        return;
    }
    if let Some(rule) = p.top_rule {
        c.fill(&rect(cb.x, cb.y, cb.w, 3.0), rule);
    }
    let col = match (p.cream_cards, cell.col) {
        (true, 0) => hex(0xC9335A),
        (true, 6) => hex(0x1B6EC2),
        _ => p.active_head_fg,
    };
    let t = tracked(18.0, Face::Impact, -0.4);
    c.text_mid(left(t, &label, cb.x + 10.0, cb.y + 14.5), col);
}

fn header(c: &mut Canvas<'_>, sh: &Sheet<'_, '_>, cell: &Cell<'_, '_>, head_h: f64) {
    let (p, cb, list) = (sh.p, cell.cb, cell.list);
    day_number(c, p, cell, head_h);
    let tag = if list.len() > 1 {
        format!("{}명", list.len())
    } else if !sh.spec.is_bday {
        format!("{}주년", list[0].ordinal)
    } else {
        return;
    };
    if let Some(stamp) = p.cell_stamp {
        let t = txt(11.2, Face::XBold);
        let w = c.f.width(t, &tag) + 12.0;
        let rb = Rect::new(cb.right() - 5.0 - w, cb.y + 4.5, w, 18.0);
        c.fill(&rb.shape(), stamp.bg);
        c.text_mid(center(t, &tag, rb.cx(), rb.cy()), stamp.fg);
        return;
    }
    let t = txt(11.5, Face::XBold);
    c.text_mid(
        right(t, &tag, cb.right() - 9.0, cb.y + 14.0),
        p.active_head_sub,
    );
}

fn photo_zone(c: &mut Canvas<'_>, p: &Palette, zone: Rect, list: &[&Celebrant<'_>], spot: Rgba) {
    let inner = match p.frame {
        PortraitFrame::FullBleed => {
            portrait_or_mosaic(c, zone, list, (p.board_paper, spot));
            return;
        }
        PortraitFrame::BromideMat => {
            Rect::new(zone.x + 4.0, zone.y + 2.0, zone.w - 8.0, zone.h - 5.0)
        }
        PortraitFrame::PassePartout => {
            Rect::new(zone.x + 3.0, zone.y + 3.0, zone.w - 6.0, zone.h - 6.0)
        }
    };
    c.fill(&zone.shape(), p.photo_mat);
    portrait_or_mosaic(c, inner, list, (p.photo_mat, spot));
    stroke_inset_rect(c, inner, 1.0, p.photo_inner_line);
}

fn portrait_or_mosaic(c: &mut Canvas<'_>, b: Rect, list: &[&Celebrant<'_>], cols: (Rgba, Rgba)) {
    match list {
        [] => {}
        [one] => portrait(c, b, one, cols.1, -0.07),
        _ => mosaic(c, b, list, cols),
    }
}

fn nameplate(c: &mut Canvas<'_>, sh: &Sheet<'_, '_>, cell: &Cell<'_, '_>, cap: Rect, spot: Rgba) {
    let (p, list) = (sh.p, cell.list);
    c.fill(&cap.shape(), p.active_cap_bg);
    c.fill(&rect(cap.x, cap.y, cap.w, 1.0), p.photo_inner_line);
    let (spot_x, spot_h) = if p.active_frame.is_some() {
        (cap.x + 1.5, cap.h - 2.5)
    } else {
        (cap.x, cap.h - 1.0)
    };
    c.fill(&rect(spot_x, cap.y + 1.0, 4.5, spot_h), spot);
    if let Some(frame) = p.active_frame {
        stroke_inset_rect(c, cell.cb, 1.5, frame);
    }
    let tx = spot_x + 10.5;
    let max_w = cap.right() - 6.0 - tx;
    if let [e0] = list {
        single_caption(c, p, e0, (cap, tx, max_w));
        return;
    }
    let (mut unit, ord) = shared_group_info(list);
    if unit.is_empty() {
        unit = format!("{} 외", list[0].short_name);
    }
    let ut = tracked(14.2, Face::XBold, -0.2);
    let unit = clamp(c.f, ut, &unit, max_w);
    c.text_mid(left(ut, &unit, tx, cap.y + 15.0), p.active_cap_ink);
    let sub = if sh.spec.is_bday {
        "합동 생일".to_owned()
    } else if ord > 0 {
        format!("데뷔 {ord}주년")
    } else {
        "합동 데뷔 기념일".to_owned()
    };
    c.text_mid(
        left(txt(11.0, Face::Bold), &sub, tx, cap.y + 32.5),
        p.active_cap_sub,
    );
}

fn single_caption(c: &mut Canvas<'_>, p: &Palette, e: &Celebrant<'_>, at: (Rect, f64, f64)) {
    let (cap, tx, max_w) = at;
    let nt = tracked(15.2, Face::XBold, -0.3);
    let name = clamp(c.f, nt, &e.short_name, max_w);
    if e.unit.is_empty() {
        c.text_mid(left(nt, &name, tx, cap.cy()), p.active_cap_ink);
        return;
    }
    c.text_mid(left(nt, &name, tx, cap.y + 15.0), p.active_cap_ink);
    let ut = txt(11.0, Face::Bold);
    let unit = clamp(c.f, ut, &e.unit, max_w);
    c.text_mid(left(ut, &unit, tx, cap.y + 32.5), p.active_cap_sub);
}

pub fn portrait(c: &mut Canvas<'_>, b: Rect, e: &Celebrant<'_>, fallback: Rgba, bias_y: f64) {
    if let Some(src) = e.photo {
        photo_focus(c, src, b, bias_y);
        return;
    }
    c.fill(&b.shape(), fallback);
    let ini = initial(&e.short_name);
    let t = txt(b.w.min(b.h) * 0.45, Face::Impact);
    c.text_mid(center(t, &ini, b.cx(), b.cy()), WHITE);
}

const GAP: f64 = 2.0;

fn tile_row(c: &mut Canvas<'_>, row: Rect, list: &[&Celebrant<'_>], fallback: Rgba) {
    let n = float(list.len());
    let w = (row.w - (n - 1.0) * GAP) / n;
    for (i, e) in list.iter().enumerate() {
        let mb = Rect::new(row.x + float(i) * (w + GAP), row.y, w, row.h);
        portrait(c, mb, e, fallback, -0.06);
    }
}

fn mosaic(c: &mut Canvas<'_>, b: Rect, list: &[&Celebrant<'_>], cols: (Rgba, Rgba)) {
    let (sep, fallback) = cols;
    let shown = list.len().min(5);
    if shown == 0 {
        return;
    }
    c.fill(&b.shape(), sep);
    if shown <= 3 {
        tile_row(c, b, &list[..shown], fallback);
        return;
    }
    let (top_n, ratio) = if shown == 4 { (2, 0.50) } else { (3, 0.54) };
    let bot_n = shown - top_n;
    let h_top = ((b.h - GAP) * ratio).round();
    let h_bot = b.h - GAP - h_top;
    tile_row(c, Rect::new(b.x, b.y, b.w, h_top), &list[..top_n], fallback);
    let w_bot = (b.w - float(bot_n - 1) * GAP) / float(bot_n);
    for i in 0..bot_n {
        let mb = Rect::new(
            b.x + float(i) * (w_bot + GAP),
            b.y + h_top + GAP,
            w_bot,
            h_bot,
        );
        if i == bot_n - 1 && list.len() > 5 {
            c.fill(&mb.shape(), fallback);
            let t = txt(mb.w.min(mb.h) * 0.36, Face::Impact);
            let more = format!("+{}", list.len() - 4);
            c.text_mid(center(t, &more, mb.cx(), mb.cy()), WHITE);
            continue;
        }
        portrait(c, mb, list[top_n + i], fallback, -0.06);
    }
}
