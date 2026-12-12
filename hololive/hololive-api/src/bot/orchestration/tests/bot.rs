use std::future::{self, Future};
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use hololive_shared::holodex;
use hololive_shared::member::Roster;
use hololive_shared::secret::Secret;
use hololive_shared::testvalkey;
use hololive_shared::valkey::Valkey;
use iris_client::Client as IrisClient;

use super::support::{
    FakeRoomDir, MemoryOutbox, StubRuntime, StubService, seeded_formatter, text_msg,
};
use crate::acl::{self, Settings as AclSettings};
use crate::alarmhttp;
use crate::bot::durability::{ReplyOutboxRepository, ReplyPolicy, Store};
use crate::bot::handlers::{FallbackMetrics, NoticeDeps, SchedulePosterNotifier};
use crate::bot::matcher::Matcher;
use crate::bot::messaging::Adapter;
use crate::bot::orchestration::admission::{AdmissionLimiter, CommandAdmission};
use crate::bot::orchestration::ingress::MessageIngress;
use crate::bot::orchestration::lifecycle::{BotLifecycle, IrisReady, ReadyCache};
use crate::bot::orchestration::notice_runner::NoticeRunner;
use crate::bot::orchestration::prerender_sources::BotPrerenderSources;
use crate::bot::orchestration::router::{
    CollabHandlers, CommandHandlers, CommandRouter, HandlersInit,
};
use crate::bot::orchestration::transport::{NoticeReplySink, OutboxTransport};
use crate::bot::orchestration::{
    Bot, BotConfig, BotDependencies, BotInfra, BotParts, ProcessError, ProdBot,
};
use crate::bot::render::{
    Calendar, CalendarConfig, Metrics as RenderMetrics, Photos, Prerenderer, Schedule,
    ScheduleConfig,
};
use crate::officialidentity::Directory;
use crate::scheduleposter;

struct TestInfra;

impl BotInfra for TestInfra {
    type Outbox = Arc<MemoryOutbox>;
    type RoomChat = FakeRoomDir;
    type Access = FakeRoomDir;
    type Observer = FakeRoomDir;
    type Limiter = NoopLimiter;
    type CachePing = OkCache;
    type IrisPing = OkIris;
    type Notices = StubScheduleRepo;
    type NoticeLookup = StubService;
    type NoticeCards = StubService;
    type NoticeRooms = StubService;
    type PrerenderSources = BotPrerenderSources<StubService, StubService, StubService>;
}

struct NoopLimiter;
impl AdmissionLimiter for NoopLimiter {
    fn admit(
        &self,
        _r: hololive_shared::valkey::DualWindowRequest<'_>,
    ) -> impl Future<
        Output = Result<
            hololive_shared::valkey::DualWindowDecision,
            hololive_shared::valkey::Error,
        >,
    > + Send {
        future::ready(Ok(hololive_shared::valkey::DualWindowDecision {
            allowed: true,
            retry_after: Duration::ZERO,
        }))
    }
}

struct OkCache;
impl ReadyCache for OkCache {
    fn ping(&self) -> impl Future<Output = Result<(), hololive_shared::valkey::Error>> + Send {
        future::ready(Ok(()))
    }
}

struct OkIris(AtomicUsize);
impl IrisReady for OkIris {
    fn ping(&self) -> impl Future<Output = Result<(), iris_client::Error>> + Send {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        future::ready(Ok(()))
    }
}

struct StubScheduleRepo;
impl crate::bot::handlers::ScheduleNoticeRepo for StubScheduleRepo {
    async fn notice_card(
        &self,
        notice: &scheduleposter::Notice,
        request: &scheduleposter::CardRequest,
    ) -> Result<Option<scheduleposter::NoticeCard>, scheduleposter::Error> {
        let changed_posts = self.notice_change_posts(notice).await?;
        Ok(self
            .member_poster_rows(notice.poster_id, request)
            .await?
            .map(|card| scheduleposter::NoticeCard {
                card,
                changed_posts,
                revisions: serde_json::json!({}),
            }))
    }

    fn claim_notice(
        &self,
        _l: Duration,
    ) -> impl Future<Output = Result<Option<scheduleposter::Notice>, scheduleposter::Error>> + Send
    {
        future::ready(Ok(None))
    }
    fn notice_change_posts(
        &self,
        _n: &scheduleposter::Notice,
    ) -> impl Future<Output = Result<Vec<i64>, scheduleposter::Error>> + Send {
        future::ready(Ok(Vec::new()))
    }
    fn settle_notice(
        &self,
        _n: &scheduleposter::Notice,
        _settlement: scheduleposter::Settlement,
    ) -> impl Future<Output = Result<(), scheduleposter::Error>> + Send {
        future::ready(Ok(()))
    }
    fn member_poster_rows(
        &self,
        _poster_id: i64,
        _request: &scheduleposter::CardRequest,
    ) -> impl Future<Output = Result<Option<scheduleposter::Card>, scheduleposter::Error>> + Send
    {
        future::ready(Ok(None))
    }
}

