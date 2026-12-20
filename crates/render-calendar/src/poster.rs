use hololive_render::draw::canvas::Canvas;
use hololive_render::draw::geom::{Rect, mv, rect, xf};
use hololive_render::draw::num::float;
use hololive_render::draw::text::{Face, center, left, tracked, txt};

use super::Theme;
use super::gfx::{Hatch, fill_all, fill_hatch, stroke_inset_rect};
use super::layout::{
    MonthGrid, POSTER_BOARD_W, POSTER_BOARD_X, POSTER_COL_W, POSTER_GRID_W, POSTER_GRID_X,
    POSTER_OBI_H, Poster, multi_days,
};
use super::model::{Spec, group_by_day};
use super::palette::{Palette, palette, spot_color};
use super::poster_cells;
use super::poster_index::{Colophon, colophon_lines, draw_colophon, roster_rows};
use super::prism::{ByDay, DOW_KO, WIDTH};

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

    pub fn active_days(&self) -> usize {
        self.by_day.len()
    }

    pub fn cells_top(&self) -> f64 {
        self.lay.grid_top() + self.lay.dow_h
    }
}

pub fn column_x(col: i32) -> f64 {
    POSTER_GRID_X + f64::from(col) * POSTER_COL_W
}

pub fn paint(c: &mut Canvas<'_>, spec: &Spec<'_>, theme: Theme) {
    let by_day = group_by_day(&spec.entries);
    let p = palette(theme, spec.is_bday);
    let lines = colophon_lines(&by_day, spec.is_bday);
    let cal = MonthGrid::new(spec.year, spec.month);
    let lay = Poster::new(
        cal,
        multi_days(&by_day),
        !spec.entries.is_empty(),
        lines.len(),
    );
    let sh = Sheet {
        spec,
        lay: &lay,
        p: &p,
        by_day: &by_day,
    };
    fill_all(c, p.outer_canvas);
    let bd = Rect::new(POSTER_BOARD_X, lay.board_top, POSTER_BOARD_W, lay.board_h());
    c.fill(&bd.shape(), p.board_paper);
    let split_w = POSTER_GRID_X + POSTER_COL_W * 5.0 - POSTER_BOARD_X;
    c.fill(&rect(bd.x, bd.y, split_w, POSTER_OBI_H), p.obi_primary);
    c.fill(
        &rect(bd.x + split_w, bd.y, bd.w - split_w, POSTER_OBI_H),
        p.obi_second,
    );
    masthead(c, &sh);
    let tb = Rect::new(POSTER_GRID_X, lay.grid_top(), POSTER_GRID_W, lay.table_h());
    c.fill(&tb.shape(), p.quiet_cell_bg);
    weekdays(c, &sh);
    base_cells(c, &sh);
    grid_lines(c, &sh);
    if sh.has_entries() {
        draw_colophon(
            c,
            &sh,
            &Colophon {
                b: colophon_box(&sh),
                lines: &lines,
            },
        );
        poster_cells::active_cells(c, &sh);
        let cal_h = lay.cal.weeks_f() * lay.row_h;
        roster_rows(c, &sh, sh.cells_top() + cal_h + lay.extra_idx_h);
    } else {
        empty_banner(c, &sh);
    }
    stroke_inset_rect(c, tb, 1.5, p.strong_line);
    stroke_inset_rect(c, bd, 1.5, p.board_border);
}

fn month_number(c: &mut Canvas<'_>, sh: &Sheet<'_, '_>, top_y: f64, scale: f64) {
    let (p, lay) = (sh.p, sh.lay);
    let num = format!("{:02}", sh.spec.month_number());
    if let Some(tile_bg) = p.month_tile {
        let tile = Rect::new(POSTER_GRID_X, top_y + 18.0 * scale, 108.0, 74.0 * scale);
        c.fill(
            &rect(tile.x + 4.0, tile.y + 4.0, tile.w, tile.h),
            p.num_shadow,
        );
        c.fill(&tile.shape(), tile_bg);
        let t = tracked(60.0 * scale, Face::Impact, -2.0);
        let s = c.text_shape(left(t, &num, 0.0, 0.0));
        let (x0, y0, x1, y1) = s.bounds();
        let at = mv(
            tile.cx() - f64::midpoint(x0, x1),
            tile.cy() - f64::midpoint(y0, y1),
        );
        c.fill(&xf(&s, at), p.num_fg);
        return;
    }
    let t = tracked(88.0 * scale, Face::Impact, -3.0);
    let s = c.text_shape(left(t, &num, 0.0, 0.0));
    let (x0, y0, _, y1) = s.bounds();
    let dy = top_y + lay.mast_h / 2.0 - f64::midpoint(y0, y1) + 2.0;
    let placed = xf(&s, mv(POSTER_GRID_X - x0, dy));
    c.fill(&xf(&placed, mv(3.5, 3.5)), p.num_shadow);
    c.fill(&placed, p.num_fg);
}

