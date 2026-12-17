use std::collections::HashMap;
use std::future::{self, Future};
use std::sync::{Arc, Mutex, PoisonError};

use hololive_dbtest::TestDatabase;
use hololive_shared::member::{self, CalendarEntry, Member, Roster};
use hololive_shared::messagestrings::MessageStrings;
use hololive_shared::template::Renderer;

use crate::bot::durability::{
    Error as DurabilityError, Invalid, ReplyInsertOutcome, ReplyOutboxEntry,
};
use crate::bot::formatter::{Formatter, REQUIRED_MESSAGE_STRINGS};
use crate::bot::handlers::HelpImageError;
use crate::bot::handlers::broadcast_history_store::{
    BroadcastHistoryQuery, BroadcastHistoryResult, BroadcastHistoryStoreError, EndedBroadcast,
};
use crate::bot::handlers::ports::{
    AlarmService, BroadcastHistoryStore, CalendarImageRenderer, CelebrationFinder, CollabMap,
    CollabMembersReader, CollectedScheduleCardRenderer, CollectedScheduleReader,
    EventGradeRegistrar, HelpImageProvider, LiveQueryReader, LiveRoomLister, MemberLookup,
    ScheduleCardRenderer, SchedulePosterReader, StreamProvider, ThumbnailDownloader,
};
use crate::bot::livequery;
use crate::bot::matcher::{Group, Lookup};
use crate::bot::orchestration::ingress::{RoomAccess, RoomObserver};
use crate::bot::orchestration::prerender_sources::CelebrationRefresher;
use crate::bot::orchestration::router::CommandRuntime;
use crate::bot::orchestration::transport::{NoticeOutboxWriter, ReplyOutboxWriter, RoomChatLookup};
use crate::bot::render::calendar::CalendarMonth;
use crate::bot::render::{CalendarError, CollectedScheduleRequest, ScheduleError, ScheduleRequest};
use crate::bot::thumbnails::{Thumbnail, ThumbnailError};
use crate::scheduleposter::{self, CardRequest, PublishedSchedule};
use crate::{
    alarmhttp,
    bot::{collabmembers, collectedschedule},
};
use bytes::Bytes;
use hololive_shared::contracts::alarm::subscription::{RoomSubscription, Subscribe, Unsubscribe};
use hololive_shared::contracts::alarm::{EventGradeRequest, EventGradeResponse};
use hololive_shared::holodex;

const ROLE: &str = "hololive_runtime";

pub async fn seeded_formatter() -> (TestDatabase, Formatter) {
    let db = TestDatabase::new().await;
    let pool = db.open_role_pool(ROLE).await;
    let strings = MessageStrings::load(&pool).await.expect("message strings");
    strings
        .validate(&REQUIRED_MESSAGE_STRINGS)
        .expect("required message strings");
    let formatter = Formatter::new("!", Renderer::new(pool), strings, true);
    (db, formatter)
}

pub fn text_msg(
    room: &str,
    user_id: &str,
    sender: Option<&str>,
    text: &str,
) -> iris_client::webhook::Message {
    let mut message = iris_client::webhook::Message {
        msg: text.to_owned(),
        room: room.to_owned(),
        sender: sender.map(str::to_owned),
        json: iris_client::webhook::MessageJson {
            user_id: user_id.to_owned(),
            message_type: iris_client::webhook::MESSAGE_TYPE_TEXT.to_owned(),
            message_id: "msg-100".to_owned(),
            ..iris_client::webhook::MessageJson::default()
        },
    };
    if room.is_empty() {
        message.room.clear();
    }
    message
}

#[derive(Default)]
pub struct MemoryOutbox {
    pub entries: Mutex<Vec<ReplyOutboxEntry>>,
    pub fail_next: Mutex<Option<String>>,
    pub diverge: Mutex<bool>,
}

impl MemoryOutbox {
    fn append(&self, entries: &[ReplyOutboxEntry]) -> Result<ReplyInsertOutcome, DurabilityError> {
        if self
            .fail_next
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .is_some()
        {
            return Err(DurabilityError::InvalidArgument(Invalid::EmptyPayload));
        }
        if *self.diverge.lock().unwrap_or_else(PoisonError::into_inner) {
            return Ok(ReplyInsertOutcome::PayloadDiverged);
        }
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(entries);
        Ok(ReplyInsertOutcome::Inserted)
    }
}

impl ReplyOutboxWriter for Arc<MemoryOutbox> {
    fn record_reply(
        &self,
        entry: &ReplyOutboxEntry,
    ) -> impl Future<Output = Result<ReplyInsertOutcome, DurabilityError>> + Send {
        future::ready(self.append(std::slice::from_ref(entry)))
    }
}

