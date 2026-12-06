use std::collections::{BTreeSet, HashSet};

use hololive_shared::member::Member;
use time::{Month, OffsetDateTime, UtcOffset};

use crate::bot::render::calendar::CalendarMonth;
use crate::bot::render::metrics::Mode;

const KST: UtcOffset = match UtcOffset::from_hms(9, 0, 0) {
    Ok(offset) => offset,
    Err(_) => UtcOffset::UTC,
};
const MONTH_OFFSETS: [i32; 3] = [0, 1, -1];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::bot::render) struct Dirty {
    pub(in crate::bot::render) full_calendar: bool,
    pub(in crate::bot::render) full_schedule: bool,
    pub(in crate::bot::render) calendar_months: BTreeSet<CalendarMonth>,
    pub(in crate::bot::render) schedule_members: HashSet<i32>,
    pub(in crate::bot::render) schedule_channels: HashSet<String>,
    pub(in crate::bot::render) profile_members: HashSet<i32>,
    pub(in crate::bot::render) profile_channels: HashSet<String>,
}

pub(in crate::bot::render) struct Selection {
    pub(in crate::bot::render) members: Vec<Member>,
    pub(in crate::bot::render) profile_months: BTreeSet<CalendarMonth>,
    pub(in crate::bot::render) fallback_full_calendar: bool,
}

impl Dirty {
    pub(in crate::bot::render) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub(in crate::bot::render) fn needs_members(&self) -> bool {
        self.full_schedule
            || !self.schedule_members.is_empty()
            || !self.schedule_channels.is_empty()
            || self.has_profile()
    }

    pub(in crate::bot::render) fn has_profile(&self) -> bool {
        !self.profile_members.is_empty() || !self.profile_channels.is_empty()
    }

    pub(in crate::bot::render) fn merge_member_work(&mut self, other: Self) {
        self.full_schedule |= other.full_schedule;
        self.schedule_members.extend(other.schedule_members);
        self.schedule_channels.extend(other.schedule_channels);
        self.profile_members.extend(other.profile_members);
        self.profile_channels.extend(other.profile_channels);
    }

    pub(in crate::bot::render) fn calendar_targets(
        &self,
        adjacent: &[CalendarMonth],
        profile_months: &BTreeSet<CalendarMonth>,
    ) -> (Vec<CalendarMonth>, Mode) {
        if self.full_calendar {
            return (adjacent.to_vec(), Mode::Full);
        }
        let merged: BTreeSet<CalendarMonth> = self
            .calendar_months
            .union(profile_months)
            .copied()
            .collect();
        (merged.into_iter().collect(), Mode::Dirty)
    }

    pub(in crate::bot::render) fn select(
        &self,
        members: Vec<Member>,
        adjacent: &[CalendarMonth],
    ) -> Selection {
        let mut matched_members = HashSet::new();
        let mut matched_channels = HashSet::new();
        let mut profile_months = BTreeSet::new();
        let mut selected = Vec::new();
        for member in members {
            let by_id = self.profile_members.contains(&member.id);
            let by_channel = self.profile_channels.contains(&member.channel_id);
            if by_id {
                matched_members.insert(member.id);
            }
            if by_channel {
                matched_channels.insert(member.channel_id.clone());
            }
            let profile_hit = by_id || by_channel;
            if profile_hit {
                profile_months.extend(celebration_months(&member, adjacent));
            }
            if self.wants_schedule(&member, profile_hit) {
                selected.push(member);
            }
        }
        let fallback_full_calendar = self.has_profile()
            && (matched_members.len() < self.profile_members.len()
                || matched_channels.len() < self.profile_channels.len());
        Selection {
            members: selected,
            profile_months,
            fallback_full_calendar,
        }
    }

    fn wants_schedule(&self, member: &Member, profile_hit: bool) -> bool {
        !member.is_graduated
            && (self.full_schedule
                || profile_hit
                || self.schedule_members.contains(&member.id)
                || self.schedule_channels.contains(&member.channel_id))
    }
}

fn celebration_months(member: &Member, adjacent: &[CalendarMonth]) -> Vec<CalendarMonth> {
    let months = [member.birthday, member.debut_date].map(|d| d.map(|d| u8::from(d.month())));
    adjacent
        .iter()
        .copied()
        .filter(|target| months.contains(&Some(target.month)))
        .collect()
}

pub(in crate::bot::render) fn adjacent_months(now: OffsetDateTime) -> Vec<CalendarMonth> {
    let local = now.to_offset(KST);
    let base = local.year() * 12 + i32::from(u8::from(local.month())) - 1;
    MONTH_OFFSETS
        .iter()
        .map(|offset| {
            let index = base + offset;
            let month = Month::try_from(u8::try_from(index.rem_euclid(12) + 1).unwrap_or(1))
                .unwrap_or(Month::January);
            CalendarMonth {
                year: index.div_euclid(12),
                month: u8::from(month),
            }
        })
        .collect()
}

pub(in crate::bot::render) const fn jst_day(now: OffsetDateTime) -> time::Date {
    now.to_offset(KST).date()
}
