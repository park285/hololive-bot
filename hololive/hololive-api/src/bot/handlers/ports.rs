use std::collections::HashMap;
use std::future::{self, Future};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use hololive_shared::contracts::alarm::subscription::{RoomSubscription, Subscribe, Unsubscribe};
use hololive_shared::contracts::alarm::{EventGradeRequest, EventGradeResponse};
use hololive_shared::holodex;
use hololive_shared::member::{self, CalendarEntry, Member, Roster, celebrations_in_month};
use hololive_shared::postgres::Pool;

use super::broadcast_history_store::{
    BroadcastHistoryQuery, BroadcastHistoryResult, BroadcastHistoryStoreError, EndedBroadcast,
    PgBroadcastHistoryStore,
};
use super::error::HelpImageError;
use crate::alarmhttp;
use crate::bot::collabmembers;
use crate::bot::collectedschedule::{self, CollectedRequest, CollectedSchedule};
use crate::bot::livequery;
use crate::bot::matcher::{Group, Lookup, Matcher};
use crate::bot::render::calendar::CalendarMonth;
use crate::bot::render::{
    Calendar, CalendarError, CollectedScheduleRequest, Schedule, ScheduleError, ScheduleRequest,
};
use crate::bot::thumbnails::{Downloader, Thumbnail, ThumbnailError};
use crate::scheduleposter::{self, CardRequest, Notice, PublishedSchedule, Settlement};

const CALENDAR_DB_DEADLINE: Duration = Duration::from_secs(10);
const COLLAB_MEMBERS_DEADLINE: Duration = Duration::from_secs(10);

pub trait MemberLookup: Send + Sync {
    fn find_member_profile(
        &self,
        query: &str,
    ) -> impl Future<Output = Result<Lookup<Member>, member::Error>> + Send;

    fn member_by_channel_id(
        &self,
        channel_id: &str,
    ) -> impl Future<Output = Result<Option<Member>, member::Error>> + Send;

    fn find_group(
        &self,
        query: &str,
    ) -> impl Future<Output = Result<Option<Group>, member::Error>> + Send;

    fn member_display_names(
        &self,
        channel_ids: &[String],
    ) -> impl Future<Output = Result<HashMap<String, String>, member::Error>> + Send;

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

    fn find_group(
        &self,
        query: &str,
    ) -> impl Future<Output = Result<Option<Group>, member::Error>> + Send {
        Self::find_group(self, query)
    }