impl NoticeOutboxWriter for Arc<MemoryOutbox> {
    fn record_pair(
        &self,
        entries: &[ReplyOutboxEntry; 2],
    ) -> impl Future<Output = Result<[ReplyInsertOutcome; 2], DurabilityError>> + Send {
        future::ready(self.append(entries).map(|outcome| [outcome; 2]))
    }
}

pub type ObservedRooms = Arc<Mutex<Vec<(String, String, String)>>>;

#[derive(Clone, Default)]
pub struct FakeRoomDir {
    pub open_rooms: Vec<String>,
    pub observed: ObservedRooms,
    pub denied_rooms: Vec<String>,
}

impl RoomChatLookup for FakeRoomDir {
    fn open_chat(&self, room_id: &str) -> impl Future<Output = bool> + Send {
        future::ready(self.open_rooms.iter().any(|item| item == room_id))
    }
}

impl RoomObserver for FakeRoomDir {
    fn observe(
        &self,
        room_id: &str,
        room_type: &str,
        room_link_id: &str,
    ) -> impl Future<Output = ()> + Send {
        self.observed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((
                room_id.to_owned(),
                room_type.to_owned(),
                room_link_id.to_owned(),
            ));
        future::ready(())
    }
}

impl RoomAccess for FakeRoomDir {
    fn is_room_allowed(&self, chat_id: &str) -> bool {
        !self.denied_rooms.iter().any(|item| item == chat_id)
    }
}

#[derive(Clone, Default)]
pub struct StubService {
    pub panic_help: bool,
    pub fail_lookup: bool,
}

impl HelpImageProvider for StubService {
    fn help_images(&self) -> impl Future<Output = Result<Vec<Bytes>, HelpImageError>> + Send {
        assert!(!self.panic_help, "help provider exploded");
        future::ready(Ok(vec![Bytes::from_static(b"png-bytes")]))
    }
}

impl StreamProvider for StubService {
    fn upcoming_streams(
        &self,
        _hours: u32,
    ) -> impl Future<Output = Result<Vec<holodex::Stream>, holodex::StreamsError>> + Send {
        future::ready(Ok(Vec::new()))
    }

    fn channel_schedule(
        &self,
        _channel_id: &str,
        _hours: u32,
        _include_live: bool,
    ) -> impl Future<Output = Result<Vec<holodex::Stream>, holodex::Error>> + Send {
        future::ready(Ok(Vec::new()))
    }
}

impl LiveQueryReader for StubService {
    fn query(
        &self,
        _request: &livequery::Request,
    ) -> impl Future<Output = Result<livequery::Snapshot, livequery::Error>> + Send {
        future::ready(Err(livequery::Error::InvalidLimit))
    }
}

impl CollabMembersReader for StubService {
    fn display_names(
        &self,
        _videos: &[collabmembers::Video],
    ) -> impl Future<Output = Result<CollabMap, collabmembers::Error>> + Send {
        future::ready(Ok(HashMap::new()))
    }
}

impl AlarmService for StubService {
    fn subscribe(
        &self,
        _request: &Subscribe,
    ) -> impl Future<Output = Result<bool, alarmhttp::Error>> + Send {
        future::ready(Ok(true))
    }

    fn unsubscribe(
        &self,
        _request: &Unsubscribe,
    ) -> impl Future<Output = Result<bool, alarmhttp::Error>> + Send {
        future::ready(Ok(true))
    }

    fn clear(&self, _room_id: &str) -> impl Future<Output = Result<u64, alarmhttp::Error>> + Send {
        future::ready(Ok(0))
    }

    fn room_view(
        &self,
        _room_id: &str,
    ) -> impl Future<Output = Result<Vec<RoomSubscription>, alarmhttp::Error>> + Send {
        future::ready(Ok(Vec::new()))
    }
}

impl EventGradeRegistrar for StubService {
    fn register(
        &self,
        request: &EventGradeRequest,
    ) -> impl Future<Output = Result<EventGradeResponse, alarmhttp::Error>> + Send {
        future::ready(Ok(EventGradeResponse::Unavailable {
            region: request.region,
        }))
    }
}

impl MemberLookup for StubService {
    fn find_member_profile(
        &self,
        _query: &str,
    ) -> impl Future<Output = Result<Lookup<Member>, member::Error>> + Send {
        future::ready(Ok(Lookup::NotFound))
    }

    fn member_by_channel_id(
        &self,
        _channel_id: &str,
    ) -> impl Future<Output = Result<Option<Member>, member::Error>> + Send {
        future::ready(Ok(None))
    }

