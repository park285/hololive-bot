use time::{Date, Month};

use super::dates::add_days;
use super::extracted::PrintedPeriod;

#[cfg(test)]
mod tests;

const DAYS_IN_WEEK: i64 = 7;

pub(super) fn possible_start_years(posted: Date) -> (i32, i32) {
    (
        add_days(posted, 1 - DAYS_IN_WEEK).year(),
        add_days(posted, DAYS_IN_WEEK).year(),
    )
}

fn iso_weekday(day: Date) -> i64 {
    i64::from(day.weekday().number_from_monday())
}

fn days_apart(a: Date, b: Date) -> i64 {
    (a - b).whole_days().abs()
}

fn matches_printed(day: Date, month: i64, day_of_month: i64, weekday: i64) -> bool {
    (day_of_month == 0 || i64::from(day.day()) == day_of_month)
        && (month == 0 || i64::from(u8::from(day.month())) == month)
        && (weekday == 0 || iso_weekday(day) == weekday)
}

impl PrintedPeriod {
    pub(super) fn week(&self, posted: Date) -> Result<(Date, Date), &'static str> {
        if self.first_day == 0 {
            return Err("first date is not printed");
        }
        if self.first_month == 0 && self.first_weekday == 0 {
            return Err("first date has neither month nor weekday");
        }
        if self.last_day == 0 && self.first_weekday == 0 {
            return Err("first date has no weekday and last date is not printed");
        }
        let first = self
            .first_date(posted)
            .ok_or("printed first date does not exist")?;
        let last = add_days(first, DAYS_IN_WEEK - 1);
        if !matches_printed(last, self.last_month, self.last_day, self.last_weekday) {
            return Err("printed period is not seven days");
        }
        if days_apart(first, posted) > DAYS_IN_WEEK || posted > last {
            return Err("printed week is neither the posting week nor the next");
        }
        Ok((first, last))
    }

    fn first_date(&self, posted: Date) -> Option<Date> {
        let day = u8::try_from(self.first_day).ok()?;
        (posted.year() - 1..=posted.year() + 1)
            .flat_map(|year| (1..=12_u8).map(move |month| (year, month)))
            .filter_map(|(year, month)| {
                let month = Month::try_from(month).ok()?;
                Date::from_calendar_date(year, month, day).ok()
            })
            .filter(|candidate| {
                matches_printed(
                    *candidate,
                    self.first_month,
                    self.first_day,
                    self.first_weekday,
                )
            })
            .min_by_key(|candidate| days_apart(*candidate, posted))
    }
}

pub(super) fn matches_week(
    period: &PrintedPeriod,
    posted: Date,
    week_start: Date,
    week_end: Date,
) -> bool {
    period
        .week(posted)
        .is_ok_and(|(start, end)| start == week_start && end == week_end)
}
