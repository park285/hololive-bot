use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::{JobKind, Revoked};
use hololive_collector_lease::fixture::{
    CHANNEL_A, Fixture, HOLD_ROW, LEASE_ROW, community, fixture,
};
use hololive_collector_lease::{CandidatePage, CandidateRequest, JobSpec};
use hololive_db::postgres::Querier;
use hololive_model::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, ObservationKind as Kind,
};
use hololive_shared::metrics::Families;
use time::OffsetDateTime;
use tokio::time::{Instant, sleep};
use tokio_util::sync::CancellationToken;

use super::executor::{completing_registry, executor_for, idle_registry, pending_registry};
use crate::runtime::{
    CandidateSource, Enqueue, FatalPhase, Scheduler, SchedulerConfig, SchedulerState,
};

type Generation = fn() -> Result<i64, hololive_collector_lease::Error>;
type Answer = fn() -> Result<CandidatePage, hololive_collector_lease::Error>;

struct Fake {
    generation: Generation,
    answers: HashMap<JobKind, Answer>,
    generations: AtomicUsize,
    queried: Mutex<Vec<JobKind>>,
}

impl Fake {
    fn new(generation: Generation, answers: HashMap<JobKind, Answer>) -> Arc<Self> {
        Arc::new(Self {
            generation,
            answers,
            generations: AtomicUsize::new(0),
            queried: Mutex::default(),
        })
    }

