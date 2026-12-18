use std::sync::Arc;
use std::time::{Duration, SystemTime};

use hololive_collector_core::collecterr::{CollectError, RetryHint};
use hololive_collector_core::collection::{
    CollectResult, EnvelopeSpec, JobKind, RetryBounds, RunInput, RunOutput, envelope,
};
use hololive_collector_lease::JobSpec;
use hololive_collector_lease::fixture::{
    CHANNEL_A, DATABASE_NOW, DEFERRED_STATE, DISABLE_TARGETS, Fixture, LEASE_ROW, community,
    fixture,
};
use hololive_collector_lease::publish::fixture::{Page, community_page};
use hololive_collector_lease::publish::{Publisher, PublisherConfig};
use hololive_db::postgres::{
    AcquirePolicy, Options, Pool, PoolOptions, Querier, RuntimeParams, Statement,
};
use hololive_model::contracts::sourceobservation::{
    ChannelPhotoCoverageV1, ChannelPhotoV1, CollectionErrorCode, Completeness, Continuity,
    FailureClass, ObservationKind as Kind, Provider, Status,
};
use hololive_shared::metrics::Families;
use time::OffsetDateTime;
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use workercontract::AttemptTotals;

use crate::runtime::readiness::{PENDING_QUEUE_CAP, PostgresQueue, QueueStore};
use crate::runtime::{
    CollectFuture, Collector, ExecutionProfile, Executor, FatalPhase, Inflight, Observers, Parts,
    ProfileInput, Registry, Settings,
};

const OWNER: &str = "collector-a:00112233445566778899aabbccddeeff";
const BUDGET: Duration = Duration::from_secs(5);

type Outcome = fn(&RunInput) -> Result<CollectResult, CollectError>;
type Script = Box<dyn for<'a> Fn(&'a RunInput) -> CollectFuture<'a> + Send + Sync>;

struct Scripted {
    job: JobKind,
    script: Script,
}

impl Collector for Scripted {
    fn job(&self) -> JobKind {
        self.job
    }

    fn collect<'a>(&'a self, input: &'a RunInput) -> CollectFuture<'a> {
        (self.script)(input)
    }
}

fn unused() -> Script {
    Box::new(|_| Box::pin(async { Err(CollectError::unclassified("unused runner")) }))
}

fn registry(scripted: JobKind, script: Script) -> Registry {
    let mut runners: Vec<Arc<dyn Collector>> = JobKind::ALL
        .into_iter()
        .filter(|job| *job != scripted)
        .map(|job| {
            Arc::new(Scripted {
                job,
                script: unused(),
            }) as Arc<dyn Collector>
        })
        .collect();
    runners.push(Arc::new(Scripted {
        job: scripted,
        script,
    }));
    Registry::new(runners, |_| {
        ExecutionProfile::new(ProfileInput {
            max_calls: 1,
            request_timeout: Duration::from_secs(2),
            rate_interval: Duration::ZERO,
            inflight: 1,
            overhead: Duration::from_secs(1),
        })
    })
    .expect("registry")
}

pub(super) fn settings() -> Settings {
    Settings {
        db_timeout: BUDGET,
        admission_timeout: Duration::from_secs(1),
        publish_timeout: BUDGET,
        cleanup_timeout: BUDGET,
        queue_max_age: Duration::from_mins(1),
        max_pages: 1,
        max_success_response_bytes: 1 << 20,
        max_target_roster_rows: 100,
        retry: RetryBounds::new(Duration::from_secs(30), Duration::from_mins(15)).expect("retry"),
    }
}

struct Harness {
    fixture: Fixture,
    executor: Arc<Executor>,
    spec: JobSpec,
}

async fn harness(script: impl FnOnce(Pool) -> Script) -> Harness {
    harness_for(&[(CHANNEL_A, "community_page")], community(), script).await
}

async fn harness_for(
    targets: &[(&str, &str)],
    spec: JobSpec,
    script: impl FnOnce(Pool) -> Script,
) -> Harness {
    let fixture = fixture(targets).await;
    let registry = registry(spec.kind(), script(fixture.pool.clone()));
    Harness {
        executor: executor_for(&fixture, registry),
        fixture,
        spec,
    }
}

