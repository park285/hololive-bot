use super::gfx::clamp;
use super::layout::{GRID_CELL_GAP, GRID_CELL_W, GRID_PAD_X};
use super::model::{Celebrant, col_alpha, dow_ko, shared_group_info};
use super::prism::{Look, Prism, WIDTH};
use super::prism_grid::{Disc, cell_badge, colors, hero_portrait};
use crate::draw::canvas::{Canvas, Drop, Linear, stop};
use crate::draw::geom::{Rect, circle, pt, rect};
use crate::draw::num::float;
use crate::draw::text::{Face, center, left, right, txt};

pub fn empty_banner(c: &mut Canvas<'_>, px: &Prism<'_, '_>) {
    let (lay, th, text) = (px.lay, px.th, px.spec.empty);
    if text.is_empty() {
        return;
    }
    let cy = lay.grid_top() + lay.grid_h() / 2.0;
    let (bw, bh) = (460.0, 84.0);
    let bb = Rect::new(WIDTH / 2.0 - bw / 2.0, cy - bh / 2.0, bw, bh);
    let sh = bb.rrect(20.0);
    c.shadow(
        &sh,
        Drop {
            dx: 0.0,
            dy: 6.0,
            blur: 16.0,
            col: th.card_shadow,
        },
    );
    c.fill(&sh, th.index_fill);
    c.stroke(&sh, 1.6, th.index_border);
    c.text_mid(
        center(txt(18.0, Face::XBold), text, bb.cx(), bb.cy()),
        th.ink,
    );
}

fn index_box(px: &Prism<'_, '_>, grid_bottom: f64) -> (Rect, f64) {
    let lay = px.lay;
    let trailing = lay.cal.trailing;
    if trailing >= 3 {
        let start = 7 - trailing;
        let b = Rect::new(
            GRID_PAD_X + f64::from(start) * (GRID_CELL_W + GRID_CELL_GAP),
            grid_bottom - lay.row_h,
            f64::from(trailing) * GRID_CELL_W + f64::from(trailing - 1) * GRID_CELL_GAP,
            lay.row_h,
        );
        return (b, grid_bottom);
    }
    let b = Rect::new(
        GRID_PAD_X,
        grid_bottom + lay.detail_gap,
        WIDTH - GRID_PAD_X * 2.0,
        lay.extra_index_h - lay.detail_gap,
    );
    (b, b.bottom())
}

fn chrome(c: &mut Canvas<'_>, px: &Prism<'_, '_>, mb: Rect) {
    let (spec, th) = (px.spec, px.th);
    let sh = mb.rrect(15.0);
    c.shadow(
        &sh,
        Drop {
            dx: 0.0,
            dy: 5.0,
            blur: 13.0,
            col: th.index_shadow,
        },
    );
    c.fill(&sh, th.index_fill);
    c.clip(&sh, 1.0, |l| {
        l.fill(&rect(mb.x, mb.y, mb.w, 38.0), col_alpha(th.accent, 0.10));
        bar(l, th, Rect::new(mb.x, mb.y, mb.w, 3.4));
    });
    c.stroke(&sh, 1.5, th.index_border);
    let m = spec.month_number();
    let title = if spec.is_bday {
        format!("{m}월 생일 목록")
    } else {
        format!("{m}월 데뷔 기념일 목록")
    };
    c.text_mid(
        left(txt(14.2, Face::XBold), &title, mb.x + 18.0, mb.y + 20.0),
        th.ink,
    );
    let total = format!("총 {}명", spec.entries.len());
    c.text_mid(
        right(
            txt(12.5, Face::Bold),
            &total,
            mb.right() - 18.0,
            mb.y + 20.0,
        ),
        th.sub_ink,
    );
}

fn bar(c: &mut Canvas<'_>, th: &Look, b: Rect) {
    c.fill_linear(
        &b.shape(),
        &Linear {
            from: pt(b.x, b.y),
            to: pt(b.right(), b.y),
            stops: &[stop(0.0, th.accent), stop(1.0, th.index_bar_end)],
        },
    );
}

struct Grid {
    cols: usize,
    rows_per_col: usize,
    col_w: f64,
    col_gap: f64,
    row_h: f64,
    start_y: f64,
    compact: bool,
}