    fn member_display_names(
        &self,
        channel_ids: &[String],
    ) -> impl Future<Output = Result<HashMap<String, String>, member::Error>> + Send {
        Self::member_display_names(self, channel_ids)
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

pub trait StreamProvider: Send + Sync {
    fn upcoming_streams(
        &self,
        hours: u32,
    ) -> impl Future<Output = Result<Vec<holodex::Stream>, holodex::StreamsError>> + Send;

    fn channel_schedule(
        &self,
        channel_id: &str,
        hours: u32,
        include_live: bool,
    ) -> impl Future<Output = Result<Vec<holodex::Stream>, holodex::Error>> + Send;
}

impl StreamProvider for holodex::Provider {
    fn upcoming_streams(
        &self,
        hours: u32,
    ) -> impl Future<Output = Result<Vec<holodex::Stream>, holodex::StreamsError>> + Send {
        self.upcoming_by_org(hours, holodex::Org::Hololive)
    }

    fn channel_schedule(
        &self,
        channel_id: &str,
        hours: u32,
        include_live: bool,
    ) -> impl Future<Output = Result<Vec<holodex::Stream>, holodex::Error>> + Send {
        Self::channel_schedule(self, channel_id, hours, include_live)
    }
}

pub trait LiveQueryReader: Send + Sync {
    fn query(
        &self,
        request: &livequery::Request,
    ) -> impl Future<Output = Result<livequery::Snapshot, livequery::Error>> + Send;
}

impl LiveQueryReader for livequery::Repository {
    fn query(
        &self,
        request: &livequery::Request,
    ) -> impl Future<Output = Result<livequery::Snapshot, livequery::Error>> + Send {
        Self::query(self, request)
    }
}

pub type CollabMap = HashMap<String, Vec<String>>;

pub trait CollabMembersReader: Send + Sync {
    fn display_names(
        &self,
        videos: &[collabmembers::Video],
    ) -> impl Future<Output = Result<CollabMap, collabmembers::Error>> + Send;
}

impl CollabMembersReader for collabmembers::Reader {
    async fn display_names(
        &self,
        videos: &[collabmembers::Video],
    ) -> Result<CollabMap, collabmembers::Error> {
        Self::display_names(self, videos, Instant::now() + COLLAB_MEMBERS_DEADLINE).await
    }
}

pub trait SchedulePosterReader: Send + Sync {
    fn published_member_rows(
        &self,
        request: &CardRequest,
    ) -> impl Future<Output = Result<Option<PublishedSchedule>, scheduleposter::Error>> + Send;
}

impl SchedulePosterReader for scheduleposter::Store {
    fn published_member_rows(
        &self,
        request: &CardRequest,
    ) -> impl Future<Output = Result<Option<PublishedSchedule>, scheduleposter::Error>> + Send {
        Self::published_member_rows(self, request)
    }
}

pub trait CollectedScheduleReader: Send + Sync {
    fn collected_member_week(
        &self,
        request: &CollectedRequest,
    ) -> impl Future<Output = Result<Option<CollectedSchedule>, collectedschedule::Error>> + Send;
}

impl CollectedScheduleReader for collectedschedule::Reader {
    fn collected_member_week(
        &self,
        request: &CollectedRequest,
    ) -> impl Future<Output = Result<Option<CollectedSchedule>, collectedschedule::Error>> + Send
    {
        Self::collected_member_week(self, request)
    }
}

pub trait ScheduleNoticeRepo: Send + Sync {
    fn notice_card(
        &self,
        notice: &Notice,
        request: &CardRequest,
    ) -> impl Future<Output = Result<Option<scheduleposter::NoticeCard>, scheduleposter::Error>> + Send;

    fn claim_notice(
        &self,
        lease: Duration,
    ) -> impl Future<Output = Result<Option<Notice>, scheduleposter::Error>> + Send;

    fn settle_notice(
        &self,
        notice: &Notice,
        settlement: Settlement,
    ) -> impl Future<Output = Result<(), scheduleposter::Error>> + Send;
}

impl ScheduleNoticeRepo for scheduleposter::Store {
    fn notice_card(
        &self,
        notice: &Notice,
        request: &CardRequest,
    ) -> impl Future<Output = Result<Option<scheduleposter::NoticeCard>, scheduleposter::Error>> + Send
    {
        Self::notice_card(self, notice, request)
    }

    fn claim_notice(
        &self,
        lease: Duration,
    ) -> impl Future<Output = Result<Option<Notice>, scheduleposter::Error>> + Send {
        Self::claim_notice(self, lease)
    }

    fn settle_notice(
        &self,
        notice: &Notice,
        settlement: Settlement,
    ) -> impl Future<Output = Result<(), scheduleposter::Error>> + Send {
        Self::settle_notice(self, notice, settlement)
    }
}

pub trait LiveRoomLister: Send + Sync {
    fn live_rooms(
        &self,
        channel_id: &str,
    ) -> impl Future<Output = Result<Vec<String>, alarmhttp::Error>> + Send;
}

impl LiveRoomLister for alarmhttp::Client {
    fn live_rooms(
        &self,
        channel_id: &str,
    ) -> impl Future<Output = Result<Vec<String>, alarmhttp::Error>> + Send {
        Self::live_rooms(self, channel_id)
    }
}

pub trait ScheduleCardRenderer: Send + Sync {
    fn render_schedule(
        &self,
        request: ScheduleRequest<'_>,
    ) -> impl Future<Output = Result<Bytes, ScheduleError>> + Send;

    fn render_changes(
        &self,
        request: ScheduleRequest<'_>,
        post_ids: &[i64],
    ) -> impl Future<Output = Result<Bytes, ScheduleError>> + Send;

    fn render_notice(
        &self,
        request: ScheduleRequest<'_>,
        post_ids: &[i64],
    ) -> impl Future<Output = Result<Bytes, ScheduleError>> + Send {
        async move {
            if post_ids.is_empty() {
                self.render_schedule(request).await
            } else {
                self.render_changes(request, post_ids).await
            }
        }
    }
}

impl ScheduleCardRenderer for Schedule {
    fn render_schedule(
        &self,
        request: ScheduleRequest<'_>,
    ) -> impl Future<Output = Result<Bytes, ScheduleError>> + Send {
        self.render(request)
    }

    fn render_changes(
        &self,
        request: ScheduleRequest<'_>,
        post_ids: &[i64],
    ) -> impl Future<Output = Result<Bytes, ScheduleError>> + Send {
        Self::render_changes(self, request, post_ids)
    }

    fn render_notice(
        &self,
        request: ScheduleRequest<'_>,
        post_ids: &[i64],
    ) -> impl Future<Output = Result<Bytes, ScheduleError>> + Send {
        Self::render_notice(self, request, post_ids)
    }
}

pub trait CollectedScheduleCardRenderer: Send + Sync {
    fn render_collected_schedule(
        &self,
        request: CollectedScheduleRequest<'_>,
    ) -> impl Future<Output = Result<Bytes, ScheduleError>> + Send;
}

impl CollectedScheduleCardRenderer for Schedule {
    fn render_collected_schedule(
        &self,
        request: CollectedScheduleRequest<'_>,
    ) -> impl Future<Output = Result<Bytes, ScheduleError>> + Send {
        Self::render_collected(self, request)
    }
}

pub trait BroadcastHistoryStore: Send + Sync {
    fn list_ended_broadcasts(
        &self,
        query: &BroadcastHistoryQuery,
    ) -> impl Future<Output = Result<BroadcastHistoryResult, BroadcastHistoryStoreError>> + Send;

    fn get_ended_broadcast(
        &self,
        video_id: &str,
    ) -> impl Future<Output = Result<Option<EndedBroadcast>, BroadcastHistoryStoreError>> + Send;
}

impl BroadcastHistoryStore for PgBroadcastHistoryStore {
    fn list_ended_broadcasts(
        &self,
        query: &BroadcastHistoryQuery,
    ) -> impl Future<Output = Result<BroadcastHistoryResult, BroadcastHistoryStoreError>> + Send
    {
        Self::list_ended_broadcasts(self, query)
    }

    fn get_ended_broadcast(
        &self,
        video_id: &str,
    ) -> impl Future<Output = Result<Option<EndedBroadcast>, BroadcastHistoryStoreError>> + Send
    {
        Self::get_ended_broadcast(self, video_id)
    }
}

pub trait ThumbnailDownloader: Send + Sync {
    fn download(
        &self,
        video_id: &str,
        thumbnail_url: &str,
    ) -> impl Future<Output = Result<Thumbnail, ThumbnailError>> + Send;
}

impl ThumbnailDownloader for Downloader {
    fn download(
        &self,
        video_id: &str,
        thumbnail_url: &str,
    ) -> impl Future<Output = Result<Thumbnail, ThumbnailError>> + Send {
        Self::download(self, video_id, thumbnail_url)
    }
}
