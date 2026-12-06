use std::cmp::Ordering;

use time::Date;

use super::Status;
use super::layout::{TimeKind, time_label};
use super::prepare::{DAYS_PER_WEEK, Day, Slot};
use crate::draw::num::float;
use crate::draw::text::{Face, Fonts, Txt, txt};

pub const TOP: f64 = 247.0;
pub const BOTTOM: f64 = 1386.0;
const CAPACITY: f64 = BOTTOM - TOP;
pub const TITLE_X: f64 = 262.0;
pub const RIGHT: f64 = 1016.0;
const PAD: f64 = 12.0;
const ROW_GAP: f64 = 19.0;
pub const TITLE_LH: f64 = 58.0;
pub const DETAIL_LH: f64 = 44.0;
const CONTINUED: &str = "방송 내용 계속";

pub const TITLE_TEXT: Txt = txt(49.0, Face::XBold);
pub const DETAIL_TEXT: Txt = txt(36.0, Face::Regular);
pub const CLOCK_TEXT: Txt = txt(48.0, Face::Bold);

pub struct Page {
    pub groups: Vec<Group>,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub date: Date,
    pub rows: Vec<Row>,
    pub start: usize,
    pub total: usize,
    pub mixed: bool,
    pub y: f64,
    pub h: f64,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub title: Vec<String>,
    pub detail: Vec<String>,
    pub label: String,
    pub kind: TimeKind,
    pub status: Status,
    pub marked: bool,
    pub ordinal: usize,
    pub y: f64,
    pub h: f64,
}

struct Scan {
    end: usize,
    word: usize,
    balanced: usize,
    clause: usize,
}

fn scan(f: &Fonts<'_>, t: Txt, s: &str, widths: (f64, f64, f64, f64)) -> Scan {
    let (limit, next, remaining, space) = widths;
    let mut sc = Scan {
        end: s.len(),
        word: 0,
        balanced: 0,
        clause: 0,
    };
    let (mut w, mut best) = (0.0, f64::INFINITY);
    for (i, r) in s.char_indices() {
        if r == ' ' {
            sc.word = i;
            let tail = remaining - w - space;
            let cost = (w / limit - tail / next).abs();
            if tail <= next && cost < best {
                (sc.balanced, best) = (sc.word, cost);
            }
        }
        w += f.glyph(t.face, r).adv * t.size;
        if w > limit {
            sc.end = i;
            break;
        }
        if "·/|—".contains(r) {
            sc.word = i + r.len_utf8();
            let mut tail = remaining - w;
            if s[sc.word..].starts_with(' ') {
                tail -= space;
            }
            if tail <= next {
                sc.clause = sc.word;
            }
        }
    }
    sc
}

pub fn wrap(f: &Fonts<'_>, t: Txt, text: &str, limits: (f64, f64)) -> Vec<String> {
    let (first, next) = limits;
    let mut lines = Vec::new();
    let mut s = text;
    let mut remaining = f.width(t, s);
    let space = f.width(t, " ");
    let mut limit = first;
    while !s.is_empty() {
        if remaining <= limit {
            lines.push(s.to_owned());
            return lines;
        }
        let sc = scan(f, t, s, (limit, next, remaining, space));
        let mut end = [sc.clause, sc.balanced, sc.word]
            .into_iter()
            .find(|&e| e > 0)
            .unwrap_or(sc.end);
        if end == 0 {
            end = s.chars().next().map_or(s.len(), char::len_utf8);
        }
        lines.push(s[..end].trim_end_matches(' ').to_owned());
        let tail = s[end..].trim_start_matches(' ');
        remaining -= f.width(t, &s[..s.len() - tail.len()]);
        s = tail;
        limit = next;
    }
    lines
}

fn row_height(title: usize, detail: usize) -> f64 {
    let mut h = float(title) * TITLE_LH;
    if detail != 0 {
        h += 4.0 + float(detail) * DETAIL_LH;
    }
    h
}

fn detail_text(s: &Slot) -> String {
    let sub = s.sub.strip_prefix('(').unwrap_or(&s.sub);
    let mut sub = sub.strip_suffix(')').unwrap_or(sub).to_owned();
    if !s.tags.is_empty() {
        if !sub.is_empty() {
            sub.push_str(" · ");
        }
        sub.push_str(&s.tags.join(" · "));
    }
    sub
}

