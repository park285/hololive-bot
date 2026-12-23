use std::future::{self, Future};
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use hololive_api_shared::acl::{self, Settings as AclSettings};
use hololive_api_shared::alarmhttp;
use hololive_api_shared::officialidentity::Directory;
use hololive_api_shared::scheduleposter;
use hololive_bot_commands::handlers::{FallbackMetrics, NoticeDeps, SchedulePosterNotifier};
use hololive_bot_commands::matcher::Matcher;
use hololive_bot_commands::messaging::Adapter;
use hololive_bot_commands::render::{
    Calendar, CalendarConfig, Metrics as RenderMetrics, Photos, Prerenderer, Schedule,
    ScheduleConfig,
};
use hololive_bot_durability::durability::{ReplyOutboxRepository, ReplyPolicy, Store};
use hololive_shared::secret::Secret;
use hololive_store::member::Roster;
use hololive_valkey::Valkey;
use hololive_valkey::testvalkey;
use iris_client::Client as IrisClient;

use super::support::{
    EventLog, FakeRoomDir, MemoryOutbox, StubRuntime, StubService, seeded_formatter, text_msg,
};
use crate::bot::orchestration::admission::{AdmissionLimiter, CommandAdmission};
use crate::bot::orchestration::ingress::MessageIngress;
use crate::bot::orchestration::lifecycle::{BotLifecycle, IrisReady, ReadyCache};
use crate::bot::orchestration::notice_runner::NoticeRunner;
use crate::bot::orchestration::prerender_sources::BotPrerenderSources;
use crate::bot::orchestration::router::{CommandHandlers, CommandRouter, HandlersInit};
use crate::bot::orchestration::transport::{NoticeReplySink, ObservedReplyOutbox, OutboxTransport};
use crate::bot::orchestration::{Bot, BotConfig, BotDependencies, BotInfra, ProcessError, ProdBot};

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
        _r: hololive_valkey::DualWindowRequest<'_>,
    ) -> impl Future<Output = Result<hololive_valkey::DualWindowDecision, hololive_valkey::Error>> + Send
    {
        future::ready(Ok(hololive_valkey::DualWindowDecision {
            allowed: true,
            retry_after: Duration::ZERO,
        }))
    }
}