    fn find_group(
        &self,
        _query: &str,
    ) -> impl Future<Output = Result<Option<Group>, member::Error>> + Send {
        if self.fail_lookup {
            return future::ready(Err(member::Error::NotFound(1)));
        }
        future::ready(Ok(None))
    }

    fn member_display_names(
        &self,
        _channel_ids: &[String],
    ) -> impl Future<Output = Result<HashMap<String, String>, member::Error>> + Send {
        future::ready(Ok(HashMap::new()))
    }

    fn roster(&self) -> impl Future<Output = Result<Arc<Roster>, member::Error>> + Send {
        future::ready(Ok(Arc::new(Roster::default())))
    }
}

impl BroadcastHistoryStore for StubService {
    fn list_ended_broadcasts(
        &self,
        _query: &BroadcastHistoryQuery,
    ) -> impl Future<Output = Result<BroadcastHistoryResult, BroadcastHistoryStoreError>> + Send
    {
        future::ready(Ok(BroadcastHistoryResult {
            entries: Vec::new(),
            truncated: false,
        }))
    }

    fn get_ended_broadcast(
        &self,
        _video_id: &str,
    ) -> impl Future<Output = Result<Option<EndedBroadcast>, BroadcastHistoryStoreError>> + Send
    {
        future::ready(Ok(None))
    }
}

impl ThumbnailDownloader for StubService {
    fn download(
        &self,
        _video_id: &str,
        _thumbnail_url: &str,
    ) -> impl Future<Output = Result<Thumbnail, ThumbnailError>> + Send {
        future::ready(Err(ThumbnailError::NotFound))
    }
}

impl SchedulePosterReader for StubService {
    fn published_member_rows(
        &self,
        _request: &CardRequest,
    ) -> impl Future<Output = Result<Option<PublishedSchedule>, scheduleposter::Error>> + Send {
        future::ready(Ok(None))
    }
}

impl CollectedScheduleReader for StubService {
    fn collected_member_week(
        &self,
        _request: &collectedschedule::CollectedRequest,
    ) -> impl Future<
        Output = Result<Option<collectedschedule::CollectedSchedule>, collectedschedule::Error>,
    > + Send {
        future::ready(Ok(None))
    }
}

impl ScheduleCardRenderer for StubService {
    fn render_schedule(
        &self,
        _request: ScheduleRequest<'_>,
    ) -> impl Future<Output = Result<Bytes, ScheduleError>> + Send {
        future::ready(Ok(Bytes::new()))
    }

    fn render_changes(
        &self,
        _request: ScheduleRequest<'_>,
        _post_ids: &[i64],
    ) -> impl Future<Output = Result<Bytes, ScheduleError>> + Send {
        future::ready(Ok(Bytes::new()))
    }
}

impl CollectedScheduleCardRenderer for StubService {
    fn render_collected_schedule(
        &self,
        _request: CollectedScheduleRequest<'_>,
    ) -> impl Future<Output = Result<Bytes, ScheduleError>> + Send {
        future::ready(Ok(Bytes::new()))
    }
}

impl CelebrationFinder for StubService {
    fn celebrations_in_month(
        &self,
        _month: u8,
        _year: i32,
    ) -> impl Future<Output = Result<Vec<CalendarEntry>, member::Error>> + Send {
        future::ready(Ok(Vec::new()))
    }
}

impl CelebrationRefresher for StubService {
    fn refresh_celebrations_in_month(
        &self,
        _month: u8,
        _reference_year: i32,
    ) -> impl Future<Output = Result<Vec<CalendarEntry>, member::Error>> + Send {
        future::ready(Ok(Vec::new()))
    }
}

impl CalendarImageRenderer for StubService {
    fn render_calendar(
        &self,
        _month: CalendarMonth,
        _entries: &[CalendarEntry],
    ) -> impl Future<Output = Result<Vec<Bytes>, CalendarError>> + Send {
        future::ready(Ok(Vec::new()))
    }
}

impl LiveRoomLister for StubService {
    fn live_rooms(
        &self,
        _channel_id: &str,
    ) -> impl Future<Output = Result<Vec<String>, alarmhttp::Error>> + Send {
        future::ready(Ok(Vec::new()))
    }
}

pub struct StubRuntime;

impl CommandRuntime for StubRuntime {
    type Streams = StubService;
    type LiveQuery = StubService;
    type CollabMembers = StubService;
    type Alarms = StubService;
    type EventGrades = StubService;
    type Lookup = StubService;
    type BroadcastHistory = StubService;
    type Thumbnails = StubService;
    type HelpImages = StubService;
    type SchedulePosters = StubService;
    type CollectedSchedules = StubService;
    type ScheduleCards = StubService;
    type Celebrations = StubService;
    type CalendarCards = StubService;
}
