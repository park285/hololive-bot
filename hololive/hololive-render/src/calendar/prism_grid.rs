use super::gfx::{clamp, photo, sparkle};
use super::layout::{GRID_CELL_GAP, GRID_CELL_W};
use super::model::{
    Celebrant, MemberColors, col_alpha, initial, member_palette, shared_group_info,
};
use super::prism::{Badge, Look, Prism, column_x};
use crate::draw::canvas::{Canvas, Drop, Linear, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Rect, circle, pt, rect};
use crate::draw::num::float;
use crate::draw::text::{Face, center, left, tracked, txt};

const WHITE: Rgba = hex(0xFFFFFF);

#[derive(Clone, Copy)]
pub struct Disc {
    pub cx: f64,
    pub cy: f64,
    pub r: f64,
}

#[derive(Clone, Copy)]
struct Cell<'a, 'p> {
    b: Rect,
    day: i32,
    col: i32,
    list: &'a [&'a Celebrant<'p>],
}

pub fn colors(th: &Look, e: &Celebrant<'_>) -> MemberColors {
    member_palette(
        e.hue,
        e.chromatic,
        (th.accent, th.card_border, th.accent_soft),
    )
}

pub fn month_grid(c: &mut Canvas<'_>, px: &Prism<'_, '_>) -> f64 {
    let lay = px.lay;
    let cal = lay.cal;
    let top = lay.grid_top();
    for wk in 0..cal.weeks {
        let cy = top + f64::from(wk) * (lay.row_h + GRID_CELL_GAP);
        for col in 0..7 {
            let day = cal.day_at(wk, col);
            let b = Rect::new(column_x(col), cy, GRID_CELL_W, lay.row_h);
            let merged = day > cal.days && wk == cal.weeks - 1 && cal.trailing >= 3;
            if merged && !px.spec.entries.is_empty() {
                continue;
            }
            day_cell(
                c,
                px,
                &Cell {
                    b,
                    day,
                    col,
                    list: &[],
                },
            );
        }
    }
    top + lay.grid_h()
}

fn day_cell(c: &mut Canvas<'_>, px: &Prism<'_, '_>, cell: &Cell<'_, '_>) {
    if cell.day < 1 || cell.day > px.lay.cal.days {
        c.fill(&cell.b.rrect(14.0), px.th.empty_slot);
        return;
    }
    match px.by_day.get(&cell.day).filter(|l| !l.is_empty()) {
        None => quiet_cell(c, px.th, cell),
        Some(list) => active_cell(c, px, &Cell { list, ..*cell }),
    }
}

fn quiet_cell(c: &mut Canvas<'_>, th: &Look, cell: &Cell<'_, '_>) {
    let (fill, num) = match cell.col {
        0 => (th.quiet_sun, col_alpha(th.dow_sun_fg, 0.76)),
        6 => (th.quiet_sat, col_alpha(th.dow_sat_fg, 0.76)),
        _ => (th.quiet_fill, th.quiet_num),
    };
    let b = cell.b;
    c.fill(&b.rrect(14.0), fill);
    c.stroke(&b.rrect(14.0), th.quiet_stroke_w, th.quiet_border);
    let label = cell.day.to_string();
    c.text_mid(
        left(txt(15.5, Face::Bold), &label, b.x + 13.0, b.y + 19.0),
        num,
    );
}

fn card(c: &mut Canvas<'_>, th: &Look, b: Rect, mp: &MemberColors) -> (f64, f64) {
    let sh = b.rrect(15.0);
    c.shadow(
        &sh,
        Drop {
            dx: 0.0,
            dy: 6.0,
            blur: 14.0,
            col: th.card_shadow,
        },
    );
    c.fill_linear(
        &sh,
        &Linear {
            from: pt(b.x, b.y),
            to: pt(b.x, b.bottom()),
            stops: &[stop(0.0, th.card_fill0), stop(1.0, th.card_fill1)],
        },
    );
    let scale = (b.h / 172.0).min(1.0);
    let plate_h = 48.0 * scale;
    let plate_top = b.bottom() - plate_h;
    c.clip(&sh, 1.0, |l| {
        let aura_bottom = b.y + 88.0 * scale;
        l.fill_linear(
            &rect(b.x, b.y, b.w, aura_bottom - b.y),
            &Linear {
                from: pt(b.x, b.y),
                to: pt(b.x, aura_bottom),
                stops: &[stop(0.0, mp.aura), stop(1.0, th.card_fill0)],
            },
        );
        l.fill(&rect(b.x, plate_top, b.w, plate_h), th.card_plate);
        l.fill(&rect(b.x + 10.0, plate_top, b.w - 20.0, 1.2), th.plate_sep);
        l.fill(&rect(b.x, b.y, b.w, 3.8), mp.bar);
    });
    c.stroke(&sh, 1.8, mp.border);
    (scale, plate_top)
}