fn stub_command_handlers(
    stub: &StubService,
    metrics: &Arc<FallbackMetrics>,
) -> CommandHandlers<StubRuntime> {
    CommandHandlers::new(
        HandlersInit {
            streams: stub.clone(),
            live_query: stub.clone(),
            collab_members: stub.clone(),
            alarms: stub.clone(),
            event_grades: Some(stub.clone()),
            lookup: stub.clone(),
            broadcast_history: stub.clone(),
            thumbnails: stub.clone(),
            help_images: stub.clone(),
            schedule_posters: stub.clone(),
            schedule_cards: stub.clone(),
            celebrations: stub.clone(),
            calendar_cards: stub.clone(),
            fallback_metrics: Arc::clone(metrics),
        },
        CollabHandlers {
            upcoming_streams: stub.clone(),
            upcoming_collabs: stub.clone(),
            schedule_collabs: stub.clone(),
        },
    )
}

fn stub_renderers(render_metrics: &Arc<RenderMetrics>) -> (Calendar, Schedule) {
    let photos = Photos::avatar().expect("photos");
    let calendar = Calendar::new(CalendarConfig {
        store: None,
        strings: None,
        photos: photos.clone(),
        metrics: Arc::clone(render_metrics),
    })
    .expect("calendar");
    let schedule = Schedule::new(ScheduleConfig {
        store: None,
        photos,
        metrics: Arc::clone(render_metrics),
    })
    .expect("schedule");
    (calendar, schedule)
}

async fn test_bot(
    panic_help: bool,
    fail_lookup: bool,
    outbox: Arc<MemoryOutbox>,
) -> (hololive_dbtest::TestDatabase, Bot<StubRuntime, TestInfra>) {
    let (db, formatter) = seeded_formatter().await;
    let formatter = Arc::new(formatter);
    let stub = StubService {
        panic_help,
        fail_lookup,
    };
    let metrics = Arc::new(FallbackMetrics::new());
    let handlers = stub_command_handlers(&stub, &metrics);
    let rooms = FakeRoomDir::default();
    let transport = Arc::new(OutboxTransport::new(outbox, Some(rooms.clone()), false));
    let render_metrics = Arc::new(RenderMetrics::default());
    let (calendar, schedule) = stub_renderers(&render_metrics);
    let bot = Bot::from_parts(BotParts {
        formatter: Arc::clone(&formatter),
        transport: Arc::clone(&transport),
        ingress: MessageIngress::new(Adapter::new("!"), rooms.clone(), "HoloBot", Some(rooms)),
        router: CommandRouter::new(
            handlers,
            formatter,
            CommandAdmission::new(Some(NoopLimiter)),
        ),
        lifecycle: BotLifecycle::new(OkCache, OkIris(AtomicUsize::new(0)), "http://iris"),
        notices: NoticeRunner::new(SchedulePosterNotifier::new(NoticeDeps {
            notices: StubScheduleRepo,
            lookup: stub.clone(),
            cards: stub.clone(),
            rooms: stub.clone(),
            sink: NoticeReplySink::new(transport),
        })),
        prerenderer: Prerenderer::new(
            BotPrerenderSources::new(
                Arc::new(stub.clone()),
                Arc::new(stub.clone()),
                Arc::new(stub),
            ),
            calendar,
            schedule,
            Arc::clone(&render_metrics),
        ),
        render_metrics,
        fallback_metrics: metrics,
    });
    (db, bot)
}

#[tokio::test]
async fn bot_recovers_panics_and_suppresses_error_reply_on_unknown_outcome() {
    let outbox = Arc::new(MemoryOutbox::default());
    let (_db, panicking_bot) = test_bot(true, false, Arc::clone(&outbox)).await;
    let err = Box::pin(panicking_bot.process_message(&text_msg(
        "room-1",
        "u1",
        Some("Alice"),
        "!도움말",
    )))
    .await
    .expect_err("panic must return outcome unknown");
    assert!(err.is_outcome_unknown(), "{err:?}");

    let outbox_normal = Arc::new(MemoryOutbox::default());
    let (_db2, bot) = test_bot(false, true, Arc::clone(&outbox_normal)).await;
    let msg = text_msg("room-1", "u1", Some("Alice"), "!라이브 페코라");
    let err = Box::pin(bot.process_message(&msg))
        .await
        .expect_err("lookup error must fail");
    assert!(matches!(err, ProcessError::CommandFailed(_)), "{err:?}");
    {
        let entries = outbox_normal
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(entries.len(), 1);
    }

    let outbox_fail = Arc::new(MemoryOutbox::default());
    let (_db3, fail_bot) = test_bot(false, false, Arc::clone(&outbox_fail)).await;
    *outbox_fail
        .fail_next
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some("storage error".to_owned());
    let unknown_err =
        Box::pin(fail_bot.process_message(&text_msg("room-1", "u1", Some("Alice"), "!도움말")))
            .await
            .expect_err("outbox failure must become outcome unknown");
    assert!(unknown_err.is_outcome_unknown());
    assert!(
        outbox_fail
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    );
}