pub(super) fn idle_registry() -> Registry {
    registry(JobKind::CommunityCollect, unused())
}

pub(super) fn completing_registry() -> Registry {
    registry(
        JobKind::CommunityCollect,
        Box::new(|_| Box::pin(async { Ok(CollectResult::complete(RunOutput::default())) })),
    )
}

pub(super) fn pending_registry() -> Registry {
    registry(
        JobKind::CommunityCollect,
        Box::new(|_| Box::pin(std::future::pending())),
    )
}

pub(super) fn executor_for(fixture: &Fixture, registry: Registry) -> Arc<Executor> {
    executor_with(fixture, registry, settings())
}

pub(super) fn executor_with(
    fixture: &Fixture,
    registry: Registry,
    settings: Settings,
) -> Arc<Executor> {
    let parts = Parts {
        repository: fixture.repository.clone(),
        registry,
        publisher: Publisher::new(
            fixture.pool.clone(),
            PublisherConfig {
                db_timeout: BUDGET,
                publish_timeout: BUDGET,
            },
        ),
        owner: OWNER.to_owned(),
        settings,
        inflight: Inflight {
            holodex: 1,
            official: 1,
            youtubejs: 1,
        },
    };
    Arc::new(Executor::new(parts, Observers::default()))
}

impl Harness {
    async fn run(&self) {
        self.run_until(&CancellationToken::new()).await;
    }

    async fn run_until(&self, shutdown: &CancellationToken) {
        let job = self
            .executor
            .admit(self.spec.clone(), Instant::now())
            .expect("admit");
        self.executor.run(job, shutdown).await;
    }

    async fn row(&self) -> (String, Option<String>, Option<String>) {
        let key = self.spec.key().to_owned();
        let row = self
            .fixture
            .pool
            .acquire()
            .await
            .expect("lease")
            .query_one(&LEASE_ROW, &[&key])
            .await
            .expect("row");
        (row.get(1), row.get(5), row.get(6))
    }

    fn exposition(&self) -> String {
        let mut families = Families::default();
        self.executor
            .observers()
            .metrics
            .export(&mut families, OffsetDateTime::now_utc());
        String::from_utf8(families.render()).expect("utf-8")
    }

    fn attempts(&self) -> AttemptTotals {
        self.executor.observers().totals.snapshot().attempts
    }

    fn fatal(&self) -> Option<FatalPhase> {
        self.executor
            .observers()
            .fatal
            .first()
            .map(|fatal| fatal.phase)
    }
}

fn returning(result: Outcome) -> impl FnOnce(Pool) -> Script {
    move |_| Box::new(move |input| Box::pin(std::future::ready(result(input))))
}

fn page(input: &RunInput, generation_offset: i64) -> Result<CollectResult, CollectError> {
    let generation = input.generation(Kind::CommunityPage)? + generation_offset;
    let page = Page {
        post: Some("post-1"),
        ..Page::default()
    };
    let envelope = community_page(input.lease(), CHANNEL_A, generation, &page);
    let output = RunOutput::with_cursors(vec![envelope], vec![String::new()], Duration::ZERO)?;
    Ok(CollectResult::complete(output))
}

fn photo_with_failed_profile(input: &RunInput) -> Result<CollectResult, CollectError> {
    let spec = EnvelopeSpec {
        provider: Provider::YouTubeJs,
        kind: Kind::ChannelPhoto,
        subject: CHANNEL_A,
        generation: input.generation(Kind::ChannelPhoto)?,
        lease: input.lease(),
        completeness: Completeness::Complete,
        continuity: Continuity::NotApplicable,
    };
    let payload = ChannelPhotoV1 {
        channel_id: CHANNEL_A.to_owned(),
        variants: Vec::new(),
        coverage: ChannelPhotoCoverageV1 {
            channel_id: CHANNEL_A.to_owned(),
            variants: vec!["avatar".to_owned()],
        },
    };
    let output = RunOutput::new(vec![envelope(&spec, &payload)?], Duration::ZERO)?;
    let cause = failing(
        CollectionErrorCode::CollectionTimeout,
        FailureClass::Timeout,
    );
    CollectResult::partial(output, cause, &[Kind::ChannelProfile])
}

