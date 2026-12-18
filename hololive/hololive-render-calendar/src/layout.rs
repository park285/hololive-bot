use hololive_render::draw::num::{ceil, float, int};
use time::Month;

use super::model::{days_in_month, first_weekday};

pub const GRID_PAD_X: f64 = 40.0;
pub const GRID_CELL_W: f64 = 136.0;
pub const GRID_CELL_GAP: f64 = 8.0;

pub const POSTER_BOARD_X: f64 = 20.0;
pub const POSTER_BOARD_W: f64 = 1040.0;
pub const POSTER_GRID_X: f64 = 36.0;
pub const POSTER_COL_W: f64 = 144.0;
pub const POSTER_GRID_W: f64 = 1008.0;
pub const POSTER_OBI_H: f64 = 7.0;

const MAX_H: f64 = hololive_render::draw::canvas::Canvas::CARD_HEIGHT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonthGrid {
    pub weeks: i32,
    pub first_wd: i32,
    pub days: i32,
    pub trailing: i32,
}

impl MonthGrid {
    pub fn new(year: i32, month: Month) -> Self {
        let first_wd = first_weekday(year, month);
        let days = days_in_month(year, month);
        let weeks = (first_wd + days + 6) / 7;
        Self {
            weeks,
            first_wd,
            days,
            trailing: weeks * 7 - (first_wd + days),
        }
    }

    pub const fn day_at(self, week: i32, col: i32) -> i32 {
        week * 7 + col - self.first_wd + 1
    }

    pub fn weeks_f(self) -> f64 {
        f64::from(self.weeks)
    }
}

