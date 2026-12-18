use hololive_render::draw::canvas::Canvas;
use hololive_render::draw::color::Rgba;
use hololive_render::draw::geom::{Rect, rect};
use hololive_render::draw::num::{float, trunc};
use hololive_render::draw::text::{Face, center, left, right, tracked, txt};

use super::gfx::{clamp, stroke_inset_rect};
use super::layout::{POSTER_COL_W, POSTER_GRID_W, POSTER_GRID_X};
use super::model::{Celebrant, dow_ko, shared_group_info};
use super::palette::{Palette, PortraitFrame, spot_color};
use super::poster::Sheet;
use super::poster_cells::portrait;
use super::prism::ByDay;

pub struct Line {
    day: i32,
    main_label: String,
    meta_label: String,
    hue: f64,
    chromatic: bool,
}

pub struct Colophon<'a> {
    pub b: Rect,
    pub lines: &'a [Line],
}

fn member_lines(list: &[&Celebrant<'_>], is_bday: bool) -> impl Iterator<Item = Line> {
    list.iter().map(move |e| Line {
        day: e.day,
        main_label: e.full_name.clone(),
        meta_label: if is_bday {
            e.unit.clone()
        } else {
            format!("{}주년", e.ordinal)
        },
        hue: e.hue,
        chromatic: e.chromatic,
    })
}

pub fn colophon_lines(by_day: &ByDay<'_, '_>, is_bday: bool) -> Vec<Line> {
    let mut out = Vec::new();
    for (&day, list) in by_day {
        let Some(first) = list.first() else {
            continue;
        };
        let (unit, ord) = shared_group_info(list);
        if list.len() >= 2 && !unit.is_empty() {
            let n = list.len();
            let meta_label = if !is_bday && ord > 0 {
                format!("{n}명 · {ord}주년")
            } else {
                format!("{n}명")
            };
            out.push(Line {
                day,
                main_label: unit,
                meta_label,
                hue: first.hue,
                chromatic: first.chromatic,
            });
            continue;
        }
        out.extend(member_lines(list, is_bday));
    }
    out
}

struct Grid<'a> {
    shown: &'a [Line],
    overflow: usize,
    total: usize,
    cols: usize,
    rows_per_col: usize,
    col_gap: f64,
    col_span: f64,
    first_row_y: f64,
    line_step: f64,
    compact_date: bool,
}

fn grid(mb: Rect, lines: &[Line]) -> Grid<'_> {
    let cols = if mb.w > 800.0 || lines.len() > 8 {
        3
    } else {
        2
    };
    let body_top = mb.y + 35.0;
    let body_avail = 36f64.max(mb.h - 35.0);
    let max_rows = usize::try_from(trunc((body_avail - 10.0) / 20.0).max(2)).unwrap_or(2);
    let max_slots = cols * max_rows;
    let (shown, overflow) = if lines.len() > max_slots {
        (&lines[..max_slots - 1], lines.len() - (max_slots - 1))
    } else {
        (lines, 0)
    };
    let total = shown.len() + usize::from(overflow > 0);
    let rows_per_col = total.div_ceil(cols).max(1);
    let col_gap = 24.0;
    let col_span = (mb.w - 32.0 - float(cols - 1) * col_gap) / float(cols);
    let line_step = 27f64.min((body_avail - 14.0) / float(rows_per_col));
    let block_span = float(rows_per_col - 1) * line_step;
    Grid {
        shown,
        overflow,
        total,
        cols,
        rows_per_col,
        col_gap,
        col_span,
        first_row_y: body_top + (body_avail - block_span) * 0.44,
        line_step,
        compact_date: cols == 3 && mb.w < 760.0,
    }
}

fn colophon_header(c: &mut Canvas<'_>, sh: &Sheet<'_, '_>, mb: Rect) {
    let (p, spec) = (sh.p, sh.spec);
    c.fill(&mb.shape(), p.index_bg);
    c.fill(&rect(mb.x, mb.y, mb.w, 3.0), p.index_top_rule);
    c.fill(&rect(mb.x, mb.y + 34.0, mb.w, 1.0), p.grid_line);
    let (m, n) = (spec.month_number(), spec.entries.len());
    let (title, sum) = if spec.is_bday {
        (format!("{m}월 생일 목록"), format!("총 {n}명"))
    } else {
        let days = sh.active_days();
        (
            format!("{m}월 데뷔 기념일 목록"),
            format!("{days}일 · 총 {n}명"),
        )
    };
    c.text_mid(
        left(txt(13.5, Face::XBold), &title, mb.x + 16.0, mb.y + 18.5),
        p.index_head_fg,
    );
    c.text_mid(
        right(txt(12.0, Face::Bold), &sum, mb.right() - 16.0, mb.y + 18.5),
        p.muted_ink,
    );
}

