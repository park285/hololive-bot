pub mod admission;
pub mod cached_calendar;
pub mod ingress;
pub mod lifecycle;
pub mod notice_runner;
pub mod prerender_sources;
pub mod router;
mod shared_adapters;
#[cfg(test)]
mod tests;
pub mod transport;

use std::sync::Arc;
use std::time::Duration;

use hololive_shared::holodex;
use hololive_shared::kakaoroom;
use hololive_shared::messagestrings::MessageStrings;
use hololive_shared::panicguard;
use hololive_shared::postgres::Pool;
use hololive_shared::privacylog;
use hololive_shared::valkey::{DualSlidingWindow, Valkey};
use iris_client::Client as IrisClient;
use iris_client::webhook::Message;
use tokio_util::sync::CancellationToken;

use admission::{ADMISSION_KEY_PREFIX, AdmissionLimiter, CommandAdmission};
use cached_calendar::CachedCelebrationFinder;
use ingress::{MessageIngress, PreparedCommand, RoomAccess, RoomObserver};
use lifecycle::{BotLifecycle, IrisReady, LifecycleError, ReadyCache};
use notice_runner::NoticeRunner;
use prerender_sources::BotPrerenderSources;
use router::{
    CollabHandlers, CommandHandlers, CommandRouter, CommandRuntime, HandlersInit, RouteError,
};
pub use shared_adapters::Shared;
use transport::{
    NoticeOutboxWriter, NoticeReplySink, ObservedReplyOutbox, OutboxTransport, ReplyOutboxWriter,
    RequestReplySink, RoomChatHint, RoomChatLookup,
};

use crate::acl;
use crate::alarmhttp;
use crate::bot::collabmembers;
use crate::bot::durability;
use crate::bot::formatter::Formatter;
use crate::bot::handlers::{
    FallbackMetrics, HandlerError, LiveRoomLister, MemberLookup, NoticeDeps,
    PgBroadcastHistoryStore, PgCelebrationFinder, ReplySink, ScheduleCardRenderer,
    ScheduleNoticeRepo, SchedulePosterNotifier, SendError, StaticHelpImages, send_error,
};
use crate::bot::livequery;
use crate::bot::matcher::Matcher;
use crate::bot::messaging::{Adapter, ErrorKey};
use crate::bot::official;
use crate::bot::render::{
    Calendar, CalendarConfig, Metrics as RenderMetrics, Photos, Prerenderer, RenderExecutor,
    Schedule, ScheduleConfig, Sources,
};
use crate::bot::thumbnails;
use crate::netguard;
use crate::officialidentity::Directory;
use crate::scheduleposter;

pub trait BotInfra: Send + Sync {
    type Outbox: ReplyOutboxWriter + NoticeOutboxWriter;
    type RoomChat: RoomChatLookup;
    type Access: RoomAccess;
    type Observer: RoomObserver;
    type Limiter: AdmissionLimiter;
    type CachePing: ReadyCache;
    type IrisPing: IrisReady;
    type Notices: ScheduleNoticeRepo + 'static;
    type NoticeLookup: MemberLookup + 'static;
    type NoticeCards: ScheduleCardRenderer + 'static;
    type NoticeRooms: LiveRoomLister + 'static;
    type PrerenderSources: Sources;
}