    fn queried(&self) -> Vec<JobKind> {
        self.queried
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl CandidateSource for Arc<Fake> {
    fn current_generation(
        &self,
    ) -> impl Future<Output = Result<i64, hololive_collector_lease::Error>> + Send {
        self.generations.fetch_add(1, Ordering::Relaxed);
        std::future::ready((self.generation)())
    }

    fn candidates(
        &self,
        request: &CandidateRequest<'_>,
    ) -> impl Future<Output = Result<CandidatePage, hololive_collector_lease::Error>> + Send {
        self.queried
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request.kind);
        let answer = self
            .answers
            .get(&request.kind)
            .map_or_else(|| Ok(empty()), |answer| answer());
        std::future::ready(answer)
    }
}

const fn empty() -> CandidatePage {
    CandidatePage {
        jobs: Vec::new(),
        truncated: false,
        next_due_at: None,
    }
}

fn config(workers: usize) -> SchedulerConfig {
    SchedulerConfig {
        workers,
        queue_capacity: 4,
        acquisition_batch: 2,
        poll_cadence: Duration::from_mins(1),
        db_timeout: Duration::from_secs(5),
    }
}

async fn faked(
    answers: HashMap<JobKind, Answer>,
) -> (Fixture, Arc<Fake>, Arc<Scheduler<Arc<Fake>>>) {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let fake = Fake::new(|| Ok(1), answers);
    let executor = executor_for(&fixture, idle_registry());
    let scheduler = Arc::new(Scheduler::new(executor, Arc::clone(&fake), config(0)));
    (fixture, fake, scheduler)
}

fn first_kind() -> JobKind {
    idle_registry().runners()[0].job()
}

fn subject(index: usize) -> JobSpec {
    JobSpec::new(
        JobKind::CommunityCollect,
        &format!("channel:{index}"),
        Duration::from_mins(1),
    )
    .expect("spec")
}

fn discovery_line<S: CandidateSource>(scheduler: &Scheduler<S>, result: &str) -> String {
    let mut families = Families::default();
    scheduler
        .executor()
        .observers()
        .metrics
        .export(&mut families, OffsetDateTime::now_utc());
    let text = String::from_utf8(families.render()).expect("utf-8");
    let prefix = format!(r#"youtube_collection_discovery_cycles_total{{result="{result}"}} "#);
    text.lines()
        .find(|line| line.starts_with(&prefix))
        .map_or_else(String::new, |line| line[prefix.len()..].to_owned())
}

async fn wait_for(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "condition did not hold in time");
        sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn discovery_queues_a_due_candidate_once() {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let executor = executor_for(&fixture, idle_registry());
    let scheduler = Scheduler::new(executor, fixture.repository.clone(), config(0));
    let stop = CancellationToken::new();
    scheduler.discover_once(&stop).await;
    let first = scheduler.snapshot();
    assert_eq!((first.queue_depth, first.discovered), (1, 1));
    scheduler.discover_once(&stop).await;
    let second = scheduler.snapshot();
    assert_eq!((second.queue_depth, second.discovered), (1, 0));
    let totals = scheduler.executor().observers().totals.snapshot();
    assert_eq!(totals.admissions.accepted, 1);
    assert_eq!(discovery_line(&scheduler, "ok"), "2");
}

#[tokio::test]
async fn a_local_contract_failure_keeps_the_cycle_going() {
    let mut answers: HashMap<JobKind, Answer> = HashMap::new();
    answers.insert(first_kind(), || {
        Err(hololive_collector_lease::Error::CandidateContract(
            CollectError::new(
                CollectionErrorCode::InternalInvariant,
                FailureClass::Internal,
                "candidate row is invalid",
            ),
        ))
    });
    let (_fixture, fake, scheduler) = faked(answers).await;
    scheduler.discover_once(&CancellationToken::new()).await;
    assert_eq!(fake.queried().len(), JobKind::ALL.len());
    assert_eq!(discovery_line(&scheduler, "candidate_load_failed"), "1");
}

#[tokio::test]
async fn a_global_failure_stops_the_cycle_and_keeps_the_cursor() {
    let failing = first_kind();
    let mut answers: HashMap<JobKind, Answer> = HashMap::new();
    answers.insert(failing, || {
        Err(hololive_collector_lease::Error::Timeout(
            "list collection job candidates",
        ))
    });
    let (_fixture, fake, scheduler) = faked(answers).await;
    let stop = CancellationToken::new();
    scheduler.discover_once(&stop).await;
    scheduler.discover_once(&stop).await;
    assert_eq!(fake.queried(), [failing, failing]);
    assert_eq!(discovery_line(&scheduler, "candidate_load_failed"), "2");
}

#[tokio::test]
async fn a_stale_projection_skips_the_cycle_without_failing_it() {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let fake = Fake::new(
        || {
            Err(hololive_collector_lease::Error::Revoked(
                Revoked::ProjectionStale,
            ))
        },
        HashMap::new(),
    );
    let executor = executor_for(&fixture, idle_registry());
    let scheduler = Scheduler::new(executor, Arc::clone(&fake), config(0));
    scheduler.discover_once(&CancellationToken::new()).await;
    assert_eq!(fake.queried(), Vec::<JobKind>::new());
    assert_eq!(fake.generations.load(Ordering::Relaxed), 1);
    assert_eq!(discovery_line(&scheduler, "ok"), "1");
}

#[tokio::test]
async fn a_scheduler_starts_once_and_stops_idempotently() {
    let (_fixture, _fake, scheduler) = faked(HashMap::new()).await;
    let parent = CancellationToken::new();
    scheduler.start(&parent).expect("start");
    assert_eq!(scheduler.snapshot().state, SchedulerState::Running);
    assert!(scheduler.start(&parent).is_err());
    scheduler.stop(Duration::from_secs(5)).await.expect("stop");
    scheduler
        .stop(Duration::from_secs(5))
        .await
        .expect("stop twice");
    assert_eq!(scheduler.snapshot().state, SchedulerState::Stopped);
    let (_other_fixture, _other_fake, unstarted) = faked(HashMap::new()).await;
    unstarted
        .stop(Duration::from_secs(1))
        .await
        .expect("stop before start");
    assert_eq!(unstarted.snapshot().state, SchedulerState::Stopped);
    assert!(unstarted.start(&parent).is_err());
}

#[tokio::test]
async fn stopping_discards_every_queued_job_once() {
    let (_fixture, _fake, scheduler) = faked(HashMap::new()).await;
    let stop = CancellationToken::new();
    for index in 0..3 {
        assert_eq!(scheduler.enqueue(&subject(index), &stop), Enqueue::Accepted);
    }
    assert_eq!(scheduler.enqueue(&subject(0), &stop), Enqueue::Deduped);
    assert_eq!(scheduler.enqueue(&subject(3), &stop), Enqueue::Accepted);
    assert_eq!(scheduler.enqueue(&subject(4), &stop), Enqueue::Full);
    assert_eq!(scheduler.snapshot().queue_depth, 4);
    scheduler.start(&CancellationToken::new()).expect("start");
    scheduler.stop(Duration::from_secs(5)).await.expect("stop");
    let totals = scheduler.executor().observers().totals.snapshot();
    assert_eq!(totals.discarded.shutdown, 4);
    assert_eq!(
        (
            totals.admissions.accepted,
            totals.admissions.duplicate,
            totals.admissions.rejected
        ),
        (4, 1, 1)
    );
    assert_eq!(scheduler.snapshot().queue_depth, 0);
}

#[tokio::test]
async fn a_fatal_report_stops_the_scheduler() {
    let (_fixture, _fake, scheduler) = faked(HashMap::new()).await;
    scheduler.start(&CancellationToken::new()).expect("start");
    let cause = CollectError::new(
        CollectionErrorCode::InternalInvariant,
        FailureClass::Internal,
        "scripted fatal",
    );
    scheduler
        .executor()
        .observers()
        .fatal
        .report(FatalPhase::Collection, &cause);
    wait_for(|| scheduler.snapshot().state == SchedulerState::Stopped).await;
}

#[tokio::test]
async fn a_worker_runs_a_queued_job_and_releases_its_key() {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let executor = executor_for(&fixture, completing_registry());
    let fake = Fake::new(|| Ok(1), HashMap::new());
    let scheduler = Arc::new(Scheduler::new(executor, fake, config(1)));
    let stop = CancellationToken::new();
    assert_eq!(scheduler.enqueue(&community(), &stop), Enqueue::Accepted);
    scheduler.start(&stop).expect("start");
    let observers = scheduler.executor().observers();
    wait_for(|| observers.totals.snapshot().attempts.success == 1).await;
    wait_for(|| scheduler.enqueue(&community(), &stop) != Enqueue::Deduped).await;
    scheduler.stop(Duration::from_secs(5)).await.expect("stop");
}

#[tokio::test]
async fn queued_jobs_turn_stale_only_after_their_maximum_age() {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let executor = executor_for(&fixture, idle_registry());
    let now = Instant::now();
    let admitted_at = |age| now.checked_sub(age).expect("instant");
    let at_limit = executor
        .admit(community(), admitted_at(Duration::from_mins(1)))
        .expect("admit");
    let past_limit = executor
        .admit(community(), admitted_at(Duration::from_secs(61)))
        .expect("admit");
    assert!(!at_limit.is_stale(now));
    assert!(past_limit.is_stale(now));
    assert_eq!(Kind::CommunityPage.as_str(), "community_page");
}

#[tokio::test]
async fn a_stop_past_its_deadline_aborts_the_running_workers() {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let executor = executor_for(&fixture, pending_registry());
    let fake = Fake::new(|| Ok(1), HashMap::new());
    let scheduler = Arc::new(Scheduler::new(executor, fake, config(1)));
    let stop = CancellationToken::new();
    let spec = community();
    assert_eq!(scheduler.enqueue(&spec, &stop), Enqueue::Accepted);
    scheduler.start(&stop).expect("start");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let conn = fixture.pool.acquire().await.expect("conn");
        let row = conn
            .query_opt(&LEASE_ROW, &[&spec.key()])
            .await
            .expect("row");
        if row.is_some_and(|row| row.get::<_, String>(1) == "ACTIVE") {
            break;
        }
        assert!(Instant::now() < deadline, "the job never became active");
        sleep(Duration::from_millis(20)).await;
    }
    let mut holder = fixture.pool.acquire().await.expect("holder");
    let tx = holder.transaction().await.expect("begin");
    tx.query_one(&HOLD_ROW, &[&spec.key()])
        .await
        .expect("hold row");
    let started = Instant::now();
    assert!(scheduler.stop(Duration::from_millis(200)).await.is_err());
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(scheduler.snapshot().state, SchedulerState::Stopped);
    tx.rollback().await.expect("rollback");
}