fn masthead_labels(sh: &Sheet<'_, '_>) -> (String, String) {
    let spec = sh.spec;
    let (m, n) = (spec.month_number(), spec.entries.len());
    if n == 0 {
        (format!("{m}월 기념일 달력"), "기념일 없음".to_owned())
    } else if spec.is_bday {
        (format!("{m}월 생일 달력"), format!("생일 {n}명"))
    } else {
        let days = sh.active_days();
        (
            format!("{m}월 데뷔 기념일 달력"),
            format!("{days}일 · 총 {n}명"),
        )
    }
}

fn masthead(c: &mut Canvas<'_>, sh: &Sheet<'_, '_>) {
    let (p, lay, spec) = (sh.p, sh.lay, sh.spec);
    let top_y = lay.board_top + POSTER_OBI_H;
    let scale = (lay.mast_h / 112.0).min(1.0);
    month_number(c, sh, top_y, scale);
    let tx = POSTER_GRID_X + POSTER_COL_W;
    let kicker = format!(
        "{}년 {}월  ·  한국 표준시(KST) 기준",
        spec.year,
        spec.month_number()
    );
    let kt = tracked(13.5, Face::Bold, 0.2);
    c.text_mid(left(kt, &kicker, tx, top_y + 31.0 * scale), p.sub_ink);
    let (title, stamp) = masthead_labels(sh);
    let tt = tracked(42.0 * scale, Face::Impact, -0.6);
    c.text_mid(left(tt, &title, tx, top_y + 73.0 * scale), p.ink);
    let st = tracked(14.0, Face::XBold, 0.1);
    let sw = (c.f.width(st, &stamp) + 28.0).max(116.0);
    let rx = POSTER_GRID_X + POSTER_GRID_W;
    let sb = Rect::new(rx - sw, top_y + 28.0 * scale, sw, 32.0);
    c.fill(&sb.shape(), p.mast_stamp_bg);
    c.text_mid(center(st, &stamp, sb.cx(), sb.cy()), p.mast_stamp_fg);
    spot_bar(c, sh, sb);
}

fn spot_bar(c: &mut Canvas<'_>, sh: &Sheet<'_, '_>, sb: Rect) {
    let entries = &sh.spec.entries;
    let n = entries.len().min(12);
    if n == 0 {
        return;
    }
    let gap = 2.0;
    let seg_w = (sb.w - float(n - 1) * gap) / float(n);
    let bar_y = sb.bottom() + 5.0;
    for (i, e) in entries.iter().take(n).enumerate() {
        let col = spot_color(e.hue, e.chromatic, sh.p.obi_primary, sh.p.board_spot);
        c.fill(
            &rect(sb.x + float(i) * (seg_w + gap), bar_y, seg_w, 6.0),
            col,
        );
    }
}

fn weekdays(c: &mut Canvas<'_>, sh: &Sheet<'_, '_>) {
    let (p, lay) = (sh.p, sh.lay);
    let top = lay.grid_top();
    for (i, label) in (0..).zip(DOW_KO) {
        let x = column_x(i);
        let fg = match i {
            0 => p.dow_sun_fg,
            6 => p.dow_sat_fg,
            _ => p.dow_fg,
        };
        c.fill(&rect(x, top, POSTER_COL_W, lay.dow_h), p.dow_bg);
        let t = tracked(14.0, Face::XBold, 0.5);
        c.text_mid(left(t, label, x + 12.0, top + lay.dow_h / 2.0 - 0.5), fg);
    }
}