fn disabling(pool: Pool) -> Script {
    Box::new(move |input| Box::pin(disable_then_page(pool.clone(), input)))
}

async fn disable_then_page(pool: Pool, input: &RunInput) -> Result<CollectResult, CollectError> {
    let generation = input.lease().projection_generation;
    let lease = pool.acquire().await.expect("lease");
    lease
        .execute(&DISABLE_TARGETS, &[&generation])
        .await
        .expect("disable");
    page(input, 0)
}

fn failing(code: CollectionErrorCode, class: FailureClass) -> CollectError {
    CollectError::new(code, class, "scripted failure")
}

#[tokio::test]
async fn an_empty_complete_result_completes_the_slot_without_publishing() {
    let harness = harness(returning(|_| {
        Ok(CollectResult::complete(RunOutput::default()))
    }))
    .await;
    harness.run().await;
    assert_eq!(harness.row().await.0, "IDLE");
    let text = harness.exposition();
    assert!(text.contains(r#"youtube_observation_publish_total{kind="community_collect",outcome="empty",provider="youtubejs"} 1"#), "{text}");
    assert!(text.contains(r#"youtube_collection_attempts_total{kind="community_collect",provider="youtubejs",result="success"} 1"#), "{text}");
    assert!(
        harness
            .executor
            .observers()
            .readiness
            .snapshot()
            .collection_success
    );
    assert_eq!(harness.fatal(), None);
}

#[tokio::test]
async fn a_published_page_records_outcomes_and_handoff_candidates() {
    let harness = harness(returning(|input| page(input, 0))).await;
    harness.run().await;
    assert_eq!(harness.row().await.0, "IDLE");
    let text = harness.exposition();
    assert!(text.contains(r#"youtube_observation_publish_total{kind="community_page",outcome="inserted",provider="youtubejs"} 1"#), "{text}");
    assert!(text.contains(r#"youtube_collection_lease_acquire_total{kind="community_collect",provider="youtubejs",result="acquired"} 1"#), "{text}");
    let snapshot = harness.executor.observers().readiness.snapshot();
    assert_eq!(snapshot.candidates.len(), 1);
    assert_eq!(harness.fatal(), None);
}

#[tokio::test]
async fn published_observations_are_visible_to_the_readiness_queue_probe() {
    let harness = harness(returning(|input| page(input, 0))).await;
    harness.run().await;
    let candidates = harness.executor.observers().readiness.snapshot().candidates;
    let queue = PostgresQueue::new(harness.fixture.pool.clone());
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ids = candidates.clone();
    ids.push(i64::MAX);
    let rows = queue.handoff(&ids, deadline).await.expect("handoff");
    assert_eq!(
        rows,
        [(candidates[0], Some(Status::Pending)), (i64::MAX, None)]
    );
    let pending = queue
        .pending(PENDING_QUEUE_CAP, deadline)
        .await
        .expect("pending");
    assert_eq!((pending.value, pending.capped), (1, false));
    let capped = queue.pending(1, deadline).await.expect("capped");
    assert_eq!((capped.value, capped.capped), (1, false));
}

#[tokio::test]
async fn the_readiness_queue_probe_uses_the_control_lane_within_its_deadline() {
    let fixture = fixture(&[]).await;
    let options = Options {
        pool: PoolOptions {
            min_conns: 0,
            max_conns: 2,
            max_lifetime: Duration::from_hours(1),
            lifetime_jitter: Duration::ZERO,
            max_idle: Duration::from_mins(30),
            health_check_period: Duration::from_mins(1),
            acquire_ping_timeout: Duration::from_secs(1),
        },
        startup_ping_timeout: Duration::from_secs(5),
        runtime_params: RuntimeParams::default(),
        cancel: None,
        acquire: Some(AcquirePolicy {
            reserved_conns: 1,
            timeout: Duration::from_secs(30),
        }),
        after_connect: None,
    };
    let pool = Pool::open(&fixture.database().config(), &options)
        .await
        .expect("pool with a reserved control lane");
    let ordinary = pool.acquire().await.expect("ordinary lane");
    let queue = PostgresQueue::new(pool.clone());
    let pending = queue
        .pending(PENDING_QUEUE_CAP, Instant::now() + Duration::from_secs(5))
        .await
        .expect("pending through the control lane");
    assert_eq!((pending.value, pending.capped), (0, false));
    let control = pool.acquire_control().await.expect("control lane");
    let started = Instant::now();
    let exhausted = queue
        .pending(PENDING_QUEUE_CAP, started + Duration::from_millis(200))
        .await;
    assert!(exhausted.is_err());
    assert!(started.elapsed() < Duration::from_secs(1));
    drop((ordinary, control));
}

#[tokio::test]
async fn a_partial_result_publishes_what_it_has_and_defers_the_rest() {
    let spec = JobSpec::new(
        JobKind::YoutubejsChannelMetadata,
        CHANNEL_A,
        Duration::from_mins(1),
    )
    .expect("spec");
    let targets = [(CHANNEL_A, "channel_photo"), (CHANNEL_A, "channel_profile")];
    let harness = harness_for(&targets, spec, returning(photo_with_failed_profile)).await;
    harness.run().await;
    let (state, code, class) = harness.row().await;
    assert_eq!(
        (state.as_str(), code.as_deref(), class.as_deref()),
        ("DEFERRED", Some("collection_timeout"), Some("TIMEOUT"))
    );
    let text = harness.exposition();
    assert!(text.contains(r#"youtube_observation_publish_total{kind="channel_photo",outcome="inserted",provider="youtubejs"} 1"#), "{text}");
    assert!(text.contains(r#"result="success""#), "{text}");
    assert_eq!(harness.attempts().success, 1);
    assert_eq!(harness.fatal(), None);
}

#[tokio::test]
async fn ordinary_failures_defer_with_their_tuple() {
    let harness = harness(returning(|_| {
        Err(failing(
            CollectionErrorCode::CollectionFailed,
            FailureClass::Transient,
        ))
    }))
    .await;
    harness.run().await;
    let (state, code, class) = harness.row().await;
    assert_eq!(
        (state.as_str(), code.as_deref(), class.as_deref()),
        ("DEFERRED", Some("collection_failed"), Some("TRANSIENT"))
    );
    assert_eq!(harness.fatal(), None);
}

#[tokio::test]
async fn provider_cooldowns_persist_beyond_the_retry_maximum() {
    let harness = harness(returning(|_| {
        Err(
            failing(CollectionErrorCode::Cooldown, FailureClass::Cooldown)
                .with_retry(RetryHint::parse_retry_after("3600")),
        )
    }))
    .await;
    harness.run().await;
    let lease = harness.fixture.pool.acquire().await.expect("lease");
    let key = community().key().to_owned();
    let row = lease
        .query_one(&DEFERRED_STATE, &[&key])
        .await
        .expect("state");
    let now: SystemTime = lease
        .query_one(&DATABASE_NOW, &[])
        .await
        .expect("now")
        .get(0);
    let retry: Option<SystemTime> = row.get(1);
    assert_eq!(row.get::<_, String>(0), "DEFERRED");
    assert!(retry.expect("retry_not_before") > now + Duration::from_mins(15));
    assert_eq!(harness.fatal(), None);
}

#[tokio::test]
async fn result_validation_failures_defer_to_the_maximum_and_are_fatal() {
    let harness = harness(returning(|input| page(input, 1))).await;
    harness.run().await;
    let (state, code, class) = harness.row().await;
    assert_eq!(
        (state.as_str(), code.as_deref(), class.as_deref()),
        (
            "DEFERRED",
            Some("collection_internal_invariant"),
            Some("INTERNAL")
        )
    );
    assert_eq!(harness.fatal(), Some(FatalPhase::ResultValidation));
}

#[tokio::test]
async fn protocol_failures_and_runner_panics_defer_and_are_fatal() {
    let protocol = harness(returning(|_| {
        Err(failing(
            CollectionErrorCode::HelperProtocolMismatch,
            FailureClass::Protocol,
        ))
    }))
    .await;
    protocol.run().await;
    assert_eq!(protocol.row().await.0, "DEFERRED");
    assert_eq!(protocol.fatal(), Some(FatalPhase::Collection));
    let panicking =
        harness(|_| Box::new(|_| Box::pin(async { panic!("scripted runner bug") }))).await;
    panicking.run().await;
    let (state, code, _) = panicking.row().await;
    assert_eq!(
        (state.as_str(), code.as_deref()),
        ("DEFERRED", Some("collection_internal_invariant"))
    );
    assert_eq!(panicking.fatal(), Some(FatalPhase::Collection));
    assert_eq!(panicking.attempts().panic, 1);
}

#[tokio::test]
async fn targets_disabled_during_collection_release_the_slot_as_superseded() {
    let harness = harness(disabling).await;
    harness.run().await;
    let text = harness.exposition();
    assert!(text.contains(r#"result="superseded""#), "{text}");
    assert_ne!(harness.row().await.0, "ACTIVE");
    assert_eq!(harness.fatal(), None);
}

#[tokio::test]
async fn shutdown_releases_a_running_job_without_recording_a_failure() {
    let started = Arc::new(Notify::new());
    let entered = Arc::clone(&started);
    let harness = harness(move |_| {
        Box::new(move |_| {
            entered.notify_one();
            Box::pin(std::future::pending())
        })
    })
    .await;
    let shutdown = CancellationToken::new();
    let trigger = shutdown.clone();
    tokio::spawn(async move {
        started.notified().await;
        trigger.cancel();
    });
    harness.run_until(&shutdown).await;
    let (state, code, class) = harness.row().await;
    assert_eq!((state.as_str(), code, class), ("DEFERRED", None, None));
    let text = harness.exposition();
    assert!(text.contains(r#"result="canceled""#), "{text}");
    assert_eq!(harness.fatal(), None);
}

struct DropStamp(Arc<std::sync::Mutex<Option<SystemTime>>>);

impl Drop for DropStamp {
    fn drop(&mut self) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(SystemTime::now());
    }
}

async fn cancel_then_stay_busy(trigger: CancellationToken, guard: DropStamp) {
    let _guard = guard;
    std::thread::spawn(move || trigger.cancel())
        .join()
        .expect("cancel");
    std::thread::sleep(Duration::from_secs(1));
    std::future::pending::<()>().await;
}

fn cancel_then_block(
    trigger: CancellationToken,
    dropped: Arc<std::sync::Mutex<Option<SystemTime>>>,
) -> Script {
    Box::new(move |_| {
        let guard = DropStamp(Arc::clone(&dropped));
        let trigger = trigger.clone();
        Box::pin(async move {
            cancel_then_stay_busy(trigger, guard).await;
            Err(CollectError::unclassified("unreachable"))
        })
    })
}

const RELEASED_AT: Statement =
    Statement::asset("SELECT updated_at FROM youtube_collection_job_leases WHERE job_key = $1");

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_releases_the_lease_only_after_the_runner_stopped() {
    let shutdown = CancellationToken::new();
    let stamp = Arc::new(std::sync::Mutex::new(None));
    let trigger = shutdown.clone();
    let dropped = Arc::clone(&stamp);
    let harness = harness(move |_| cancel_then_block(trigger, dropped)).await;

    harness.run_until(&shutdown).await;

    let key = harness.spec.key().to_owned();
    let released: SystemTime = harness
        .fixture
        .pool
        .acquire()
        .await
        .expect("lease")
        .query_one(&RELEASED_AT, &[&key])
        .await
        .expect("row")
        .get(0);
    let dropped = *stamp.lock().expect("stamp");
    assert!(
        dropped.is_some_and(|dropped| dropped <= released),
        "lease released at {released:?} before the runner stopped ({dropped:?})"
    );
}