struct Stage {
    scale: f64,
    plate_top: f64,
}

fn active_cell(c: &mut Canvas<'_>, px: &Prism<'_, '_>, cell: &Cell<'_, '_>) {
    let (th, b) = (px.th, cell.b);
    let e0 = cell.list[0];
    let mp = colors(th, e0);
    let (scale, plate_top) = card(c, th, b, &mp);
    let num_col = match cell.col {
        0 => th.dow_sun_fg,
        6 => th.dow_sat_fg,
        _ => th.ink,
    };
    let label = cell.day.to_string();
    let t = txt(16.5 * scale, Face::XBold);
    c.text_mid(left(t, &label, b.x + 11.0, b.y + 17.0 * scale), num_col);
    let stage = Stage { scale, plate_top };
    if cell.list.len() == 1 {
        single_stage(c, px, cell, &stage);
    } else {
        multi_stage(c, px, cell, &stage);
    }
}

fn single_stage(c: &mut Canvas<'_>, px: &Prism<'_, '_>, cell: &Cell<'_, '_>, st: &Stage) {
    let (th, b, s) = (px.th, cell.b, st.scale);
    let e = cell.list[0];
    let mp = colors(th, e);
    if px.spec.is_bday {
        c.fill(&sparkle(b.right() - 14.0, b.y + 17.0 * s, 6.0 * s), mp.bar);
    } else {
        let tag = format!("{}주년", e.ordinal);
        cell_badge(
            c,
            &th.cell_badge,
            (b.right() - 8.0, b.y + 7.5 * s, 19.0 * s),
            &tag,
        );
    }
    let stage_top = b.y + 26.5 * s;
    let r = (39.0 * s).min((st.plate_top - stage_top) / 2.0 - 7.0);
    let disc = Disc {
        cx: b.cx(),
        cy: f64::midpoint(stage_top, st.plate_top),
        r,
    };
    hero_portrait(c, disc, e, mp.bar);
    let nt = tracked(16.5 * s, Face::XBold, -0.3);
    let name = clamp(c.f, nt, &e.short_name, b.w - 12.0);
    if e.unit.is_empty() {
        let y = f64::midpoint(st.plate_top, b.bottom());
        c.text_mid(center(nt, &name, b.cx(), y), th.ink);
        return;
    }
    c.text_mid(center(nt, &name, b.cx(), st.plate_top + 16.0 * s), th.ink);
    let ut = txt(10.8 * s, Face::Bold);
    let unit = clamp(c.f, ut, &e.unit, b.w - 12.0);
    c.text_mid(
        center(ut, &unit, b.cx(), st.plate_top + 34.0 * s),
        th.sub_ink,
    );
}

fn multi_stage(c: &mut Canvas<'_>, px: &Prism<'_, '_>, cell: &Cell<'_, '_>, st: &Stage) {
    let (th, b, s) = (px.th, cell.b, st.scale);
    let tag = format!("{}명", cell.list.len());
    cell_badge(
        c,
        &th.cell_badge,
        (b.right() - 8.0, b.y + 7.5 * s, 19.0 * s),
        &tag,
    );
    let stage_cy = f64::midpoint(b.y + 27.0 * s, st.plate_top);
    multi_portraits(c, th, cell, (stage_cy, s));
    multi_labels(c, px, cell, st);
}

fn row_of(c: &mut Canvas<'_>, th: &Look, list: &[&Celebrant<'_>], row: (f64, f64, f64, f64)) {
    let (start, y, sp, r) = row;
    for (i, e) in list.iter().enumerate() {
        cutout_portrait(
            c,
            th,
            Disc {
                cx: start + float(i) * sp,
                cy: y,
                r,
            },
            e,
        );
    }
}

fn multi_portraits(c: &mut Canvas<'_>, th: &Look, cell: &Cell<'_, '_>, at: (f64, f64)) {
    let (stage_cy, s) = at;
    let (list, cx) = (cell.list, cell.b.cx());
    match list.len() {
        0 | 1 => {}
        2 => {
            let sp = 36.0 * s;
            row_of(c, th, list, (cx - sp / 2.0, stage_cy, sp, 21.5 * s));
        }
        3 => {
            let sp = 29.0 * s;
            row_of(c, th, list, (cx - sp, stage_cy, sp, 18.0 * s));
        }
        _ => crowded_portraits(c, th, cell, at),
    }
}

