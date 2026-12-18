pub mod alarm;
pub mod broadcast_history;
pub mod broadcast_history_store;
pub mod broadcast_time;
pub mod calendar;
pub mod error;
pub mod event_grade;
#[cfg(any(test, feature = "test-support"))]
pub mod fixture;
pub mod help;
pub mod live;
pub mod lookup;
pub mod member_info;
pub mod metrics;
pub mod ports;
pub mod reply;
pub mod schedule;
pub mod schedule_poster;
pub mod schedule_poster_notice;
pub mod schedule_poster_text;
pub mod stream_map;
#[cfg(test)]
pub(crate) mod tests;
pub mod upcoming;

pub use alarm::AlarmHandler;
pub use broadcast_history::{BroadcastHistoryHandler, BroadcastThumbnailHandler};
pub use broadcast_history_store::{
    BroadcastHistoryQuery, BroadcastHistoryResult, BroadcastHistoryStoreError, EndedBroadcast,
    PgBroadcastHistoryStore,
};
pub use broadcast_time::BroadcastTimeHandler;
pub use calendar::CalendarHandler;
pub use error::{HandlerError, HelpImageError, NoticeStageError, SendError};
pub use event_grade::EventGradeHandler;
pub use help::HelpHandler;
pub use live::LiveHandler;
pub use lookup::{LookupContext, LookupOutcome};
pub use member_info::MemberInfoHandler;
pub use metrics::{FallbackCommand, FallbackMetrics, FallbackReason};
pub use ports::{
    AlarmService, BroadcastHistoryStore, CalendarImageRenderer, CelebrationFinder,
    CollabMembersReader, EventGradeRegistrar, HelpImageProvider, LiveQueryReader, LiveRoomLister,
    MemberLookup, PgCelebrationFinder, ScheduleCardRenderer, ScheduleNoticeRepo,
    SchedulePosterReader, StaticHelpImages, StreamProvider, ThumbnailDownloader,
};
pub use reply::{
    DispatchContext, ImageOptions, ListEntry, ListReply, ListSpace, MAX_MESSAGE_CHARS, NoticeReply,
    NoticeStage, NoticeStager, ReplyAttachment, ReplySink, ScopedReplySink, TextFile, send_error,
};
pub use schedule::ScheduleHandler;
pub use schedule_poster::SchedulePosterHandler;
pub use schedule_poster_notice::{NoticeDeps, SchedulePosterNotifier};
pub use upcoming::UpcomingHandler;