struct ProdHarness {
    _db: hololive_dbtest::TestDatabase,
    _temp: tempfile::TempDir,
    _alarm_dir: tempfile::TempDir,
    _alarm_running: hololive_shared::httpserver::Running,
    bot: ProdBot,
}

fn test_holodex_provider() -> Arc<holodex::Provider> {
    let defaults = holodex::Config::default();
    let config = holodex::Config {
        base_url: "https://127.0.0.1:9/".to_owned(),
        distributed: holodex::DistributedRateLimit {
            enabled: false,
            ..defaults.distributed.clone()
        },
        ..defaults
    };
    let tls = holodex::platform_tls().expect("tls");
    let client =
        holodex::Client::new(config, &Secret::new("holodex-key"), tls, None).expect("holodex");
    Arc::new(holodex::Provider::new(Arc::new(client), 2))
}

async fn load_strings_and_formatter(
    pool: &hololive_shared::postgres::Pool,
) -> (
    Arc<hololive_shared::messagestrings::MessageStrings>,
    Arc<crate::bot::formatter::Formatter>,
) {
    let strings = Arc::new(
        hololive_shared::messagestrings::MessageStrings::load(pool)
            .await
            .expect("strings"),
    );
    let formatter = Arc::new(crate::bot::formatter::Formatter::new(
        "!",
        hololive_shared::template::Renderer::new(pool.clone()),
        (*strings).clone(),
        true,
    ));
    (strings, formatter)
}

async fn prod_bot_deps(
    pool: hololive_shared::postgres::Pool,
    valkey: Arc<Valkey>,
    alarm: Arc<alarmhttp::Client>,
    temp: &tempfile::TempDir,
) -> BotDependencies {
    let (strings, formatter) = load_strings_and_formatter(&pool).await;
    let sqlite = Store::open(temp.path().join("durable").join("bot.sqlite"))
        .await
        .expect("sqlite");
    let policy = ReplyPolicy::new(
        std::num::NonZeroU32::new(3).expect("nz"),
        Duration::from_hours(1),
    )
    .expect("policy");
    let acl_settings = AclSettings::from_env(&envutil::Env::from_pairs([("KAKAO_ROOMS", "123")]))
        .expect("acl settings");
    let acl = Arc::new(
        acl::Acl::load(pool.clone(), &acl_settings)
            .await
            .expect("acl"),
    );
    BotDependencies {
        config: BotConfig {
            bot_self_user: "HoloBot".to_owned(),
            iris_base_url: "http://127.0.0.1:3000".to_owned(),
            calendar_entry_cache_ttl: Duration::from_hours(1),
            markdown_replies: false,
        },
        iris_client: Arc::new(
            IrisClient::builder()
                .base_url("http://127.0.0.1:3000")
                .bot_token("secret")
                .transport(iris_client::TransportKind::Http1)
                .build()
                .expect("iris client"),
        ),
        reply_outbox: ReplyOutboxRepository::new(sqlite, policy).into(),
        adapter: Adapter::new("!"),
        formatter,
        message_strings: strings,
        cache: valkey,
        pool: pool.clone(),
        directory: Arc::new(Directory::new(pool)),
        holodex: test_holodex_provider(),
        alarm,
        event_grades: None,
        acl,
        official_images: None,
    }
}

async fn prod_bot_harness() -> ProdHarness {
    let db = hololive_dbtest::TestDatabase::new().await;
    let pool = db.open_role_pool("hololive_runtime").await;
    let valkey = Arc::new(
        Valkey::connect(&testvalkey::service(testvalkey::Service::Api, 5))
            .await
            .expect("valkey"),
    );
    let temp = tempfile::tempdir().expect("tempdir");
    let alarmhttp::tests::Fixture {
        directory: alarm_dir,
        running: alarm_running,
        client,
        ..
    } = alarmhttp::tests::fixture(&[]);
    let alarm = Arc::new(client);
    let _sizes = (size_of::<Matcher>(), size_of::<Roster>());
    let bot = ProdBot::new(prod_bot_deps(pool, valkey, alarm, &temp).await).expect("prod bot");
    ProdHarness {
        _db: db,
        _temp: temp,
        _alarm_dir: alarm_dir,
        _alarm_running: alarm_running,
        bot,
    }
}

#[tokio::test]
async fn prod_bot_constructs_and_accepts_dirty_hooks() {
    let harness = prod_bot_harness().await;
    assert!(
        harness
            .bot
            .accepts_message(&text_msg("123", "u1", Some("Alice"), "!도움말"))
    );
    harness.bot.trigger_card_prerender();
    harness.bot.mark_schedule_channel_dirty("UC-1");
    harness.bot.mark_schedule_member_dirty(1);
    harness
        .bot
        .mark_member_profile_dirty(1, &["UC-1".to_owned()]);
    harness.bot.mark_calendar_month_dirty(2026, 11);
    let _ = (harness.bot.render_metrics(), harness.bot.fallback_metrics());
}