fn base_cells(c: &mut Canvas<'_>, sh: &Sheet<'_, '_>) {
    let (p, lay) = (sh.p, sh.lay);
    let cal = lay.cal;
    for wk in 0..cal.weeks {
        let ry = sh.cells_top() + f64::from(wk) * lay.row_h;
        for col in 0..7 {
            let day = cal.day_at(wk, col);
            let cb = Rect::new(column_x(col), ry, POSTER_COL_W, lay.row_h);
            let merged = day > cal.days && wk == cal.weeks - 1 && cal.trailing >= 3;
            if merged && sh.has_entries() {
                continue;
            }
            if day < 1 || day > cal.days {
                let hatch = Hatch {
                    base: p.hatch_base,
                    stripe: p.hatch_stripe,
                    pitch: 12.0,
                    thickness: p.hatch_thickness,
                };
                fill_hatch(c, cb, &hatch);
            } else if sh.by_day.get(&day).is_none_or(Vec::is_empty) {
                quiet_cell(c, p, cb, (day, col));
            } else {
                c.fill(&cb.shape(), p.board_paper);
            }
        }
    }
}

fn quiet_cell(c: &mut Canvas<'_>, p: &Palette, cb: Rect, at: (i32, i32)) {
    let (day, col) = at;
    c.fill(&cb.shape(), p.quiet_cell_bg);
    let num = match col {
        0 => p.sun_ink,
        6 => p.sat_ink,
        _ => p.quiet_num,
    };
    let label = day.to_string();
    let t = tracked(20.0, Face::Impact, -0.5);
    c.text_mid(left(t, &label, cb.x + 11.0, cb.y + 18.0), num);
}

fn grid_lines(c: &mut Canvas<'_>, sh: &Sheet<'_, '_>) {
    let (p, lay) = (sh.p, sh.lay);
    let (top, cal) = (lay.grid_top(), lay.cal);
    c.fill(
        &rect(POSTER_GRID_X, top + lay.dow_h - 1.5, POSTER_GRID_W, 1.5),
        p.dow_rule,
    );
    let bar_y = top + lay.dow_h - 3.0;
    c.fill(
        &rect(POSTER_GRID_X + 1.0, bar_y, POSTER_COL_W - 1.0, 3.0),
        p.dow_sun_bar,
    );
    let sat_x = POSTER_GRID_X + 6.0 * POSTER_COL_W + 1.0;
    c.fill(&rect(sat_x, bar_y, POSTER_COL_W - 2.0, 3.0), p.dow_sat_bar);
    for wk in 1..cal.weeks {
        let y = (sh.cells_top() + f64::from(wk) * lay.row_h).round();
        c.fill(&rect(POSTER_GRID_X, y, POSTER_GRID_W, 1.0), p.grid_line);
    }
    let merge_start = if cal.trailing >= 3 && sh.has_entries() {
        7 - cal.trailing
    } else {
        7
    };
    for col in 1..7 {
        let x = column_x(col).round();
        let weeks = if col > merge_start {
            cal.weeks - 1
        } else {
            cal.weeks
        };
        let h = lay.dow_h + f64::from(weeks) * lay.row_h;
        c.fill(&rect(x, top, 1.0, h), p.grid_line);
    }
}

fn empty_banner(c: &mut Canvas<'_>, sh: &Sheet<'_, '_>) {
    let (p, lay, text) = (sh.p, sh.lay, sh.spec.empty);
    if text.is_empty() {
        return;
    }
    let cy = sh.cells_top() + lay.cal.weeks_f() * lay.row_h / 2.0;
    let bb = Rect::new(WIDTH / 2.0 - 232.0, cy - 40.0, 464.0, 80.0);
    c.fill(&rect(bb.x + 4.0, bb.y + 4.0, bb.w, bb.h), p.strong_line);
    c.fill(&bb.shape(), p.index_bg);
    c.fill(&rect(bb.x, bb.y, bb.w, 3.5), p.obi_primary);
    stroke_inset_rect(c, bb, 1.5, p.strong_line);
    c.text_mid(
        center(txt(17.5, Face::XBold), text, bb.cx(), bb.cy() + 1.0),
        p.ink,
    );
}

fn colophon_box(sh: &Sheet<'_, '_>) -> Rect {
    let lay = sh.lay;
    let cal = lay.cal;
    if cal.trailing >= 3 {
        let start = 7 - cal.trailing;
        return Rect::new(
            column_x(start) + 1.0,
            sh.cells_top() + f64::from(cal.weeks - 1) * lay.row_h,
            f64::from(cal.trailing) * POSTER_COL_W - 1.0,
            lay.row_h,
        );
    }
    Rect::new(
        POSTER_GRID_X,
        sh.cells_top() + cal.weeks_f() * lay.row_h,
        POSTER_GRID_W,
        lay.extra_idx_h,
    )
}