struct OkCache;
impl ReadyCache for OkCache {
    fn ping(&self) -> impl Future<Output = Result<(), hololive_valkey::Error>> + Send {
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
impl hololive_bot_commands::handlers::ScheduleNoticeRepo for StubScheduleRepo {
    fn notice_card(
        &self,
        _notice: &scheduleposter::Notice,
        _request: &scheduleposter::CardRequest,
    ) -> impl Future<Output = Result<Option<scheduleposter::NoticeCard>, scheduleposter::Error>> + Send
    {
        future::ready(Ok(None))
    }

    fn claim_notice(
        &self,
        _l: Duration,
    ) -> impl Future<Output = Result<Option<scheduleposter::Notice>, scheduleposter::Error>> + Send
    {
        future::ready(Ok(None))
    }
    fn settle_notice(
        &self,
        _n: &scheduleposter::Notice,
        _settlement: scheduleposter::Settlement,
    ) -> impl Future<Output = Result<(), scheduleposter::Error>> + Send {
        future::ready(Ok(()))
    }
}

fn stub_command_handlers(
    stub: &StubService,
    metrics: &Arc<FallbackMetrics>,
) -> CommandHandlers<StubRuntime> {
    CommandHandlers::new(HandlersInit {
        streams: stub.clone(),
        live_query: stub.clone(),
        collab_members: stub.clone(),
        alarms: stub.clone(),
        event_grades: stub.clone(),
        lookup: stub.clone(),
        broadcast_history: stub.clone(),
        thumbnails: stub.clone(),
        schedule_posters: stub.clone(),
        schedule_cards: stub.clone(),
        celebrations: stub.clone(),
        calendar_cards: stub.clone(),
        fallback_metrics: Arc::clone(metrics),
    })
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
    panic_live_query: bool,
    fail_lookup: bool,
    outbox: Arc<MemoryOutbox>,
) -> (hololive_dbtest::TestDatabase, Bot<StubRuntime, TestInfra>) {
    let (db, formatter) = seeded_formatter().await;
    let formatter = Arc::new(formatter);
    let stub = StubService {
        panic_live_query,
        fail_lookup,
    };
    let metrics = Arc::new(FallbackMetrics::new());
    let handlers = stub_command_handlers(&stub, &metrics);
    let rooms = FakeRoomDir::default();
    let transport = Arc::new(OutboxTransport::new(outbox, Some(rooms.clone()), false));
    let render_metrics = Arc::new(RenderMetrics::default());
    let (calendar, schedule) = stub_renderers(&render_metrics);
    let bot = Bot {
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
        official_images: None,
    };
    (db, bot)
}

#[tokio::test]
async fn calendar_prerender_failures_log_each_cause_once() {
    let stub = Arc::new(StubService {
        fail_lookup: true,
        ..StubService::default()
    });
    let metrics = Arc::new(RenderMetrics::default());
    let (calendar, schedule) = stub_renderers(&metrics);
    let prerenderer = Prerenderer::new(
        BotPrerenderSources::new(Arc::clone(&stub), Arc::clone(&stub), stub),
        calendar,
        schedule,
        metrics,
    );
    let log = EventLog::start();

    assert_eq!(prerenderer.run_once().await, (0, 0));

    let failures = log.lines_with("Calendar prerender query failed");
    assert_eq!(failures.len(), 3, "{failures:?}");
    for failure in failures {
        assert!(
            failure.ends_with(
                " error=\"load calendar entries or members: load members: postgres: pool is closed\""
            ),
            "{failure}"
        );
    }
}

#[tokio::test]
async fn bot_recovers_panics_and_suppresses_error_reply_on_unknown_outcome() {
    let outbox = Arc::new(MemoryOutbox::default());
    let (_db, panicking_bot) = test_bot(true, false, Arc::clone(&outbox)).await;
    let err = Box::pin(panicking_bot.process_message(&text_msg(
        "room-1",
        "u1",
        Some("Alice"),
        "!라이브",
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
    _alarm_running: hololive_http::httpserver::Running,
    bot: ProdBot,
}

fn test_holodex_provider() -> Arc<hololive_holodex::Provider> {
    let defaults = hololive_holodex::Config::default();
    let config = hololive_holodex::Config {
        base_url: "https://127.0.0.1:9/".to_owned(),
        distributed: hololive_holodex::DistributedRateLimit {
            enabled: false,
            ..defaults.distributed.clone()
        },
        ..defaults
    };
    let tls = hololive_shared::tls::platform_client_config().expect("tls");
    let client = hololive_holodex::Client::new(config, &Secret::new("holodex-key"), tls, None)
        .expect("holodex");
    Arc::new(hololive_holodex::Provider::new(Arc::new(client), 2))
}

async fn load_strings_and_formatter(
    pool: &hololive_db::postgres::Pool,
) -> (
    Arc<hololive_store::messagestrings::MessageStrings>,
    Arc<hololive_bot_commands::formatter::Formatter>,
) {
    let templates = hololive_dbtest::messages::renderer(pool).await;
    let strings = Arc::new(templates.strings().expect("strings"));
    let formatter = Arc::new(hololive_bot_commands::formatter::Formatter::new(
        "!",
        templates,
        (*strings).clone(),
        true,
    ));
    (strings, formatter)
}

async fn prod_bot_deps(
    pool: hololive_db::postgres::Pool,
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
        reply_outbox: ObservedReplyOutbox::new(
            ReplyOutboxRepository::new(sqlite, policy),
            Arc::new(|_| {}),
        ),
        adapter: Adapter::new("!"),
        formatter,
        message_strings: strings,
        cache: valkey,
        pool: pool.clone(),
        directory: Arc::new(Directory::new(pool)),
        holodex: test_holodex_provider(),
        alarm,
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
    let alarmhttp::fixture::Fixture {
        directory: alarm_dir,
        running: alarm_running,
        client,
        ..
    } = alarmhttp::fixture::fixture(&[]);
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
    harness
        .bot
        .mark_member_profile_dirty(1, &["UC-1".to_owned()]);
    let _ = (harness.bot.render_metrics(), harness.bot.fallback_metrics());
}
