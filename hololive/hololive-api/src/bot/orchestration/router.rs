use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use hololive_bot_commands::command::{Command, CommandType, Context as CommandContext};
use hololive_bot_commands::formatter::Formatter;
use hololive_bot_commands::handlers::{
    AlarmHandler, AlarmService, BroadcastHistoryHandler, BroadcastHistoryStore,
    BroadcastThumbnailHandler, BroadcastTimeHandler, CalendarHandler, CalendarImageRenderer,
    CelebrationFinder, CollabMembersReader, DispatchContext, EventGradeHandler,
    EventGradeRegistrar, FallbackMetrics, HandlerError, HelpHandler, HelpImageProvider,
    LiveHandler, LiveQueryReader, MemberInfoHandler, MemberLookup, ReplySink, ScheduleCardRenderer,
    ScheduleHandler, SchedulePosterHandler, SchedulePosterReader, SendError, StreamProvider,
    ThumbnailDownloader, UpcomingHandler, send_error,
};
use hololive_bot_commands::messaging::ErrorKey;
use hololive_shared::privacylog;
use time::OffsetDateTime;

use super::admission::{AdmissionError, AdmissionLimiter, CommandAdmission};

pub trait CommandRuntime: Send + Sync {
    type Streams: StreamProvider;
    type LiveQuery: LiveQueryReader;
    type CollabMembers: CollabMembersReader;
    type Alarms: AlarmService;
    type EventGrades: EventGradeRegistrar;
    type Lookup: MemberLookup + Clone;
    type BroadcastHistory: BroadcastHistoryStore + Clone;
    type Thumbnails: ThumbnailDownloader;
    type HelpImages: HelpImageProvider;
    type SchedulePosters: SchedulePosterReader;
    type ScheduleCards: ScheduleCardRenderer;
    type Celebrations: CelebrationFinder;
    type CalendarCards: CalendarImageRenderer;
}

pub struct HandlersInit<B: CommandRuntime> {
    pub streams: B::Streams,
    pub live_query: B::LiveQuery,
    pub collab_members: B::CollabMembers,
    pub alarms: B::Alarms,
    pub event_grades: Option<B::EventGrades>,
    pub lookup: B::Lookup,
    pub broadcast_history: B::BroadcastHistory,
    pub thumbnails: B::Thumbnails,
    pub help_images: B::HelpImages,
    pub schedule_posters: B::SchedulePosters,
    pub schedule_cards: B::ScheduleCards,
    pub celebrations: B::Celebrations,
    pub calendar_cards: B::CalendarCards,
    pub fallback_metrics: Arc<FallbackMetrics>,
}

type RouterLiveHandler<B> = LiveHandler<
    <B as CommandRuntime>::LiveQuery,
    <B as CommandRuntime>::CollabMembers,
    <B as CommandRuntime>::Lookup,
>;
type RouterUpcomingHandler<B> = UpcomingHandler<
    <B as CommandRuntime>::Streams,
    <B as CommandRuntime>::CollabMembers,
    <B as CommandRuntime>::Lookup,
>;
type RouterScheduleHandler<B> = ScheduleHandler<
    <B as CommandRuntime>::Streams,
    <B as CommandRuntime>::CollabMembers,
    <B as CommandRuntime>::Lookup,
>;
type RouterSchedulePosterHandler<B> = SchedulePosterHandler<
    <B as CommandRuntime>::SchedulePosters,
    <B as CommandRuntime>::ScheduleCards,
    <B as CommandRuntime>::Lookup,
>;

pub struct CommandHandlers<B: CommandRuntime> {
    help: HelpHandler<B::HelpImages>,
    live: RouterLiveHandler<B>,
    upcoming: RouterUpcomingHandler<B>,
    schedule: RouterScheduleHandler<B>,
    schedule_poster: RouterSchedulePosterHandler<B>,
    event_grade: EventGradeHandler<B::EventGrades>,
    alarm: AlarmHandler<B::Alarms, B::Lookup>,
    member_info: MemberInfoHandler<B::Lookup>,
    broadcast_history: BroadcastHistoryHandler<B::BroadcastHistory, B::Lookup>,
    broadcast_thumbnail: BroadcastThumbnailHandler<B::BroadcastHistory, B::Thumbnails>,
    broadcast_time: BroadcastTimeHandler<B::BroadcastHistory, B::Lookup>,
    calendar: CalendarHandler<B::Celebrations, B::CalendarCards>,
}