fn crowded_portraits(c: &mut Canvas<'_>, th: &Look, cell: &Cell<'_, '_>, at: (f64, f64)) {
    let n = cell.list.len();
    let (stage_cy, s) = at;
    let (list, cx) = (cell.list, cell.b.cx());
    let shown = n.min(5);
    let top_n = if n == 4 { 2 } else { 3 };
    let bot_n = shown - top_n;
    let r = 15.0 * s;
    let pitch_top = 28.5 * s;
    let start_top = cx - float(top_n - 1) * pitch_top / 2.0;
    row_of(
        c,
        th,
        &list[..top_n],
        (start_top, stage_cy - 14.5 * s, pitch_top, r),
    );
    let pitch_bot = 30.0 * s;
    let start_bot = cx - float(bot_n - 1) * pitch_bot / 2.0;
    let y_bot = stage_cy + 15.5 * s;
    for i in 0..bot_n {
        let bx = start_bot + float(i) * pitch_bot;
        if i == bot_n - 1 && n > 5 {
            c.fill(&circle(bx, y_bot, r + 2.4), th.cutout_inner);
            c.fill(&circle(bx, y_bot, r), th.accent);
            let more = format!("+{}", n - 4);
            c.text_mid(center(txt(10.5 * s, Face::XBold), &more, bx, y_bot), WHITE);
            continue;
        }
        cutout_portrait(
            c,
            th,
            Disc {
                cx: bx,
                cy: y_bot,
                r,
            },
            list[top_n + i],
        );
    }
}

fn multi_labels(c: &mut Canvas<'_>, px: &Prism<'_, '_>, cell: &Cell<'_, '_>, st: &Stage) {
    let (th, b, s) = (px.th, cell.b, st.scale);
    let (mut unit, ordinal) = shared_group_info(cell.list);
    if unit.is_empty() {
        unit = format!("{} 외", cell.list[0].short_name);
    }
    let ut = txt(13.5 * s, Face::XBold);
    let unit = clamp(c.f, ut, &unit, b.w - 12.0);
    c.text_mid(center(ut, &unit, b.cx(), st.plate_top + 16.0 * s), th.ink);
    let sub = if px.spec.is_bday {
        "생일".to_owned()
    } else if ordinal > 0 {
        format!("데뷔 {ordinal}주년")
    } else {
        "데뷔 기념일".to_owned()
    };
    let t = txt(11.0 * s, Face::XBold);
    c.text_mid(center(t, &sub, b.cx(), st.plate_top + 34.0 * s), th.accent);
}

pub fn cell_badge(c: &mut Canvas<'_>, badge: &Badge, anchor: (f64, f64, f64), tag: &str) {
    let (right_x, top_y, h) = anchor;
    let bt = txt(10.6 * (h / 19.0), Face::XBold);
    let bw = c.f.width(bt, tag) + 14.0;
    let bx = right_x - bw;
    let pill = Rect::new(bx, top_y, bw, h).rrect(h / 2.0);
    c.fill(&pill, badge.bg);
    c.stroke(&pill, 1.15, badge.line);
    c.text_mid(center(bt, tag, bx + bw / 2.0, top_y + h / 2.0), badge.fg);
}

pub fn hero_portrait(c: &mut Canvas<'_>, d: Disc, e: &Celebrant<'_>, ring: Rgba) {
    let shadow = Drop {
        dx: 0.0,
        dy: 3.0,
        blur: 6.0,
        col: rgba(0x142038, 0.14),
    };
    c.shadow(&circle(d.cx, d.cy, d.r + 3.8), shadow);
    c.fill(&circle(d.cx, d.cy, d.r + 4.0), ring);
    c.fill(&circle(d.cx, d.cy, d.r + 1.8), WHITE);
    portrait_fill(c, d, e, ring);
}

fn cutout_portrait(c: &mut Canvas<'_>, th: &Look, d: Disc, e: &Celebrant<'_>) {
    let shadow = Drop {
        dx: 0.0,
        dy: 2.0,
        blur: 4.0,
        col: th.cutout_outer,
    };
    c.shadow(&circle(d.cx, d.cy, d.r + 2.2), shadow);
    c.fill(&circle(d.cx, d.cy, d.r + 2.4), th.cutout_inner);
    portrait_fill(c, d, e, colors(th, e).bar);
}

fn portrait_fill(c: &mut Canvas<'_>, d: Disc, e: &Celebrant<'_>, fallback: Rgba) {
    let clip = circle(d.cx, d.cy, d.r);
    if let Some(p) = e.photo {
        photo(
            c,
            p,
            &clip,
            Rect::new(d.cx - d.r, d.cy - d.r, 2.0 * d.r, 2.0 * d.r),
        );
        return;
    }
    c.fill(&clip, fallback);
    let ini = initial(&e.short_name);
    c.text_mid(
        center(txt(d.r * 0.84, Face::XBold), &ini, d.cx, d.cy),
        WHITE,
    );
}