#[derive(Debug, thiserror::Error)]
pub enum OrchestrationError {
    #[error("valkey admission window: {0}")]
    Valkey(#[from] hololive_shared::valkey::Error),
    #[error("avatar photo client: {0}")]
    PhotoClient(#[from] netguard::Error),
    #[error("calendar card renderer: {0}")]
    CalendarRenderer(hololive_render::calendar::FontError),
    #[error("schedule card renderer: {0}")]
    ScheduleRenderer(hololive_render::schedulecard::FontError),
}

#[derive(Debug, thiserror::Error)]
pub enum ProcessError {
    #[error("command execution outcome unknown: {0}")]
    OutcomeUnknown(String),
    #[error("{0}")]
    CommandFailed(#[from] RouteError),
}

impl ProcessError {
    pub const fn is_outcome_unknown(&self) -> bool {
        match self {
            Self::OutcomeUnknown(_) => true,
            Self::CommandFailed(error) => error.is_outcome_unknown(),
        }
    }
}

pub struct BotConfig {
    pub bot_self_user: String,
    pub iris_base_url: String,
    pub calendar_entry_cache_ttl: Duration,
    pub markdown_replies: bool,
}

pub struct BotDependencies {
    pub config: BotConfig,
    pub iris_client: Arc<IrisClient>,
    pub reply_outbox: ObservedReplyOutbox,
    pub adapter: Adapter,
    pub formatter: Arc<Formatter>,
    pub message_strings: Arc<MessageStrings>,
    pub cache: Arc<Valkey>,
    pub pool: Pool,
    pub directory: Arc<Directory>,
    pub holodex: Arc<holodex::Provider>,
    pub alarm: Arc<alarmhttp::Client>,
    pub event_grades: Option<Arc<alarmhttp::Client>>,
    pub acl: Arc<acl::Acl>,
    pub official_images: Option<Arc<official::ImageHost>>,
}

pub struct ProdRuntime;

impl CommandRuntime for ProdRuntime {
    type Streams = Shared<holodex::Provider>;
    type LiveQuery = livequery::Repository;
    type CollabMembers = collabmembers::Reader;
    type Alarms = Shared<alarmhttp::Client>;
    type EventGrades = Shared<alarmhttp::Client>;
    type Lookup = Shared<Matcher>;
    type BroadcastHistory = PgBroadcastHistoryStore;
    type Thumbnails = thumbnails::Downloader;
    type HelpImages = StaticHelpImages;
    type SchedulePosters = scheduleposter::Store;
    type CollectedSchedules = crate::bot::collectedschedule::Reader;
    type ScheduleCards = Schedule;
    type Celebrations = CachedCelebrationFinder<PgCelebrationFinder, Valkey>;
    type CalendarCards = Calendar;
}

impl BotInfra for ProdRuntime {
    type Outbox = ObservedReplyOutbox;
    type RoomChat = Shared<kakaoroom::Catalog<IrisClient>>;
    type Access = Shared<acl::Acl>;
    type Observer = Shared<kakaoroom::Catalog<IrisClient>>;
    type Limiter = DualSlidingWindow;
    type CachePing = Shared<Valkey>;
    type IrisPing = Shared<IrisClient>;
    type Notices = scheduleposter::Store;
    type NoticeLookup = Shared<Matcher>;
    type NoticeCards = Schedule;
    type NoticeRooms = Shared<alarmhttp::Client>;
    type PrerenderSources = BotPrerenderSources<
        CachedCelebrationFinder<PgCelebrationFinder, Valkey>,
        Shared<Matcher>,
        scheduleposter::Store,
    >;
}

pub type ProdBot = Bot<ProdRuntime, ProdRuntime>;

type TransportArc<G> = Arc<OutboxTransport<<G as BotInfra>::Outbox, <G as BotInfra>::RoomChat>>;
type ProdIngress = MessageIngress<Shared<acl::Acl>, Shared<kakaoroom::Catalog<IrisClient>>>;
type ProdRouter = CommandRouter<ProdRuntime, DualSlidingWindow>;
type BotNoticeRunner<G> = NoticeRunner<
    <G as BotInfra>::Notices,
    <G as BotInfra>::NoticeLookup,
    <G as BotInfra>::NoticeCards,
    <G as BotInfra>::NoticeRooms,
    NoticeReplySink<<G as BotInfra>::Outbox, <G as BotInfra>::RoomChat>,
>;

pub struct BotParts<C: CommandRuntime, G: BotInfra> {
    pub formatter: Arc<Formatter>,
    pub transport: TransportArc<G>,
    pub ingress: MessageIngress<G::Access, G::Observer>,
    pub router: CommandRouter<C, G::Limiter>,
    pub lifecycle: BotLifecycle<G::CachePing, G::IrisPing>,
    pub notices: BotNoticeRunner<G>,
    pub prerenderer: Prerenderer<G::PrerenderSources>,
    pub render_metrics: Arc<RenderMetrics>,
    pub fallback_metrics: Arc<FallbackMetrics>,
}

pub struct Bot<C: CommandRuntime, G: BotInfra> {
    formatter: Arc<Formatter>,
    transport: TransportArc<G>,
    ingress: MessageIngress<G::Access, G::Observer>,
    router: CommandRouter<C, G::Limiter>,
    lifecycle: BotLifecycle<G::CachePing, G::IrisPing>,
    notices: BotNoticeRunner<G>,
    prerenderer: Prerenderer<G::PrerenderSources>,
    render_metrics: Arc<RenderMetrics>,
    fallback_metrics: Arc<FallbackMetrics>,
    official_images: Option<Arc<official::ImageHost>>,
}

impl ProdBot {
    pub fn new(deps: BotDependencies) -> Result<Self, OrchestrationError> {
        let render_metrics = Arc::new(RenderMetrics::default());
        let fallback_metrics = Arc::new(FallbackMetrics::new());
        let (calendar, schedule) = init_renderers(&deps, &render_metrics)?;
        let (transport, ingress) = init_messaging(&deps);
        let matcher = Shared(Arc::new(Matcher::new(Arc::clone(&deps.directory))));
        let posters = scheduleposter::Store::new(deps.pool.clone());
        let calendar_finder = init_calendar_finder(&deps);
        let router = init_router(
            &deps,
            &HandlerRefs {
                matcher: &matcher,
                posters: &posters,
                calendar_finder: &calendar_finder,
                calendar: &calendar,
                schedule: &schedule,
                fallback_metrics: &fallback_metrics,
            },
        )?;
        let notices = build_notice_runner(&NoticeInit {
            deps: &deps,
            matcher: &matcher,
            posters: &posters,
            schedule: &schedule,
            transport: &transport,
        });
        let prerenderer = Prerenderer::new(
            BotPrerenderSources::new(calendar_finder, Arc::new(matcher), Arc::new(posters)),
            calendar,
            schedule,
            Arc::clone(&render_metrics),
        );
        let lifecycle = BotLifecycle::new(
            Shared(deps.cache),
            Shared(deps.iris_client),
            deps.config.iris_base_url,
        );
        Ok(Self::from_parts(BotParts {
            formatter: deps.formatter,
            transport,
            ingress,
            router,
            lifecycle,
            notices,
            prerenderer,
            render_metrics,
            fallback_metrics,
        })
        .with_official_images(deps.official_images))
    }
}

fn init_calendar_finder(
    deps: &BotDependencies,
) -> Arc<CachedCelebrationFinder<PgCelebrationFinder, Valkey>> {
    Arc::new(CachedCelebrationFinder::new(
        Arc::new(PgCelebrationFinder::new(deps.pool.clone())),
        Arc::clone(&deps.cache),
        deps.config.calendar_entry_cache_ttl,
    ))
}

fn init_router(
    deps: &BotDependencies,
    refs: &HandlerRefs<'_>,
) -> Result<ProdRouter, OrchestrationError> {
    let limiter = DualSlidingWindow::new(deps.cache.as_ref(), ADMISSION_KEY_PREFIX)?;
    Ok(CommandRouter::new(
        build_handlers(deps, refs)?,
        Arc::clone(&deps.formatter),
        CommandAdmission::new(Some(limiter)),
    ))
}

fn init_messaging(deps: &BotDependencies) -> (TransportArc<ProdRuntime>, ProdIngress) {
    let rooms = Arc::new(kakaoroom::Catalog::new(
        deps.pool.clone(),
        Some(deps.iris_client.as_ref().clone()),
    ));
    let transport = Arc::new(OutboxTransport::new(
        deps.reply_outbox.clone(),
        Some(Shared(Arc::clone(&rooms))),
        deps.config.markdown_replies,
    ));
    let ingress = MessageIngress::new(
        deps.adapter.clone(),
        Shared(Arc::clone(&deps.acl)),
        &deps.config.bot_self_user,
        Some(Shared(rooms)),
    );
    (transport, ingress)
}

fn init_renderers(
    deps: &BotDependencies,
    render_metrics: &Arc<RenderMetrics>,
) -> Result<(Calendar, Schedule), OrchestrationError> {
    let photos = Photos::avatar()?;
    let executor = RenderExecutor::for_host();
    let calendar = Calendar::with_executor(
        CalendarConfig {
            store: Some(deps.cache.as_ref().clone()),
            strings: Some(Arc::clone(&deps.message_strings)),
            photos: photos.clone(),
            metrics: Arc::clone(render_metrics),
        },
        executor.clone(),
    )
    .map_err(OrchestrationError::CalendarRenderer)?;
    let schedule = Schedule::with_executor(
        ScheduleConfig {
            store: Some(deps.cache.as_ref().clone()),
            photos,
            metrics: Arc::clone(render_metrics),
        },
        executor,
    )
    .map_err(OrchestrationError::ScheduleRenderer)?;
    Ok((calendar, schedule))
}

struct NoticeInit<'a> {
    deps: &'a BotDependencies,
    matcher: &'a Shared<Matcher>,
    posters: &'a scheduleposter::Store,
    schedule: &'a Schedule,
    transport: &'a TransportArc<ProdRuntime>,
}

fn build_notice_runner(init: &NoticeInit<'_>) -> BotNoticeRunner<ProdRuntime> {
    NoticeRunner::new(SchedulePosterNotifier::new(NoticeDeps {
        notices: init.posters.clone(),
        lookup: init.matcher.clone(),
        cards: init.schedule.clone(),
        rooms: Shared(Arc::clone(&init.deps.alarm)),
        sink: NoticeReplySink::new(Arc::clone(init.transport))
            .with_official_images(init.deps.official_images.clone()),
    }))
}

impl<C: CommandRuntime, G: BotInfra> Bot<C, G> {
    pub fn from_parts(parts: BotParts<C, G>) -> Self {
        Self {
            formatter: parts.formatter,
            transport: parts.transport,
            ingress: parts.ingress,
            router: parts.router,
            lifecycle: parts.lifecycle,
            notices: parts.notices,
            prerenderer: parts.prerenderer,
            render_metrics: parts.render_metrics,
            fallback_metrics: parts.fallback_metrics,
            official_images: None,
        }
    }

    #[must_use]
    pub fn with_official_images(mut self, images: Option<Arc<official::ImageHost>>) -> Self {
        self.official_images = images;
        self
    }

    pub fn accepts_message(&self, message: &Message) -> bool {
        self.ingress.accepts(message)
    }

    pub async fn process_message(&self, message: &Message) -> Result<(), ProcessError> {
        let guarded = panicguard::guard("bot-message", self.process_inner(message)).await;
        match guarded {
            Ok(outcome) => outcome,
            Err(panicked) => {
                tracing::error!(panic = %panicked.panic(), "panic in command handler");
                Err(ProcessError::OutcomeUnknown(panicked.to_string()))
            }
        }
    }

    async fn process_inner(&self, message: &Message) -> Result<(), ProcessError> {
        let Some(prepared) = self.ingress.prepare(message).await else {
            return Ok(());
        };
        let identity = durability::message_identity(&message.json.message_id);
        let format = self
            .transport
            .reply_format(
                &prepared.context.room,
                Some(RoomChatHint {
                    room_type: &prepared.room_type,
                    room_link_id: &prepared.room_link_id,
                }),
            )
            .await;
        let sink = RequestReplySink::new(
            self.transport.as_ref(),
            &identity,
            prepared.context.thread_id.as_deref(),
            format,
        );
        match self
            .router
            .execute(&prepared.context, &prepared.command, &sink)
            .await
        {
            Ok(()) => Ok(()),
            Err(error) => Err(self
                .handle_route_error(&prepared.context.room, &sink, error)
                .await),
        }
    }

    pub async fn process_official(&self, message: &official::Message) -> Result<(), ProcessError> {
        let guarded =
            panicguard::guard("bot-official-message", self.process_official_inner(message)).await;
        match guarded {
            Ok(outcome) => outcome,
            Err(panicked) => {
                tracing::error!(panic = %panicked.panic(), "panic in command handler");
                Err(ProcessError::OutcomeUnknown(panicked.to_string()))
            }
        }
    }

    async fn process_official_inner(
        &self,
        message: &official::Message,
    ) -> Result<(), ProcessError> {
        let prepared = self.ingress.prepare_official(message).await;
        let replies =
            official::ReplyBuffer::new(&prepared.context.room, self.official_images.clone());
        let outcome = self.run_official(&prepared, &replies).await;
        let components = replies.into_components(message.channel_chatroom);
        if components.is_empty() {
            return outcome;
        }
        let Some(callback) = message.callback.clone() else {
            tracing::warn!(
                chat_id = %privacylog::pseudonym(&prepared.context.room),
                "kakao official message has no callback token; reply is not staged"
            );
            return outcome;
        };
        let staged =
            match official::CallbackReply::build(components, callback, message.channel_chatroom) {
                Ok(reply) => {
                    self.transport
                        .stage_kakao_callback(&prepared.context.room, &message.identity(), &reply)
                        .await
                }
                Err(error) => Err(SendError::Failed(format!(
                    "build kakao callback reply: {error}"
                ))),
            };
        if let Err(error) = staged {
            return Err(ProcessError::CommandFailed(RouteError::Handler(
                HandlerError::Send(error),
            )));
        }
        outcome
    }

    async fn run_official(
        &self,
        prepared: &PreparedCommand,
        replies: &official::ReplyBuffer,
    ) -> Result<(), ProcessError> {
        match self
            .router
            .execute(&prepared.context, &prepared.command, replies)
            .await
        {
            Ok(()) => Ok(()),
            Err(error) if replies.images_rejected() && !error.is_outcome_unknown() => {
                replies.push_notice();
                Ok(())
            }
            Err(error) => Err(self
                .handle_route_error(&prepared.context.room, replies, error)
                .await),
        }
    }

    async fn handle_route_error<R: ReplySink>(
        &self,
        room: &str,
        sink: &R,
        error: RouteError,
    ) -> ProcessError {
        if room.trim().is_empty() {
            return if error.is_outcome_unknown() {
                ProcessError::OutcomeUnknown(error.to_string())
            } else {
                ProcessError::CommandFailed(error)
            };
        }
        if error.is_outcome_unknown() {
            tracing::warn!(
                chat_id = %privacylog::pseudonym(room),
                error = %error,
                "iris reply outcome unknown; suppressing error response"
            );
            return ProcessError::OutcomeUnknown(error.to_string());
        }
        if let Err(send_err) = send_error(
            sink,
            &self.formatter,
            room,
            ErrorKey::CommandProcessingFailed,
        )
        .await
        {
            tracing::error!(
                chat_id = %privacylog::pseudonym(room),
                error = %send_err,
                "failed to send command error response"
            );
            if send_err.is_outcome_unknown() {
                return ProcessError::OutcomeUnknown(format!(
                    "{error}; error response failed: {send_err}"
                ));
            }
        }
        ProcessError::CommandFailed(error)
    }

    pub async fn start(&self, shutdown: &CancellationToken) -> Result<(), LifecycleError> {
        self.lifecycle.start(shutdown).await
    }

    pub async fn run_card_prerender(&self, shutdown: &CancellationToken) {
        self.prerenderer.run(shutdown).await;
    }

    pub async fn run_schedule_notices(&self, shutdown: &CancellationToken) {
        self.notices.run(shutdown).await;
    }

    pub fn trigger_card_prerender(&self) {
        self.prerenderer.trigger();
    }

    pub fn mark_schedule_channel_dirty(&self, channel_id: &str) {
        self.prerenderer.mark_schedule_channel_dirty(channel_id);
    }

    pub fn mark_member_profile_dirty(&self, member_id: i32, channel_ids: &[String]) {
        self.prerenderer
            .mark_member_profile_dirty(member_id, channel_ids);
    }

    pub fn mark_calendar_month_dirty(&self, year: i32, month: i32) {
        self.prerenderer.mark_calendar_month_dirty(year, month);
    }

    pub fn render_metrics(&self) -> Arc<RenderMetrics> {
        Arc::clone(&self.render_metrics)
    }

    pub fn fallback_metrics(&self) -> Arc<FallbackMetrics> {
        Arc::clone(&self.fallback_metrics)
    }
}

struct HandlerRefs<'a> {
    matcher: &'a Shared<Matcher>,
    posters: &'a scheduleposter::Store,
    calendar_finder: &'a Arc<CachedCelebrationFinder<PgCelebrationFinder, Valkey>>,
    calendar: &'a Calendar,
    schedule: &'a Schedule,
    fallback_metrics: &'a Arc<FallbackMetrics>,
}

fn build_handlers(
    deps: &BotDependencies,
    refs: &HandlerRefs<'_>,
) -> Result<CommandHandlers<ProdRuntime>, OrchestrationError> {
    let collab = collabmembers::Reader::new(deps.pool.clone(), Arc::clone(&deps.directory));
    let collected = crate::bot::collectedschedule::Reader::new(
        deps.pool.clone(),
        Arc::clone(&deps.directory),
        refs.posters.clone(),
    );
    let thumbnails = thumbnails::Downloader::new()?;
    let streams = Shared(Arc::clone(&deps.holodex));
    Ok(CommandHandlers::new(
        HandlersInit {
            streams: streams.clone(),
            live_query: livequery::Repository::new(deps.pool.clone()),
            collab_members: collab.clone(),
            alarms: Shared(Arc::clone(&deps.alarm)),
            event_grades: deps.event_grades.clone().map(Shared),
            lookup: refs.matcher.clone(),
            broadcast_history: PgBroadcastHistoryStore::new(deps.pool.clone()),
            thumbnails,
            help_images: StaticHelpImages,
            schedule_posters: refs.posters.clone(),
            collected_schedules: collected,
            schedule_cards: refs.schedule.clone(),
            celebrations: refs.calendar_finder.as_ref().clone(),
            calendar_cards: refs.calendar.clone(),
            fallback_metrics: Arc::clone(refs.fallback_metrics),
        },
        CollabHandlers {
            upcoming_streams: streams,
            upcoming_collabs: collab.clone(),
            schedule_collabs: collab,
        },
    ))
}
