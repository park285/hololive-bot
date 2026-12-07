use std::future::{self, Future};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use hololive_shared::contracts::alarm::subscription::{RoomSubscription, Subscribe, Unsubscribe};
use hololive_shared::contracts::alarm::{EventGradeRequest, EventGradeResponse};
use hololive_shared::member::{self, CalendarEntry, Member, Roster, celebrations_in_month};
use hololive_shared::postgres::Pool;

use super::error::HelpImageError;
use crate::alarmhttp;
use crate::bot::matcher::{Lookup, Matcher};
use crate::bot::render::calendar::CalendarMonth;
use crate::bot::render::{Calendar, CalendarError};

const CALENDAR_DB_DEADLINE: Duration = Duration::from_secs(10);

pub trait MemberLookup: Send + Sync {
    fn find_member_profile(
        &self,
        query: &str,
    ) -> impl Future<Output = Result<Lookup<Member>, member::Error>> + Send;

    fn member_by_channel_id(
        &self,
        channel_id: &str,
    ) -> impl Future<Output = Result<Option<Member>, member::Error>> + Send;

    fn roster(&self) -> impl Future<Output = Result<Arc<Roster>, member::Error>> + Send;
}

impl MemberLookup for Matcher {
    fn find_member_profile(
        &self,
        query: &str,
    ) -> impl Future<Output = Result<Lookup<Member>, member::Error>> + Send {
        Self::find_member_profile(self, query)
    }

    fn member_by_channel_id(
        &self,
        channel_id: &str,
    ) -> impl Future<Output = Result<Option<Member>, member::Error>> + Send {
        Self::member_by_channel_id(self, channel_id)
    }

    fn roster(&self) -> impl Future<Output = Result<Arc<Roster>, member::Error>> + Send {
        Self::roster(self)
    }
}

pub trait AlarmService: Send + Sync {
    fn subscribe(
        &self,
        request: &Subscribe,
    ) -> impl Future<Output = Result<bool, alarmhttp::Error>> + Send;

    fn unsubscribe(
        &self,
        request: &Unsubscribe,
    ) -> impl Future<Output = Result<bool, alarmhttp::Error>> + Send;

    fn room_view(
        &self,
        room_id: &str,
    ) -> impl Future<Output = Result<Vec<RoomSubscription>, alarmhttp::Error>> + Send;

    fn clear(&self, room_id: &str) -> impl Future<Output = Result<u64, alarmhttp::Error>> + Send;
}

impl AlarmService for alarmhttp::Client {
    fn subscribe(
        &self,
        request: &Subscribe,
    ) -> impl Future<Output = Result<bool, alarmhttp::Error>> + Send {
        Self::subscribe(self, request)
    }

    fn unsubscribe(
        &self,
        request: &Unsubscribe,
    ) -> impl Future<Output = Result<bool, alarmhttp::Error>> + Send {
        Self::unsubscribe(self, request)
    }

    fn room_view(
        &self,
        room_id: &str,
    ) -> impl Future<Output = Result<Vec<RoomSubscription>, alarmhttp::Error>> + Send {
        Self::room_view(self, room_id)
    }

    fn clear(&self, room_id: &str) -> impl Future<Output = Result<u64, alarmhttp::Error>> + Send {
        Self::clear(self, room_id)
    }
}

pub trait EventGradeRegistrar: Send + Sync {
    fn register(
        &self,
        request: &EventGradeRequest,
    ) -> impl Future<Output = Result<EventGradeResponse, alarmhttp::Error>> + Send;
}

impl EventGradeRegistrar for alarmhttp::Client {
    fn register(
        &self,
        request: &EventGradeRequest,
    ) -> impl Future<Output = Result<EventGradeResponse, alarmhttp::Error>> + Send {
        self.event_grade(request)
    }
}

pub trait HelpImageProvider: Send + Sync {
    fn help_images(&self) -> impl Future<Output = Result<Vec<Bytes>, HelpImageError>> + Send;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct StaticHelpImages;

impl HelpImageProvider for StaticHelpImages {
    fn help_images(&self) -> impl Future<Output = Result<Vec<Bytes>, HelpImageError>> + Send {
        let images = hololive_render::help::images()
            .into_iter()
            .map(Bytes::from_static)
            .collect();
        future::ready(Ok(images))
    }
}

pub trait CelebrationFinder: Send + Sync {
    fn celebrations_in_month(
        &self,
        month: u8,
        year: i32,
    ) -> impl Future<Output = Result<Vec<CalendarEntry>, member::Error>> + Send;
}

#[derive(Clone, Debug)]
pub struct PgCelebrationFinder {
    pool: Pool,
}

impl PgCelebrationFinder {
    pub const fn new(pool: Pool) -> Self {
        Self { pool }
    }
}

impl CelebrationFinder for PgCelebrationFinder {
    async fn celebrations_in_month(
        &self,
        month: u8,
        year: i32,
    ) -> Result<Vec<CalendarEntry>, member::Error> {
        let lease = self
            .pool
            .acquire_until(Instant::now() + CALENDAR_DB_DEADLINE)
            .await
            .map_err(member::Error::Query)?;
        celebrations_in_month(&lease, month, year).await
    }
}

pub trait CalendarImageRenderer: Send + Sync {
    fn render_calendar(
        &self,
        month: CalendarMonth,
        entries: &[CalendarEntry],
    ) -> impl Future<Output = Result<Vec<Bytes>, CalendarError>> + Send;
}

impl CalendarImageRenderer for Calendar {
    fn render_calendar(
        &self,
        month: CalendarMonth,
        entries: &[CalendarEntry],
    ) -> impl Future<Output = Result<Vec<Bytes>, CalendarError>> + Send {
        self.render(month, entries)
    }
}