pub fn draw_colophon(c: &mut Canvas<'_>, sh: &Sheet<'_, '_>, col: &Colophon<'_>) {
    let (p, mb) = (sh.p, col.b);
    colophon_header(c, sh, mb);
    let g = grid(mb, col.lines);
    if g.total == 0 {
        return;
    }
    let div_span = float(g.rows_per_col - 1) * g.line_step;
    for k in 1..g.cols {
        let vx = (mb.x + 16.0 + float(k) * g.col_span + (float(k) - 0.5) * g.col_gap).round();
        c.fill(
            &rect(vx, g.first_row_y - 9.0, 1.0, div_span + 18.0),
            p.grid_line,
        );
    }
    for i in 0..g.total {
        let (k, row) = (i / g.rows_per_col, i % g.rows_per_col);
        if k >= g.cols {
            break;
        }
        let ix = mb.x + 16.0 + float(k) * (g.col_span + g.col_gap);
        let iy = g.first_row_y + float(row) * g.line_step;
        if i == g.shown.len() && g.overflow > 0 {
            let more = format!("외 {}건", g.overflow);
            c.text_mid(left(txt(12.5, Face::Bold), &more, ix + 11.0, iy), p.sub_ink);
            continue;
        }
        colophon_row(c, sh, &g.shown[i], (ix, iy, &g));
    }
}

fn colophon_row(c: &mut Canvas<'_>, sh: &Sheet<'_, '_>, ln: &Line, at: (f64, f64, &Grid<'_>)) {
    let (p, spec) = (sh.p, sh.spec);
    let (ix, iy, g) = at;
    let spot = spot_color(ln.hue, ln.chromatic, p.obi_primary, p.board_spot);
    c.fill(&rect(ix, iy - 4.5, 5.0, 9.0), spot);
    let (date, nx) = if g.compact_date {
        (format!("{:02}일", ln.day), ix + 44.0)
    } else {
        let dow = dow_ko(spec.year, spec.month, ln.day);
        (
            format!("{:02}.{:02} {dow}", spec.month_number(), ln.day),
            ix + 72.0,
        )
    };
    c.text_mid(
        left(txt(12.0, Face::Bold), &date, ix + 11.0, iy),
        p.muted_ink,
    );
    let nt = txt(13.0, Face::XBold);
    let mt = txt(11.5, Face::Bold);
    let meta = if ln.meta_label.is_empty() {
        String::new()
    } else {
        format!(" · {}", ln.meta_label)
    };
    let meta_w = c.f.width(mt, &meta);
    let name = clamp(
        c.f,
        nt,
        &ln.main_label,
        36f64.max(ix + g.col_span - nx - meta_w),
    );
    c.text_mid(left(nt, &name, nx, iy), p.ink);
    if meta.is_empty() {
        return;
    }
    let mx = nx + c.f.width(nt, &name);
    let rem = ix + g.col_span - mx;
    if rem > 22.0 {
        let meta = clamp(c.f, mt, &meta, rem);
        c.text_mid(left(mt, &meta, mx, iy), p.sub_ink);
    }
}

pub fn roster_rows(c: &mut Canvas<'_>, sh: &Sheet<'_, '_>, start_y: f64) {
    let lay = sh.lay;
    let mut ry = start_y;
    for d in &lay.multi_days {
        if let Some(list) = sh.by_day.get(d) {
            roster_row(c, sh, (*d, list), (ry, lay.roster_row_h));
        }
        ry += lay.roster_row_h;
    }
}

const fn column_spans(n: usize) -> (u8, u8) {
    match n {
        6 => (1, 1),
        5 => (2, 1),
        4 => (3, 1),
        3 => (1, 2),
        _ => (3, 2),
    }
}

fn roster_badge(sh: &Sheet<'_, '_>, n: usize, ord: i32) -> String {
    if sh.spec.is_bday {
        format!("생일 · {n}명")
    } else if ord > 0 {
        format!("데뷔 {ord}주년 · {n}명")
    } else {
        format!("데뷔 기념일 · {n}명")
    }
}

fn roster_head(c: &mut Canvas<'_>, sh: &Sheet<'_, '_>, hb: Rect, at: (i32, &[&Celebrant<'_>])) {
    let (p, spec) = (sh.p, sh.spec);
    let (day, list) = at;
    c.fill(&hb.shape(), p.roster_head_bg);
    c.fill(&rect(hb.x, hb.y, 6.0, hb.h), p.roster_bar);
    let (mut unit, ord) = shared_group_info(list);
    if unit.is_empty() {
        "합동 기념일".clone_into(&mut unit);
    }
    let dow = dow_ko(spec.year, spec.month, day);
    let title = format!("{}월 {day}일 ({dow}요일)", spec.month_number());
    c.text_mid(
        left(txt(12.5, Face::Bold), &title, hb.x + 18.0, hb.y + 26.0),
        p.roster_sub_fg,
    );
    let ut = tracked(24.0, Face::Impact, -0.3);
    let unit = clamp(c.f, ut, &unit, hb.w - 28.0);
    c.text_mid(left(ut, &unit, hb.x + 18.0, hb.y + 58.0), p.roster_title_fg);
    let badge = roster_badge(sh, list.len(), ord);
    let bt = txt(12.0, Face::XBold);
    let bb = Rect::new(hb.x + 18.0, hb.y + 84.0, c.f.width(bt, &badge) + 16.0, 24.0);
    c.fill(&bb.shape(), p.roster_stamp_bg);
    c.text_mid(center(bt, &badge, bb.cx(), bb.cy()), p.roster_stamp_fg);
}

