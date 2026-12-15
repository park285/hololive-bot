use time::Month;

use super::model::{days_in_month, first_weekday};

pub const GRID_PAD_X: f64 = 40.0;
pub const GRID_CELL_W: f64 = 150.0;
pub const GRID_CELL_GAP: f64 = 8.0;

pub const POSTER_BOARD_X: f64 = 20.0;
pub const POSTER_BOARD_H: f64 = 860.0;
pub const POSTER_BOARD_W: f64 = 1560.0;
pub const POSTER_GRID_X: f64 = 36.0;
pub const POSTER_COL_W: f64 = 156.0;
pub const POSTER_GRID_W: f64 = 1092.0;
pub const POSTER_OBI_H: f64 = 7.0;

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

pub struct Board {
    pub cal: MonthGrid,
    pub head_top: f64,
    pub head_h: f64,
    pub horizon_gap: f64,
    pub dow_h: f64,
    pub row_h: f64,
    pub total_h: f64,
    pub width: f64,
}

impl Board {
    pub fn new(cal: MonthGrid, empty: bool) -> Self {
        let mut b = Self {
            cal,
            head_top: 8.0,
            head_h: 110.0,
            horizon_gap: 14.0,
            dow_h: 32.0,
            row_h: 0.0,
            total_h: 900.0,
            width: if empty {
                (1600.0 - 2.0 * GRID_PAD_X - 6.0 * GRID_CELL_GAP) / 7.0
            } else {
                GRID_CELL_W
            },
        };
        b.row_h = (b.total_h - 42.0 - b.grid_top() - (cal.weeks_f() - 1.0) * GRID_CELL_GAP)
            / cal.weeks_f();
        b
    }

    pub fn grid_top(&self) -> f64 {
        self.head_top + self.head_h + self.horizon_gap + self.dow_h + 8.0
    }

    pub fn grid_h(&self) -> f64 {
        self.cal.weeks_f() * self.row_h + (self.cal.weeks_f() - 1.0) * GRID_CELL_GAP
    }
}

pub struct Poster {
    pub cal: MonthGrid,
    pub board_top: f64,
    pub mast_h: f64,
    pub dow_h: f64,
    pub row_h: f64,
    pub col_w: f64,
    pub grid_w: f64,
}

impl Poster {
    pub fn new(cal: MonthGrid, empty: bool) -> Self {
        let grid_w = if empty {
            1600.0 - 2.0 * POSTER_GRID_X
        } else {
            POSTER_GRID_W
        };
        let mut p = Self {
            cal,
            board_top: 20.0,
            mast_h: 101.0,
            dow_h: 34.0,
            row_h: 0.0,
            col_w: grid_w / 7.0,
            grid_w,
        };
        p.row_h = (862.0 - p.grid_top() - p.dow_h) / cal.weeks_f();
        p
    }

    pub fn grid_top(&self) -> f64 {
        self.board_top + POSTER_OBI_H + self.mast_h
    }

    pub fn table_h(&self) -> f64 {
        self.dow_h + self.cal.weeks_f() * self.row_h
    }
}