impl<B: CommandRuntime> CommandHandlers<B> {
    pub fn new(init: HandlersInit<B>, collab_extra: CollabHandlers<B>) -> Self {
        Self {
            help: HelpHandler::new(init.help_images, Arc::clone(&init.fallback_metrics)),
            live: LiveHandler::new(init.live_query, init.collab_members, init.lookup.clone()),
            upcoming: UpcomingHandler::new(
                collab_extra.upcoming_streams,
                collab_extra.upcoming_collabs,
                init.lookup.clone(),
            ),
            schedule: ScheduleHandler::new(
                init.streams,
                collab_extra.schedule_collabs,
                init.lookup.clone(),
            ),
            schedule_poster: SchedulePosterHandler::new(
                init.schedule_posters,
                init.schedule_cards,
                init.lookup.clone(),
            ),
            event_grade: EventGradeHandler::new(init.event_grades),
            alarm: AlarmHandler::new(init.alarms, init.lookup.clone()),
            member_info: MemberInfoHandler::new(init.lookup.clone()),
            broadcast_history: BroadcastHistoryHandler::new(
                init.broadcast_history.clone(),
                init.lookup.clone(),
            ),
            broadcast_thumbnail: BroadcastThumbnailHandler::new(
                init.broadcast_history.clone(),
                init.thumbnails,
            ),
            broadcast_time: BroadcastTimeHandler::new(init.broadcast_history, init.lookup),
            calendar: CalendarHandler::new(
                init.celebrations,
                init.calendar_cards,
                init.fallback_metrics,
            ),
        }
    }
}

pub struct CollabHandlers<B: CommandRuntime> {
    pub upcoming_streams: B::Streams,
    pub upcoming_collabs: B::CollabMembers,
    pub schedule_collabs: B::CollabMembers,
}

#[derive(Debug, thiserror::Error)]
pub enum RouteError {
    #[error("admit command: {0}")]
    AdmissionUnavailable(String),
    #[error("execute command: {0}")]
    Handler(#[from] HandlerError),
}

impl RouteError {
    pub const fn is_outcome_unknown(&self) -> bool {
        match self {
            Self::Handler(error) => error.is_outcome_unknown(),
            Self::AdmissionUnavailable(_) => false,
        }
    }
}

type Dispatch<'a> = Pin<Box<dyn Future<Output = Result<(), HandlerError>> + Send + 'a>>;

pub struct CommandRouter<B: CommandRuntime, L> {
    handlers: CommandHandlers<B>,
    formatter: Arc<Formatter>,
    admission: CommandAdmission<L>,
    clock: fn() -> OffsetDateTime,
}

impl<B: CommandRuntime, L: AdmissionLimiter> CommandRouter<B, L> {
    pub fn new(
        handlers: CommandHandlers<B>,
        formatter: Arc<Formatter>,
        admission: CommandAdmission<L>,
    ) -> Self {
        Self {
            handlers,
            formatter,
            admission,
            clock: OffsetDateTime::now_utc,
        }
    }

    #[must_use]
    pub fn with_clock(mut self, clock: fn() -> OffsetDateTime) -> Self {
        self.clock = clock;
        self
    }

    pub async fn execute<R: ReplySink>(
        &self,
        cmd_ctx: &CommandContext,
        command: &Command,
        reply: &R,
    ) -> Result<(), RouteError> {
        let cmd_type = command.command_type();
        if let Err(error) = self.admission.admit(cmd_ctx, cmd_type).await {
            return self.handle_admission_error(cmd_ctx, reply, error).await;
        }
        let started = Instant::now();
        tracing::debug!(
            chat_id = %privacylog::pseudonym(&cmd_ctx.room),
            user_id = %privacylog::pseudonym(&cmd_ctx.user_id),
            command = cmd_type.as_str(),
            "command execution started"
        );
        let ctx = DispatchContext {
            cmd: cmd_ctx,
            reply,
            formatter: &self.formatter,
            now: (self.clock)(),
        };
        let outcome = self.dispatch(&ctx, command).await;
        finish_route(cmd_ctx, cmd_type, started, outcome)
    }