fn roster_row(
    c: &mut Canvas<'_>,
    sh: &Sheet<'_, '_>,
    at: (i32, &[&Celebrant<'_>]),
    span: (f64, f64),
) {
    let p = sh.p;
    let (ry, rh) = span;
    let n = at.1.len().min(6);
    if n == 0 {
        return;
    }
    let (head_cols, mem_span) = column_spans(n);
    c.fill(&rect(POSTER_GRID_X, ry, POSTER_GRID_W, rh), p.board_paper);
    c.fill(
        &rect(POSTER_GRID_X, ry.round(), POSTER_GRID_W, 2.0),
        p.strong_line,
    );
    let (body_y, body_h) = (ry + 2.0, rh - 2.0);
    let head_w = f64::from(head_cols) * POSTER_COL_W;
    roster_head(c, sh, Rect::new(POSTER_GRID_X, body_y, head_w, body_h), at);
    let slot_w = f64::from(mem_span) * POSTER_COL_W;
    for (i, e) in at.1.iter().take(n).enumerate() {
        let sx = POSTER_GRID_X + head_w + float(i) * slot_w;
        member_slot(c, p, Rect::new(sx, body_y, slot_w, body_h), e);
    }
}

fn member_slot(c: &mut Canvas<'_>, p: &Palette, raw: Rect, e: &Celebrant<'_>) {
    let (ix, iy) = if p.flush_roster {
        (0.0, 0.0)
    } else if p.cream_cards {
        (2.5, 2.5)
    } else {
        (1.0, 0.0)
    };
    if !p.flush_roster {
        c.fill(&rect(raw.x.round(), raw.y, 1.0, raw.h), p.grid_line);
    }
    let sb = Rect::new(raw.x + ix, raw.y + iy, raw.w - 2.0 * ix, raw.h - 2.0 * iy);
    let photo_h = 48f64.max(sb.h - 52.0);
    let spot = spot_color(e.hue, e.chromatic, p.obi_primary, p.card_spot);
    let zone = Rect::new(sb.x, sb.y, sb.w, photo_h);
    let inner = match p.frame {
        PortraitFrame::BromideMat => Some(Rect::new(
            zone.x + 3.0,
            zone.y + 3.0,
            zone.w - 6.0,
            zone.h - 5.0,
        )),
        PortraitFrame::PassePartout => {
            let pad = if p.flush_roster { 4.0 } else { 3.0 };
            Some(Rect::new(
                zone.x + pad,
                zone.y + 3.0,
                zone.w - 2.0 * pad,
                zone.h - 6.0,
            ))
        }
        PortraitFrame::FullBleed => None,
    };
    if let Some(inner) = inner {
        c.fill(&zone.shape(), p.photo_mat);
        portrait(c, inner, e, (spot, -0.07));
        stroke_inset_rect(c, inner, 1.0, p.photo_inner_line);
    } else {
        portrait(c, zone, e, (spot, -0.07));
    }
    let cap = Rect::new(sb.x, sb.y + photo_h, sb.w, sb.h - photo_h);
    member_caption(c, p, (raw, cap), (e, spot));
}

fn member_caption(
    c: &mut Canvas<'_>,
    p: &Palette,
    boxes: (Rect, Rect),
    at: (&Celebrant<'_>, Rgba),
) {
    let (raw, cap) = boxes;
    let (e, spot) = at;
    c.fill(&cap.shape(), p.active_cap_bg);
    c.fill(&rect(cap.x, cap.y, cap.w, 1.0), p.photo_inner_line);
    let spot_x = if p.flush_roster { cap.x + 1.0 } else { cap.x };
    c.fill(&rect(spot_x, cap.y + 1.0, 4.5, cap.h - 1.0), spot);
    if p.flush_roster {
        c.fill(&rect(raw.x.round(), raw.y, 1.0, raw.h), p.dow_rule);
    }
    let tx = spot_x + 10.5;
    let avail = cap.right() - 6.0 - tx;
    let nt = tracked(14.8, Face::XBold, -0.2);
    let ft = txt(11.0, Face::Bold);
    let name = clamp(c.f, nt, &e.short_name, avail);
    c.text_mid(left(nt, &name, tx, cap.y + 15.5), p.active_cap_ink);
    let full = clamp(c.f, ft, &e.full_name, avail);
    c.text_mid(left(ft, &full, tx, cap.y + 33.5), p.active_cap_sub);
}