pub fn multi_days<T>(by_day: &std::collections::BTreeMap<i32, Vec<T>>) -> Vec<i32> {
    by_day
        .iter()
        .filter(|(_, list)| (2..=6).contains(&list.len()))
        .map(|(d, _)| *d)
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Board {
    pub head_top: f64,
    pub head_h: f64,
    pub horizon_gap: f64,
    pub dow_h: f64,
    pub grid_top_gap: f64,
    pub row_h: f64,
    pub extra_index_h: f64,
    pub detail_card_h: f64,
    pub detail_gap: f64,
    pub foot_h: f64,
    pub cal: MonthGrid,
    pub multi_days: Vec<i32>,
    pub total_h: f64,
    entries: usize,
}

impl Board {
    pub fn new(cal: MonthGrid, candidates: Vec<i32>, entries: usize) -> Self {
        let multi_days = if candidates.len() <= 2 {
            candidates
        } else {
            Vec::new()
        };
        let mut lay = Self {
            head_top: 28.0,
            head_h: 144.0,
            horizon_gap: 18.0,
            dow_h: 34.0,
            grid_top_gap: 10.0,
            row_h: 172.0,
            extra_index_h: 0.0,
            detail_card_h: 158.0,
            detail_gap: 14.0,
            foot_h: 44.0,
            cal,
            multi_days,
            total_h: 0.0,
            entries,
        };
        lay.update();
        lay.tighten();
        lay.expand();
        lay
    }

    pub fn grid_top(&self) -> f64 {
        self.head_top + self.head_h + self.horizon_gap + self.dow_h + self.grid_top_gap
    }

    pub fn grid_h(&self) -> f64 {
        self.cal.weeks_f() * self.row_h + f64::from(self.cal.weeks - 1) * GRID_CELL_GAP
    }

    fn update(&mut self) {
        self.extra_index_h = 0.0;
        if self.cal.trailing < 3 && self.entries > 0 {
            let rows = self.entries.min(15).div_ceil(3);
            self.extra_index_h = self.detail_gap + 40.0 + float(rows) * 26.0 + 12.0;
        }
        let detail = float(self.multi_days.len()) * (self.detail_card_h + self.detail_gap);
        self.total_h = f64::from(ceil(
            self.grid_top() + self.grid_h() + self.extra_index_h + detail + self.foot_h,
        ));
    }

    fn tighten(&mut self) {
        if self.total_h > MAX_H && self.multi_days.len() > 1 {
            self.multi_days.truncate(1);
            self.update();
        }
        if self.total_h > MAX_H {
            self.head_top = 22.0;
            self.head_h = 128.0;
            self.horizon_gap = 14.0;
            self.dow_h = 30.0;
            self.grid_top_gap = 8.0;
            self.detail_card_h = 144.0;
            self.detail_gap = 10.0;
            self.foot_h = 38.0;
            self.update();
        }
        if self.total_h > MAX_H {
            let excess = self.total_h - MAX_H;
            self.row_h = 136f64.max(self.row_h - (excess / self.cal.weeks_f()).ceil());
            self.update();
        }
        if self.total_h > MAX_H && !self.multi_days.is_empty() {
            self.multi_days.clear();
            self.update();
        }
        self.total_h = self.total_h.min(MAX_H);
    }

    fn grow_rows(&mut self) {
        let slack = MAX_H - self.total_h;
        if self.cal.weeks > 0 && slack > 0.0 {
            let max_row = if self.cal.weeks <= 4 { 280.0 } else { 236.0 };
            let room = self.cal.weeks_f() * (max_row - self.row_h).max(0.0);
            let add = (slack.min(room) / self.cal.weeks_f()).floor();
            if add > 0.0 {
                self.row_h += add;
                self.update();
            }
        }
    }

    fn grow_cards(&mut self) {
        let slack = MAX_H - self.total_h;
        if !self.multi_days.is_empty() && slack > 0.0 {
            let n = float(self.multi_days.len());
            let room = n * (184.0 - self.detail_card_h).max(0.0);
            let add = (slack.min(room) / n).floor();
            if add > 0.0 {
                self.detail_card_h += add;
                self.update();
            }
        }
    }

    fn expand(&mut self) {
        if self.total_h >= MAX_H {
            self.total_h = MAX_H;
            return;
        }
        self.grow_rows();
        self.grow_cards();
        let slack = MAX_H - self.total_h;
        if slack > 0.0 {
            let head_add = (slack * 0.28).min(18.0).floor();
            let gap_add = ((slack - head_add) * 0.35).min(14.0).floor();
            let grid_gap_add = ((slack - head_add - gap_add) * 0.35).min(10.0).floor();
            self.head_top += head_add;
            self.horizon_gap += gap_add;
            self.grid_top_gap += grid_gap_add;
            self.update();
        }
        let diff = MAX_H - self.total_h;
        if diff > 0.0 {
            self.foot_h += diff;
        }
        self.total_h = MAX_H;
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Poster {
    pub board_top: f64,
    pub mast_h: f64,
    pub dow_h: f64,
    pub row_h: f64,
    pub extra_idx_h: f64,
    pub extra_idx_pad: f64,
    pub roster_row_h: f64,
    pub board_bot: f64,
    pub outer_bot: f64,
    pub cal: MonthGrid,
    pub multi_days: Vec<i32>,
    pub total_h: f64,
    has_entries: bool,
    colophon_count: usize,
}

impl Poster {
    pub fn new(
        cal: MonthGrid,
        mut multi: Vec<i32>,
        has_entries: bool,
        colophon_count: usize,
    ) -> Self {
        multi.truncate(2);
        let mut lay = Self {
            board_top: 20.0,
            mast_h: 112.0,
            dow_h: 36.0,
            row_h: 158.0,
            extra_idx_h: 0.0,
            extra_idx_pad: 0.0,
            roster_row_h: 136.0,
            board_bot: 18.0,
            outer_bot: 20.0,
            cal,
            multi_days: multi,
            total_h: 0.0,
            has_entries,
            colophon_count,
        };
        lay.recompute();
        lay.tighten();
        lay.expand();
        lay
    }

    pub fn table_h(&self) -> f64 {
        let roster = float(self.multi_days.len()) * self.roster_row_h;
        self.dow_h + self.cal.weeks_f() * self.row_h + self.extra_idx_h + roster
    }

    pub fn board_h(&self) -> f64 {
        POSTER_OBI_H + self.mast_h + self.table_h() + self.board_bot
    }

    pub fn grid_top(&self) -> f64 {
        self.board_top + POSTER_OBI_H + self.mast_h
    }

    fn recompute(&mut self) {
        self.extra_idx_h = 0.0;
        if self.has_entries && self.cal.trailing < 3 {
            let rows = ((int(self.colophon_count) + 2) / 3).clamp(2, 5);
            self.extra_idx_h =
                104f64.max(38.0 + f64::from(rows) * 24.0 + 14.0) + self.extra_idx_pad;
        }
        self.total_h = f64::from(ceil(self.board_top + self.board_h() + self.outer_bot));
    }

    fn tighten(&mut self) {
        if self.total_h > MAX_H && self.multi_days.len() > 1 {
            self.multi_days.truncate(1);
            self.recompute();
        }
        if self.total_h > MAX_H {
            self.board_top = 16.0;
            self.mast_h = 100.0;
            self.dow_h = 32.0;
            self.roster_row_h = 128.0;
            self.board_bot = 14.0;
            self.outer_bot = 16.0;
            self.recompute();
        }
        if self.total_h > MAX_H {
            let excess = self.total_h - MAX_H;
            let weeks = f64::from(self.cal.weeks.max(1));
            self.row_h = 132f64.max(self.row_h - (excess / weeks).ceil());
            self.recompute();
        }
        if self.total_h > MAX_H && !self.multi_days.is_empty() {
            self.multi_days.clear();
            self.recompute();
        }
        self.total_h = self.total_h.min(MAX_H);
    }

    fn grow_rows(&mut self) {
        let slack = MAX_H - self.total_h;
        if self.cal.weeks > 0 && slack > 0.0 {
            let max_row = if self.cal.weeks <= 4 { 296.0 } else { 236.0 };
            let room = self.cal.weeks_f() * (max_row - self.row_h).max(0.0);
            let add = (slack.min(room) / self.cal.weeks_f()).floor();
            if add > 0.0 {
                self.row_h += add;
                self.recompute();
            }
        }
    }

    fn grow_roster(&mut self) {
        let slack = MAX_H - self.total_h;
        if !self.multi_days.is_empty() && slack > 0.0 {
            let n = float(self.multi_days.len());
            let room = n * (176.0 - self.roster_row_h).max(0.0);
            let add = (slack.min(room) / n).floor();
            if add > 0.0 {
                self.roster_row_h += add;
                self.recompute();
            }
        }
    }

    fn expand(&mut self) {
        if self.total_h >= MAX_H {
            self.total_h = MAX_H;
            return;
        }
        self.grow_rows();
        self.grow_roster();
        let slack = MAX_H - self.total_h;
        if self.extra_idx_h > 0.0 && slack > 0.0 {
            let add = slack.min(44.0).floor();
            if add > 0.0 {
                self.extra_idx_pad += add;
                self.recompute();
            }
        }
        let diff = MAX_H - self.total_h;
        if diff > 0.0 {
            self.board_bot += diff;
        }
        self.total_h = MAX_H;
    }
}
