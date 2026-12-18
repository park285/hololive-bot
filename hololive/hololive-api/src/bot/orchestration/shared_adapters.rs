use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::sync::Arc;

use bytes::Bytes;
use hololive_api_shared::alarmhttp;
use hololive_bot_commands::handlers::{
    AlarmService, CalendarImageRenderer, CelebrationFinder, EventGradeRegistrar, LiveRoomLister,
    MemberLookup, StreamProvider,
};
use hololive_bot_commands::matcher::{Group, Lookup};
use hololive_bot_commands::render::CalendarError;
use hololive_bot_commands::render::calendar::CalendarMonth;
use hololive_model::contracts::alarm::subscription::{RoomSubscription, Subscribe, Unsubscribe};
use hololive_model::contracts::alarm::{EventGradeRequest, EventGradeResponse};
use hololive_store::member::{self, CalendarEntry, Roster};
use iris_client::Error as IrisError;

use super::ingress::{RoomAccess, RoomObserver};
use super::lifecycle::{IrisReady, ReadyCache};
use super::prerender_sources::CelebrationRefresher;
use super::transport::RoomChatLookup;

pub struct Shared<T>(pub Arc<T>);

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T: fmt::Debug> fmt::Debug for Shared<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl<T: StreamProvider> StreamProvider for Shared<T> {
    fn upcoming_streams(
        &self,
        hours: u32,
    ) -> impl Future<Output = Result<Vec<hololive_holodex::Stream>, hololive_holodex::StreamsError>> + Send
    {
        self.0.upcoming_streams(hours)
    }

    fn channel_schedule(
        &self,
        channel_id: &str,
        hours: u32,
        include_live: bool,
    ) -> impl Future<Output = Result<Vec<hololive_holodex::Stream>, hololive_holodex::Error>> + Send
    {
        self.0.channel_schedule(channel_id, hours, include_live)
    }
}

impl<T: MemberLookup> MemberLookup for Shared<T> {
    fn find_member_profile(
        &self,
        query: &str,
    ) -> impl Future<Output = Result<Lookup<member::Member>, member::Error>> + Send {
        self.0.find_member_profile(query)
    }

    fn member_by_channel_id(
        &self,
        channel_id: &str,
    ) -> impl Future<Output = Result<Option<member::Member>, member::Error>> + Send {
        self.0.member_by_channel_id(channel_id)
    }

    fn find_group(
        &self,
        query: &str,
    ) -> impl Future<Output = Result<Option<Group>, member::Error>> + Send {
        self.0.find_group(query)
    }

    fn member_display_names(
        &self,
        channel_ids: &[String],
    ) -> impl Future<Output = Result<HashMap<String, String>, member::Error>> + Send {
        self.0.member_display_names(channel_ids)
    }

    fn roster(&self) -> impl Future<Output = Result<Arc<Roster>, member::Error>> + Send {
        self.0.roster()
    }
}

impl<T: AlarmService> AlarmService for Shared<T> {
    fn subscribe(
        &self,
        request: &Subscribe,
    ) -> impl Future<Output = Result<bool, alarmhttp::Error>> + Send {
        self.0.subscribe(request)
    }

    fn unsubscribe(
        &self,
        request: &Unsubscribe,
    ) -> impl Future<Output = Result<bool, alarmhttp::Error>> + Send {
        self.0.unsubscribe(request)
    }

    fn clear(&self, room_id: &str) -> impl Future<Output = Result<u64, alarmhttp::Error>> + Send {
        self.0.clear(room_id)
    }

    fn room_view(
        &self,
        room_id: &str,
    ) -> impl Future<Output = Result<Vec<RoomSubscription>, alarmhttp::Error>> + Send {
        self.0.room_view(room_id)
    }
}

impl<T: EventGradeRegistrar> EventGradeRegistrar for Shared<T> {
    fn register(
        &self,
        request: &EventGradeRequest,
    ) -> impl Future<Output = Result<EventGradeResponse, alarmhttp::Error>> + Send {
        self.0.register(request)
    }
}

impl<T: LiveRoomLister> LiveRoomLister for Shared<T> {
    fn live_rooms(
        &self,
        channel_id: &str,
    ) -> impl Future<Output = Result<Vec<String>, alarmhttp::Error>> + Send {
        self.0.live_rooms(channel_id)
    }
}

impl<T: CalendarImageRenderer> CalendarImageRenderer for Shared<T> {
    fn render_calendar(
        &self,
        month: CalendarMonth,
        entries: &[CalendarEntry],
    ) -> impl Future<Output = Result<Vec<Bytes>, CalendarError>> + Send {
        self.0.render_calendar(month, entries)
    }
}

impl<T: RoomAccess> RoomAccess for Shared<T> {
    fn is_room_allowed(&self, chat_id: &str) -> bool {
        self.0.is_room_allowed(chat_id)
    }
}

impl<T: RoomChatLookup> RoomChatLookup for Shared<T> {
    fn open_chat(&self, room_id: &str) -> impl Future<Output = bool> + Send {
        self.0.open_chat(room_id)
    }
}

impl<T: RoomObserver> RoomObserver for Shared<T> {
    fn observe(
        &self,
        room_id: &str,
        room_type: &str,
        room_link_id: &str,
    ) -> impl Future<Output = ()> + Send {
        self.0.observe(room_id, room_type, room_link_id)
    }
}

impl<T: ReadyCache> ReadyCache for Shared<T> {
    fn ping(&self) -> impl Future<Output = Result<(), hololive_valkey::Error>> + Send {
        self.0.ping()
    }
}

impl<T: IrisReady> IrisReady for Shared<T> {
    fn ping(&self) -> impl Future<Output = Result<(), IrisError>> + Send {
        self.0.ping()
    }
}

impl<T: CelebrationFinder> CelebrationFinder for Shared<T> {
    fn celebrations_in_month(
        &self,
        month: u8,
        year: i32,
    ) -> impl Future<Output = Result<Vec<CalendarEntry>, member::Error>> + Send {
        self.0.celebrations_in_month(month, year)
    }
}

impl<T: CelebrationRefresher> CelebrationRefresher for Shared<T> {
    fn refresh_celebrations_in_month(
        &self,
        month: u8,
        reference_year: i32,
    ) -> impl Future<Output = Result<Vec<CalendarEntry>, member::Error>> + Send {
        self.0.refresh_celebrations_in_month(month, reference_year)
    }
}
