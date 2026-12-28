use std::sync::Arc;
use std::time::Instant;

use hololive_bot_commands::command::{Command, CommandType, Context as CommandContext};
use hololive_bot_commands::formatter::Formatter;
use hololive_bot_commands::handlers::{
    AlarmHandler, AlarmService, BroadcastHistoryHandler, BroadcastHistoryStore,
    BroadcastThumbnailHandler, BroadcastTimeHandler, CalendarHandler, CalendarImageRenderer,
    CelebrationFinder, CollabMembersReader, DispatchContext, EventGradeHandler,
    EventGradeRegistrar, FallbackMetrics, HandlerError, HelpHandler, LiveHandler, LiveQueryReader,
    MemberInfoHandler, MemberLookup, ReplySink, ScheduleCardRenderer, ScheduleHandler,
    SchedulePosterHandler, SchedulePosterReader, SendError, StreamProvider, ThumbnailDownloader,
    UpcomingHandler, send_error,
};
use hololive_bot_commands::messaging::ErrorKey;
use hololive_shared::privacylog;
use time::OffsetDateTime;

use super::admission::{AdmissionError, AdmissionLimiter, CommandAdmission};

pub trait CommandRuntime: Send + Sync {
    type Streams: StreamProvider + Clone;
    type LiveQuery: LiveQueryReader;
    type CollabMembers: CollabMembersReader + Clone;
    type Alarms: AlarmService;
    type EventGrades: EventGradeRegistrar;
    type Lookup: MemberLookup + Clone;
    type BroadcastHistory: BroadcastHistoryStore + Clone;
    type Thumbnails: ThumbnailDownloader;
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
    pub event_grades: B::EventGrades,
    pub lookup: B::Lookup,
    pub broadcast_history: B::BroadcastHistory,
    pub thumbnails: B::Thumbnails,
    pub schedule_posters: B::SchedulePosters,
    pub schedule_cards: B::ScheduleCards,
    pub celebrations: B::Celebrations,
    pub calendar_cards: B::CalendarCards,
    pub fallback_metrics: Arc<FallbackMetrics>,
}

pub struct CommandHandlers<B: CommandRuntime> {
    help: HelpHandler,
    live: LiveHandler<B::LiveQuery, B::CollabMembers, B::Lookup>,
    upcoming: UpcomingHandler<B::Streams, B::CollabMembers, B::Lookup>,
    schedule: ScheduleHandler<B::Streams, B::CollabMembers, B::Lookup>,
    schedule_poster: SchedulePosterHandler<B::SchedulePosters, B::ScheduleCards, B::Lookup>,
    event_grade: EventGradeHandler<B::EventGrades>,
    alarm: AlarmHandler<B::Alarms, B::Lookup>,
    member_info: MemberInfoHandler<B::Lookup>,
    broadcast_history: BroadcastHistoryHandler<B::BroadcastHistory, B::Lookup>,
    broadcast_thumbnail: BroadcastThumbnailHandler<B::BroadcastHistory, B::Thumbnails>,
    broadcast_time: BroadcastTimeHandler<B::BroadcastHistory, B::Lookup>,
    calendar: CalendarHandler<B::Celebrations, B::CalendarCards>,
}

impl<B: CommandRuntime> CommandHandlers<B> {
    pub fn new(init: HandlersInit<B>) -> Self {
        Self {
            help: HelpHandler::new(Arc::clone(&init.fallback_metrics)),
            live: LiveHandler::new(
                init.live_query,
                init.collab_members.clone(),
                init.lookup.clone(),
            ),
            upcoming: UpcomingHandler::new(
                init.streams.clone(),
                init.collab_members.clone(),
                init.lookup.clone(),
            ),
            schedule: ScheduleHandler::new(init.streams, init.collab_members, init.lookup.clone()),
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
            command = cmd_type.into_str(),
            "command execution started"
        );
        let ctx = &DispatchContext {
            cmd: cmd_ctx,
            reply,
            formatter: &self.formatter,
            now: (self.clock)(),
        };
        let handlers = &self.handlers;
        let outcome = async {
            match command {
                Command::Live { member } => handlers.live.execute(ctx, member).await,
                Command::Upcoming(params) => handlers.upcoming.execute(ctx, params).await,
                Command::Schedule(params) => handlers.schedule.execute(ctx, params).await,
                Command::SchedulePoster { member } => {
                    handlers.schedule_poster.execute(ctx, member).await
                }
                Command::EventGrade(params) => handlers.event_grade.execute(ctx, *params).await,
                Command::Help => handlers.help.execute(ctx).await,
                Command::AlarmAdd(target) => handlers.alarm.add(ctx, target).await,
                Command::AlarmRemove(target) => handlers.alarm.remove(ctx, target).await,
                Command::AlarmList => handlers.alarm.list(ctx).await,
                Command::AlarmClear => handlers.alarm.clear(ctx).await,
                Command::AlarmInvalid => handlers.alarm.invalid(ctx).await,
                Command::MemberInfo { query } => handlers.member_info.execute(ctx, query).await,
                Command::Calendar(params) => handlers.calendar.execute(ctx, *params).await,
                Command::BroadcastHistory(params) => {
                    handlers.broadcast_history.execute(ctx, params).await
                }
                Command::BroadcastThumbnail { video_id } => {
                    handlers.broadcast_thumbnail.execute(ctx, video_id).await
                }
                Command::BroadcastTime(params) => {
                    handlers.broadcast_time.execute(ctx, params).await
                }
                Command::Unknown => {
                    ctx.send_error(ErrorKey::UnknownCommand).await?;
                    Err(HandlerError::UnsupportedCommand(CommandType::Unknown))
                }
            }
        }
        .await;
        finish_route(cmd_ctx, cmd_type, started, outcome)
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

fn finish_route(
    cmd_ctx: &CommandContext,
    cmd_type: CommandType,
    started: Instant,
    outcome: Result<(), HandlerError>,
) -> Result<(), RouteError> {
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let chat_id = || privacylog::pseudonym(&cmd_ctx.room);
    let user_id = || privacylog::pseudonym(&cmd_ctx.user_id);
    match outcome {
        Ok(()) => {
            tracing::info!(chat_id = %chat_id(), user_id = %user_id(), command = cmd_type.into_str(), duration_ms, "command execution succeeded");
            Ok(())
        }
        Err(HandlerError::UnsupportedCommand(kind)) => {
            tracing::warn!(chat_id = %chat_id(), user_id = %user_id(), command = kind.into_str(), duration_ms, "unknown command");
            Ok(())
        }
        Err(HandlerError::Reported(key)) => {
            tracing::warn!(chat_id = %chat_id(), user_id = %user_id(), command = cmd_type.into_str(), duration_ms, error_key = ?key, "command failed after error reply");
            Ok(())
        }
        Err(error) => {
            if error.is_outcome_unknown() {
                tracing::warn!(chat_id = %chat_id(), user_id = %user_id(), command = cmd_type.into_str(), duration_ms, error = %error.log_text(), "command reply outcome unknown");
            } else {
                tracing::error!(chat_id = %chat_id(), user_id = %user_id(), command = cmd_type.into_str(), duration_ms, error = %error.log_text(), "command execution failed");
            }
            Err(RouteError::Handler(error))
        }
    }
}