fn grid(mb: Rect, cols: usize, total: usize) -> (Grid, f64, f64) {
    let col_gap = 22.0;
    let rows_per_col = total.div_ceil(cols);
    let col_w = (mb.w - 36.0 - float(cols - 1) * col_gap) / float(cols);
    let body_top = mb.y + 38.0;
    let body_avail = mb.h - 46.0;
    let row_h = 28f64.min(body_avail / float(rows_per_col.max(1)));
    let start_y = body_top + (body_avail - float(rows_per_col) * row_h) / 2.0 + row_h / 2.0;
    let g = Grid {
        cols,
        rows_per_col,
        col_w,
        col_gap,
        row_h,
        start_y,
        compact: cols == 3 && mb.w < 760.0,
    };
    (g, body_top, body_avail)
}

pub fn month_index(c: &mut Canvas<'_>, px: &Prism<'_, '_>, grid_bottom: f64) -> f64 {
    let (spec, th) = (px.spec, px.th);
    let (mb, next) = index_box(px, grid_bottom);
    chrome(c, px, mb);
    let cols = if spec.entries.len() > 6 || px.lay.cal.trailing < 3 {
        3
    } else {
        2
    };
    let max_slots = cols * 5;
    let (shown, overflow) = if spec.entries.len() > max_slots {
        (
            &spec.entries[..max_slots - 1],
            spec.entries.len() - (max_slots - 1),
        )
    } else {
        (&spec.entries[..], 0)
    };
    let total = shown.len() + usize::from(overflow > 0);
    let (g, body_top, body_avail) = grid(mb, cols, total);
    for col in 1..cols {
        let vx = mb.x + 18.0 + float(col) * g.col_w + (float(col) - 0.5) * g.col_gap;
        c.fill(
            &rect(vx, body_top + 6.0, 1.0, (body_avail - 12.0).max(8.0)),
            th.quiet_border,
        );
    }
    for i in 0..total {
        let (col, row) = (i / g.rows_per_col, i % g.rows_per_col);
        if col >= g.cols {
            break;
        }
        let ix = mb.x + 18.0 + float(col) * (g.col_w + g.col_gap);
        let iy = g.start_y + float(row) * g.row_h;
        if i == shown.len() && overflow > 0 {
            let more = format!("외 {overflow}명");
            c.text_mid(
                left(txt(12.5, Face::Bold), &more, ix + 12.0, iy),
                th.sub_ink,
            );
            continue;
        }
        entry_row(c, px, &shown[i], (ix, iy, &g));
    }
    next
}

fn entry_row(c: &mut Canvas<'_>, px: &Prism<'_, '_>, e: &Celebrant<'_>, at: (f64, f64, &Grid)) {
    let (spec, th) = (px.spec, px.th);
    let (ix, iy, g) = at;
    c.fill(&circle(ix + 3.5, iy, 3.3), colors(th, e).bar);
    let (date, date_w) = if g.compact {
        (format!("{:02}일", e.day), 34.0)
    } else {
        let dow = dow_ko(spec.year, spec.month, e.day);
        (
            format!("{:02}.{:02} {dow}", spec.month_number(), e.day),
            60.0,
        )
    };
    c.text_mid(
        left(txt(12.2, Face::Bold), &date, ix + 12.0, iy),
        th.sub_ink,
    );
    let name_x = ix + 12.0 + date_w;
    let end = ix + g.col_w;
    if spec.is_bday {
        let nt = txt(13.5, Face::XBold);
        let name = clamp(c.f, nt, &e.short_name, end - name_x);
        c.text_mid(left(nt, &name, name_x, iy), th.ink);
        let rem = end - (name_x + c.f.width(nt, &name) + 8.0);
        if rem > 28.0 && !e.unit.is_empty() {
            let ut = txt(11.5, Face::Regular);
            let unit = clamp(c.f, ut, &e.unit, rem);
            c.text_mid(right(ut, &unit, end, iy), th.sub_ink);
        }
        return;
    }
    let ord = format!("{}주년", e.ordinal);
    let ot = txt(11.8, Face::XBold);
    let ow = c.f.width(ot, &ord);
    c.text_mid(right(ot, &ord, end, iy), th.accent);
    let nt = txt(13.2, Face::XBold);
    let name = clamp(c.f, nt, &e.short_name, end - ow - 6.0 - name_x);
    c.text_mid(left(nt, &name, name_x, iy), th.ink);
}