    fn dispatch<'a, R: ReplySink>(
        &'a self,
        ctx: &'a DispatchContext<'_, R>,
        command: &'a Command,
    ) -> Dispatch<'a> {
        let handlers = &self.handlers;
        match command {
            Command::Live { member } => Box::pin(handlers.live.execute(ctx, member)),
            Command::Upcoming(params) => Box::pin(handlers.upcoming.execute(ctx, params)),
            Command::Schedule(params) => Box::pin(handlers.schedule.execute(ctx, params)),
            Command::SchedulePoster { member } => {
                Box::pin(handlers.schedule_poster.execute(ctx, member))
            }
            Command::EventGrade(params) => Box::pin(handlers.event_grade.execute(ctx, *params)),
            Command::Help => Box::pin(handlers.help.execute(ctx)),
            Command::AlarmAdd(target) => Box::pin(handlers.alarm.add(ctx, target)),
            Command::AlarmRemove(target) => Box::pin(handlers.alarm.remove(ctx, target)),
            Command::AlarmList => Box::pin(handlers.alarm.list(ctx)),
            Command::AlarmClear => Box::pin(handlers.alarm.clear(ctx)),
            Command::AlarmInvalid => Box::pin(handlers.alarm.invalid(ctx)),
            Command::MemberInfo { query } => Box::pin(handlers.member_info.execute(ctx, query)),
            Command::Calendar(params) => Box::pin(handlers.calendar.execute(ctx, *params)),
            Command::BroadcastHistory(params) => {
                Box::pin(handlers.broadcast_history.execute(ctx, params))
            }
            Command::BroadcastThumbnail { video_id } => {
                Box::pin(handlers.broadcast_thumbnail.execute(ctx, video_id))
            }
            Command::BroadcastTime(params) => {
                Box::pin(handlers.broadcast_time.execute(ctx, params))
            }
            Command::Unknown => Box::pin(reject_unknown(ctx)),
        }
    }

    async fn handle_admission_error<R: ReplySink>(
        &self,
        cmd_ctx: &CommandContext,
        reply: &R,
        error: AdmissionError,
    ) -> Result<(), RouteError> {
        let AdmissionError::RateLimited { .. } = error else {
            return Err(RouteError::AdmissionUnavailable(error.to_string()));
        };
        if cmd_ctx.room.trim().is_empty() {
            return Err(RouteError::Handler(HandlerError::Send(SendError::Failed(
                "report command rate limit: room is empty".to_owned(),
            ))));
        }
        send_error(
            reply,
            &self.formatter,
            &cmd_ctx.room,
            ErrorKey::CommandRateLimited,
        )
        .await
        .map_err(|err| RouteError::Handler(HandlerError::Send(err)))
    }
}

async fn reject_unknown<R: ReplySink>(ctx: &DispatchContext<'_, R>) -> Result<(), HandlerError> {
    ctx.send_error(ErrorKey::UnknownCommand).await?;
    Err(HandlerError::UnsupportedCommand(CommandType::Unknown))
}

fn finish_route(
    cmd_ctx: &CommandContext,
    cmd_type: CommandType,
    started: Instant,
    outcome: Result<(), HandlerError>,
) -> Result<(), RouteError> {
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let chat_id = privacylog::pseudonym(&cmd_ctx.room);
    let user_id = privacylog::pseudonym(&cmd_ctx.user_id);
    match outcome {
        Ok(()) => {
            tracing::info!(%chat_id, %user_id, command = cmd_type.as_str(), duration_ms, "command execution succeeded");
            Ok(())
        }
        Err(HandlerError::UnsupportedCommand(kind)) => {
            tracing::warn!(%chat_id, %user_id, command = kind.as_str(), duration_ms, "unknown command");
            Ok(())
        }
        Err(error) => {
            if error.is_outcome_unknown() {
                tracing::warn!(%chat_id, %user_id, command = cmd_type.as_str(), duration_ms, error = %error, "command reply outcome unknown");
            } else {
                tracing::error!(%chat_id, %user_id, command = cmd_type.as_str(), duration_ms, error = %error, "command execution failed");
            }
            Err(RouteError::Handler(error))
        }
    }
}