fn measure_row(f: &Fonts<'_>, s: &Slot, ordinal: usize) -> Row {
    let (label, kind) = time_label(s);
    let width = RIGHT - TITLE_X;
    let first = if label.is_empty() {
        width - 8.0
    } else {
        width - f.width(CLOCK_TEXT, &label).max(151.0) - 24.0
    };
    let title = wrap(f, TITLE_TEXT, &s.main, (first, width - 8.0));
    let detail = wrap(
        f,
        DETAIL_TEXT,
        &detail_text(s),
        (width - 12.0, width - 12.0),
    );
    let h = row_height(title.len(), detail.len());
    Row {
        title,
        detail,
        label,
        kind,
        status: s.status,
        marked: s.highlight,
        ordinal,
        y: 0.0,
        h,
    }
}

impl Row {
    pub const fn lines(&self) -> usize {
        self.title.len() + self.detail.len()
    }

    fn segment(&self, from: usize, to: usize) -> Self {
        let titles = self.title.len();
        let mut r = self.clone();
        r.title = self.title[from.min(titles)..to.min(titles)].to_vec();
        r.detail = self.detail[from.saturating_sub(titles)..to.saturating_sub(titles)].to_vec();
        if from > 0 {
            r.title.insert(0, CONTINUED.to_owned());
        }
        r.h = row_height(r.title.len(), r.detail.len());
        r
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Piece {
    day: usize,
    lo: usize,
    hi: usize,
    from: usize,
    to: usize,
    content: f64,
}

pub struct Pieces {
    groups: Vec<Group>,
    list: Vec<Piece>,
}

impl Pieces {
    fn height(&self, p: Piece) -> f64 {
        let day = &self.groups[p.day];
        let split = p.hi > p.lo
            && (day.rows[p.lo].ordinal != 0 || day.rows[p.hi - 1].ordinal + 1 != day.total);
        let minimum: f64 = if split { 194.0 } else { 111.0 };
        let mut h = p.content + 2.0 * PAD;
        if p.from > 0 {
            h += TITLE_LH;
            if p.from > day.rows[p.lo].title.len() {
                h += 4.0;
            }
        }
        minimum.max(h)
    }

    fn group(&self, p: Piece) -> Group {
        let mut g = self.groups[p.day].clone();
        g.rows = g.rows[p.lo..p.hi].to_vec();
        g.h = self.height(p);
        let Some(first) = g.rows.first() else {
            return g;
        };
        g.start = first.ordinal;
        let last = g.rows.len() - 1;
        if p.from != 0 || p.to != g.rows[last].lines() {
            if last == 0 {
                g.rows[0] = g.rows[0].segment(p.from, p.to);
            } else {
                g.rows[0] = g.rows[0].segment(p.from, g.rows[0].lines());
                g.rows[last] = g.rows[last].segment(0, p.to);
            }
        }
        g
    }

    fn splits(&self, p: Piece) -> bool {
        p.hi > 0 && p.to < self.groups[p.day].rows[p.hi - 1].lines()
    }
}

const fn join(mut p: Piece, q: Piece) -> Piece {
    if p.hi == q.lo {
        p.content += ROW_GAP;
    }
    p.hi = q.hi;
    p.to = q.to;
    p.content += q.content;
    p
}

fn day_group(f: &Fonts<'_>, d: &Day) -> Group {
    let mut g = Group {
        date: d.date,
        rows: Vec::with_capacity(d.slots.len()),
        start: 0,
        total: d.slots.len(),
        mixed: false,
        y: 0.0,
        h: 0.0,
    };
    for (i, s) in d.slots.iter().enumerate() {
        g.mixed = g.mixed || s.status == Status::Off || s.status == Status::Cancelled;
        g.rows.push(measure_row(f, s, i));
    }
    g
}

fn line_pieces(row: &Row, p: Piece, out: &mut Vec<Piece>) {
    for k in 0..row.lines() {
        let h = match k.cmp(&row.title.len()) {
            Ordering::Less => TITLE_LH,
            Ordering::Equal => DETAIL_LH + 4.0,
            Ordering::Greater => DETAIL_LH,
        };
        out.push(Piece {
            from: k,
            to: k + 1,
            content: h,
            ..p
        });
    }
}

pub fn pieces(f: &Fonts<'_>, days: &[Day]) -> Pieces {
    let mut ps = Pieces {
        groups: Vec::with_capacity(days.len()),
        list: Vec::with_capacity(days.len()),
    };
    for d in days {
        let day = ps.groups.len();
        ps.groups.push(day_group(f, d));
        let rows = &ps.groups[day].rows;
        let mut whole = Piece {
            day,
            lo: 0,
            hi: rows.len(),
            from: 0,
            to: 0,
            content: float(rows.len().saturating_sub(1)) * ROW_GAP,
        };
        for r in rows {
            whole.content += r.h;
        }
        if let Some(last) = rows.last() {
            whole.to = last.lines();
        }
        if ps.height(whole) <= CAPACITY {
            ps.list.push(whole);
            continue;
        }
        let mut out = Vec::new();
        for (i, row) in ps.groups[day].rows.iter().enumerate() {
            let p = Piece {
                day,
                lo: i,
                hi: i + 1,
                from: 0,
                to: row.lines(),
                content: row.h,
            };
            if ps.height(p) <= CAPACITY {
                out.push(p);
            } else {
                line_pieces(row, p, &mut out);
            }
        }
        ps.list.extend(out);
    }
    ps
}

#[derive(Clone, Copy, Default)]
struct Cut {
    pages: usize,
    breaks: usize,
    next: usize,
    penalty: f64,
}

const fn better(n: usize, breaks: usize, cost: f64, cur: &Cut) -> bool {
    n < cur.pages
        || n == cur.pages && (breaks < cur.breaks || breaks == cur.breaks && cost < cur.penalty)
}

fn best_from(ps: &Pieces, best: &[Cut], i: usize) -> Cut {
    let mut cut = Cut {
        pages: best.len(),
        ..Cut::default()
    };
    let mut current: Option<Piece> = None;
    let mut used = 0.0;
    for j in i..ps.list.len() {
        let p = ps.list[j];
        let cur = match current {
            Some(c) if c.day == p.day => {
                used -= ps.height(c);
                join(c, p)
            }
            _ => p,
        };
        current = Some(cur);
        used += ps.height(cur);
        let spare = CAPACITY - used;
        if spare < 0.0 {
            if used - ps.height(cur) + cur.content + 2.0 * PAD > CAPACITY {
                break;
            }
            continue;
        }
        let tail = best[j + 1];
        let (n, cost) = (tail.pages + 1, tail.penalty + spare * spare);
        let breaks = tail.breaks + usize::from(ps.splits(p));
        if better(n, breaks, cost, &cut) {
            cut = Cut {
                pages: n,
                breaks,
                next: j + 1,
                penalty: cost,
            };
        }
    }
    cut
}

pub fn layout(ps: &Pieces) -> Vec<Page> {
    let mut best = vec![Cut::default(); ps.list.len() + 1];
    for i in (0..ps.list.len()).rev() {
        best[i] = best_from(ps, &best, i);
    }
    let mut pages = Vec::with_capacity(best[0].pages);
    let mut i = 0;
    while i < ps.list.len() {
        pages.push(position(ps, &ps.list[i..best[i].next]));
        i = best[i].next;
    }
    pages
}

fn position(ps: &Pieces, mut list: &[Piece]) -> Page {
    let mut page = Page {
        groups: Vec::with_capacity(list.len().min(DAYS_PER_WEEK)),
    };
    let (mut spare, mut units) = (CAPACITY, 0.0);
    while let Some((&first, rest)) = list.split_first() {
        let mut p = first;
        list = rest;
        while let Some((&q, rest)) = list.split_first().filter(|(q, _)| q.day == p.day) {
            p = join(p, q);
            list = rest;
        }
        let g = ps.group(p);
        spare -= g.h;
        units += float(g.rows.len()) + 0.75;
        page.groups.push(g);
    }
    let unit = (spare / units).min(43.0);
    let padding = ((spare - unit * units) / float(page.groups.len())).min(32.0);
    let mut y = TOP;
    for g in &mut page.groups {
        g.h += unit * (float(g.rows.len()) + 0.75) + padding;
        g.y = y;
        let gap = ROW_GAP + unit * 0.65;
        let mut inner = gap * float(g.rows.len().saturating_sub(1));
        for r in &g.rows {
            inner += r.h;
        }
        let mut row_y = y + (g.h - inner) / 2.0;
        for r in &mut g.rows {
            r.y = row_y;
            row_y += r.h + gap;
        }
        y += g.h;
    }
    page
}