pub fn multi_day_cards(c: &mut Canvas<'_>, px: &Prism<'_, '_>, start_top: f64) {
    let lay = px.lay;
    let mut sy = start_top + lay.detail_gap;
    let scale = (lay.detail_card_h / 158.0).min(1.0);
    for d in &lay.multi_days {
        let Some(list) = px.by_day.get(d).filter(|l| !l.is_empty()) else {
            continue;
        };
        let sb = Rect::new(GRID_PAD_X, sy, WIDTH - GRID_PAD_X * 2.0, lay.detail_card_h);
        day_card(c, px, (sb, scale, *d), list);
        sy += lay.detail_card_h + lay.detail_gap;
    }
}

fn card_titles(px: &Prism<'_, '_>, day: i32, list: &[&Celebrant<'_>]) -> (String, String) {
    let spec = px.spec;
    let (unit, ordinal) = shared_group_info(list);
    let dow = dow_ko(spec.year, spec.month, day);
    let mut head = format!("{}월 {day}일 ({dow})", spec.month_number());
    if !unit.is_empty() {
        head.push_str(" · ");
        head.push_str(&unit);
    }
    let n = list.len();
    let tag = if spec.is_bday {
        format!("생일 · {n}명")
    } else if ordinal > 0 {
        format!("데뷔 {ordinal}주년 · {n}명")
    } else {
        format!("데뷔 기념일 · {n}명")
    };
    (head, tag)
}

fn day_card(c: &mut Canvas<'_>, px: &Prism<'_, '_>, at: (Rect, f64, i32), list: &[&Celebrant<'_>]) {
    let th = px.th;
    let (sb, s, day) = at;
    let sh = sb.rrect(16.0);
    c.shadow(
        &sh,
        Drop {
            dx: 0.0,
            dy: 5.0,
            blur: 13.0,
            col: th.card_shadow,
        },
    );
    c.fill_linear(
        &sh,
        &Linear {
            from: pt(sb.x, sb.y),
            to: pt(sb.x, sb.bottom()),
            stops: &[stop(0.0, th.card_fill0), stop(1.0, th.card_fill1)],
        },
    );
    c.clip(&sh, 1.0, |l| {
        l.fill(
            &rect(sb.x, sb.y, sb.w, 38.0 * s),
            col_alpha(th.accent, 0.11),
        );
        bar(l, th, Rect::new(sb.x, sb.y, sb.w, 3.6));
    });
    c.stroke(&sh, 1.6, th.index_border);
    let (head, tag) = card_titles(px, day, list);
    c.text_mid(
        left(
            txt(15.2 * s, Face::XBold),
            &head,
            sb.x + 18.0,
            sb.y + 19.0 * s,
        ),
        th.ink,
    );
    cell_badge(
        c,
        &th.cell_badge,
        (sb.right() - 16.0, sb.y + 9.0 * s, 21.0 * s),
        &tag,
    );
    card_members(c, th, (sb, s), list);
}

fn card_members(c: &mut Canvas<'_>, th: &Look, at: (Rect, f64), list: &[&Celebrant<'_>]) {
    let (sb, s) = at;
    let slot_w = (sb.w - 24.0) / float(list.len());
    let ix = sb.x + 12.0;
    let name_t = txt(14.8 * s, Face::XBold);
    let full_t = txt(11.0 * s, Face::Regular);
    for (i, e) in list.iter().enumerate() {
        if i > 0 {
            let x = ix + float(i) * slot_w;
            c.fill(
                &rect(x, sb.y + 50.0 * s, 1.0, sb.h - 64.0 * s),
                th.plate_sep,
            );
        }
        let scx = ix + float(i) * slot_w + slot_w / 2.0;
        let disc = Disc {
            cx: scx,
            cy: sb.y + 82.0 * s,
            r: 29.5 * s,
        };
        hero_portrait(c, disc, e, colors(th, e).bar);
        let name = clamp(c.f, name_t, &e.short_name, slot_w - 12.0);
        c.text_mid(center(name_t, &name, scx, sb.y + 127.0 * s), th.ink);
        let full = clamp(c.f, full_t, &e.full_name, slot_w - 12.0);
        c.text_mid(center(full_t, &full, scx, sb.y + 144.0 * s), th.sub_ink);
    }
}
