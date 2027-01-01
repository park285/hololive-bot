use crate::projection::builder::Builder;
use crate::projection::limits::MAX_TARGET_COUNT;
use crate::projection::model::Projection;
use crate::projection::model::TargetSpec;
use std::assert_matches;
use std::future::{Future, ready};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use hololive_db::postgres::{Querier, SqlState, Statement, Tx};
use hololive_model::contracts::sourceobservation::ObservationKind;
use tokio::sync::Notify;

use super::super::{
    Error, InputReader, LiveCheckVideo, LiveCheckVideoQuery, PolicyBuilder, TimeFinalizationVideo,
    default_policy_schedules,
};

use super::support::{
    CHANNEL_A, Fixture, Static, chain, deadline, must_refresh, projection_now, reason, target,
    wall_now,
};

const HOUR: Duration = Duration::from_hours(1);

fn community() -> TargetSpec {
    target(
        CHANNEL_A,
        ObservationKind::CommunityPage,
        50,
        Duration::from_mins(1),
    )
}

async fn heartbeat_paths(
    f: &Fixture,
    refresher: &mut super::super::Refresher,
    first: &TargetSpec,
) -> i64 {
    let why = reason(first, "notification_target", "room:a");
    let now = projection_now();
    let input = Static::new(std::slice::from_ref(first), std::slice::from_ref(&why));
    let created = must_refresh(refresher, &input, now).await;
    let doubled = Static::new(&[first.clone(), first.clone()], &[why.clone(), why]);
    let same = must_refresh(refresher, &doubled, now + Duration::from_mins(10)).await;
    let valid_until = f.valid_until(created.generation).await;
    let observed = (
        created.changed,
        created.row_count,
        same.changed,
        same.generation,
        valid_until,
    );
    assert_eq!(
        observed,
        (
            true,
            1,
            false,
            created.generation,
            now + Duration::from_mins(70)
        )
    );
    created.generation
}

async fn reason_only_refresh(
    f: &Fixture,
    refresher: &mut super::super::Refresher,
    first: &TargetSpec,
    generation: i64,
) -> crate::projection::model::TargetReason {
    let moved = reason(first, "notification_target", "room:b");
    let reason_only = Static::new(std::slice::from_ref(first), std::slice::from_ref(&moved));
    let kept = must_refresh(
        refresher,
        &reason_only,
        projection_now() + Duration::from_mins(20),
    )
    .await;
    assert_eq!((kept.changed, kept.generation), (false, generation));
    assert_eq!(
        f.stored_reasons(generation).await,
        std::slice::from_ref(&moved)
    );
    moved
}

#[tokio::test]
async fn refresh_extends_unchanged_and_rotates_changed_projections() {
    let f = Fixture::new().await;
    let mut refresher = f.refresher(HOUR);
    let mut first = community();
    let created = heartbeat_paths(&f, &mut refresher, &first).await;
    let moved = reason_only_refresh(&f, &mut refresher, &first, created).await;
    first.poll_interval = Duration::from_mins(2);
    let at = projection_now() + Duration::from_mins(30);
    let changed = must_refresh(&mut refresher, &Static::new(&[first], &[moved]), at).await;
    let statuses = (f.status(created).await, f.status(changed.generation).await);
    assert_eq!(
        (changed.changed, statuses),
        (true, ("RETIRED".to_owned(), "CURRENT".to_owned()))
    );
    empty_projection_refresh(&f, &mut refresher, changed.generation).await;
}

async fn empty_projection_refresh(
    f: &Fixture,
    refresher: &mut super::super::Refresher,
    previous: i64,
) {
    let now = projection_now();
    let empty = must_refresh(refresher, &Static::default(), now + Duration::from_mins(40)).await;
    let stored = (
        f.target_count(empty.generation).await,
        f.eligibility(empty.generation).await,
    );
    assert_eq!(
        (
            empty.changed,
            empty.row_count,
            empty.generation == previous,
            stored
        ),
        (true, 0, false, (0, 1))
    );
    empty_heartbeat(f, refresher, empty.generation).await;
}

async fn empty_heartbeat(f: &Fixture, refresher: &mut super::super::Refresher, generation: i64) {
    let now = projection_now();
    let heartbeat =
        must_refresh(refresher, &Static::default(), now + Duration::from_mins(50)).await;
    let header = (
        f.eligibility(generation).await,
        f.valid_until(generation).await,
    );
    let expected = (false, generation, (1, now + Duration::from_mins(110)));
    assert_eq!((heartbeat.changed, heartbeat.generation, header), expected);
}

#[tokio::test]
async fn refresh_verifies_with_canonical_byte_order() {
    let f = Fixture::new().await;
    let mut refresher = f.refresher(HOUR);
    let targets = [
        target(
            "global:hololive-schedule",
            ObservationKind::Schedule,
            30,
            Duration::from_mins(5),
        ),
        target(
            "UCJFZiqLMntJufDCHc6bQixg",
            ObservationKind::CommunityPage,
            40,
            Duration::from_mins(2),
        ),
    ];
    let reasons = [
        reason(&targets[0], "fixed_global", "global:hololive-schedule"),
        reason(
            &targets[1],
            "notification_target",
            "UCJFZiqLMntJufDCHc6bQixg",
        ),
    ];
    let result = must_refresh(
        &mut refresher,
        &Static::new(&targets, &reasons),
        projection_now(),
    )
    .await;
    assert!(result.changed);
    assert_eq!(result.row_count, 2);
}

#[tokio::test]
async fn refresh_input_failure_preserves_current() {
    let f = Fixture::new().await;
    let mut refresher = f.refresher(HOUR);
    let spec = target(
        CHANNEL_A,
        ObservationKind::VideoList,
        40,
        Duration::from_mins(1),
    );
    let current = must_refresh(&mut refresher, &Static::new(&[spec], &[]), projection_now()).await;
    let error = refresher
        .refresh(
            &Static::failing("input unavailable"),
            projection_now() + Duration::from_mins(1),
            deadline(),
        )
        .await
        .expect_err("input failure");
    assert!(error.is_input_read(), "{error:?}");
    assert!(chain(&error).contains("input unavailable"));
    assert_eq!(f.status(current.generation).await, "CURRENT");
    assert_eq!(f.target_count(current.generation).await, 1);
}

#[tokio::test]
async fn refresh_rejects_conflicting_and_unbounded_targets_before_activation() {
    let f = Fixture::new().await;
    let mut refresher = f.refresher(HOUR);
    let first = community();
    let mut conflict = first.clone();
    conflict.priority = 51;
    let error = refresher
        .refresh(
            &Static::new(&[first.clone(), conflict], &[]),
            projection_now(),
            deadline(),
        )
        .await
        .expect_err("conflict");
    assert!(error.is_invalid(), "{error:?}");
    assert_eq!(f.generation_count().await, 0);
    let error = refresher
        .refresh(
            &Static::new(&vec![first; MAX_TARGET_COUNT + 1], &[]),
            projection_now(),
            deadline(),
        )
        .await
        .expect_err("unbounded");
    assert!(error.is_invalid(), "{error:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refresh_gives_up_the_guard_behind_a_stalled_reader() {
    let f = Fixture::new().await;
    let mut refresher = f.refresher(HOUR);
    let spec = community();
    let mut holder = f.db.pool().acquire().await.expect("reader lease");
    let reader = holder.transaction().await.expect("begin reader");
    reader
        .batch_execute("SELECT * FROM lock_current_youtube_collection_projection()")
        .await
        .expect("shared reader");
    let started = Instant::now();
    let error = refresher
        .refresh(
            &Static::new(std::slice::from_ref(&spec), &[]),
            projection_now(),
            deadline(),
        )
        .await
        .expect_err("writer behind a stalled reader");
    let waited = started.elapsed();
    let code = match &error {
        Error::Query { source, .. } => source.code().cloned(),
        other => panic!("unexpected refresh error: {}", chain(other)),
    };
    assert_eq!(
        code,
        Some(SqlState::LOCK_NOT_AVAILABLE),
        "{}",
        chain(&error)
    );
    assert!(
        (Duration::from_secs(2)..Duration::from_secs(5)).contains(&waited),
        "{waited:?}"
    );
    reader.rollback().await.expect("release reader");
    must_refresh(&mut refresher, &Static::new(&[spec], &[]), projection_now()).await;
}

#[tokio::test]
async fn refresher_rejects_validity_outside_bounds() {
    let f = Fixture::new().await;
    for validity in [
        Duration::from_secs(4),
        Duration::from_hours(24) + Duration::from_nanos(1),
    ] {
        let error =
            super::super::Refresher::new(f.runtime.clone(), validity).expect_err("out of bounds");
        assert_matches!(error, Error::Validity, "{error:?}");
    }
    for validity in [super::super::MIN_VALIDITY, super::super::MAX_VALIDITY] {
        super::super::Refresher::new(f.runtime.clone(), validity).expect("in bounds");
    }
}

struct Blocked {
    entered: Arc<Notify>,
    release: Arc<Notify>,
    target: TargetSpec,
}

const RAISE_INPUT: Statement = Statement::asset("UPDATE projection_input_test SET priority = 60");
const READ_INPUT: Statement = Statement::asset("SELECT priority FROM projection_input_test");

impl Builder for Blocked {
    async fn build(&self, tx: &Tx<'_>, _: SystemTime) -> Result<Projection, Error> {
        tx.execute(&RAISE_INPUT, &[])
            .await
            .map_err(Error::query("update writer input"))?;
        self.entered.notify_one();
        self.release.notified().await;
        Ok(Projection {
            targets: vec![self.target.clone()],
            reasons: Vec::new(),
        })
    }
}

struct Reading {
    built: Arc<AtomicBool>,
    target: TargetSpec,
}

impl Builder for Reading {
    async fn build(&self, tx: &Tx<'_>, _: SystemTime) -> Result<Projection, Error> {
        let row = tx
            .query_one(&READ_INPUT, &[])
            .await
            .map_err(Error::query("read writer input"))?;
        self.built.store(true, Ordering::SeqCst);
        let mut latest = self.target.clone();
        latest.priority = row.get(0);
        Ok(Projection {
            targets: vec![latest],
            reasons: Vec::new(),
        })
    }
}

#[tokio::test]
async fn projection_guard_serializes_build_before_input_reads() {
    let f = Fixture::new().await;
    f.batch(
        "CREATE TABLE projection_input_test(priority smallint NOT NULL);
             INSERT INTO projection_input_test VALUES (40);
             GRANT SELECT, UPDATE ON projection_input_test TO hololive_runtime;",
    )
    .await;
    let base = wall_now();
    let spec = target(
        CHANNEL_A,
        ObservationKind::CommunityPage,
        60,
        Duration::from_mins(1),
    );
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let blocked = Blocked {
        entered: entered.clone(),
        release: release.clone(),
        target: spec.clone(),
    };
    let built = Arc::new(AtomicBool::new(false));
    let reading = Reading {
        built: built.clone(),
        target: spec,
    };
    let (mut first, mut second) = (f.refresher(HOUR), f.refresher(HOUR));
    let overlapping = async {
        entered.notified().await;
        let refresh = second.refresh(&reading, base, deadline());
        tokio::pin!(refresh);
        let early = tokio::time::timeout(Duration::from_millis(300), &mut refresh).await;
        assert!(
            early.is_err() && !built.load(Ordering::SeqCst),
            "overlapping writer read stale input"
        );
        release.notify_one();
        refresh.await
    };
    let (left, right) = tokio::join!(
        first.refresh(&blocked, base + Duration::from_mins(1), deadline()),
        overlapping
    );
    left.expect("first writer");
    right.expect("second writer");
    serialized_input(&f, base + Duration::from_mins(61)).await;
}

async fn serialized_input(f: &Fixture, valid_until: SystemTime) {
    const CURRENT_PRIORITY: Statement = Statement::asset(
        "SELECT g.generation, t.priority FROM youtube_collection_projection_generations g
         JOIN youtube_collection_targets t ON t.projection_generation = g.generation
         WHERE g.status = 'CURRENT'",
    );
    let lease = f.db.pool().acquire().await.expect("admin");
    let row = lease
        .query_one(&CURRENT_PRIORITY, &[])
        .await
        .expect("current");
    let (generation, priority): (i64, i16) = (row.get(0), row.get(1));
    assert_eq!(priority, 60, "later build must read committed input");
    assert_eq!(f.eligibility(generation).await, 1);
    assert_eq!(f.valid_until(generation).await, valid_until);
}

type Failure = fn() -> Error;

#[derive(Default)]
struct Recording {
    operational: Vec<String>,
    videos: Vec<LiveCheckVideo>,
    failure: Option<Failure>,
    query: std::sync::Mutex<Option<LiveCheckVideoQuery>>,
}

impl InputReader for Recording {
    fn notification_channel_ids(
        &self,
        _: &Tx<'_>,
    ) -> impl Future<Output = Result<Vec<String>, Error>> + Send {
        ready(Ok(Vec::new()))
    }

    fn operational_channel_ids(
        &self,
        _: &Tx<'_>,
    ) -> impl Future<Output = Result<Vec<String>, Error>> + Send {
        ready(Ok(self.operational.clone()))
    }

    fn live_check_videos(
        &self,
        _: &Tx<'_>,
        query: &LiveCheckVideoQuery,
    ) -> impl Future<Output = Result<Vec<LiveCheckVideo>, Error>> + Send {
        *self.query.lock().expect("query lock") = Some(query.clone());
        ready(
            self.failure
                .map_or_else(|| Ok(self.videos.clone()), |failure| Err(failure())),
        )
    }

    fn time_finalization_videos(
        &self,
        _: &Tx<'_>,
    ) -> impl Future<Output = Result<Vec<TimeFinalizationVideo>, Error>> + Send {
        ready(Ok(Vec::new()))
    }
}

async fn build_with(f: &Fixture, builder: &impl Builder) -> Result<Projection, Error> {
    let mut lease = f.runtime.acquire().await.expect("lease");
    let tx = lease.transaction().await.expect("tx");
    builder.build(&tx, projection_now()).await
}

#[tokio::test]
async fn policy_builder_queries_live_check_videos_with_roster_and_budget() {
    let f = Fixture::new().await;
    let reader = Recording {
        operational: vec!["UC_OPS".to_owned()],
        videos: vec![LiveCheckVideo {
            video_id: "vid-stale".to_owned(),
            channel_id: "UC_OPS".to_owned(),
            not_before: Some(projection_now()),
            ..LiveCheckVideo::default()
        }],
        ..Recording::default()
    };
    let builder = PolicyBuilder {
        reader,
        schedules: default_policy_schedules(),
    };
    let projection = build_with(&f, &builder).await.expect("build");
    let query = builder
        .reader
        .query
        .lock()
        .expect("query lock")
        .clone()
        .expect("queried");
    assert_eq!(query.freshness_budget, Duration::from_secs(270));
    assert_eq!(query.operational_channel_ids, ["UC_OPS"]);
    assert!(
        projection
            .targets
            .iter()
            .any(|t| t.subject_key == "vid-stale"
                && t.kind == ObservationKind::VideoLiveCheck
                && t.not_before == Some(projection_now()))
    );
}

#[tokio::test]
async fn policy_builder_live_check_failures_preserve_last_good() {
    let f = Fixture::new().await;
    let failures: [Failure; 2] = [
        || Error::Input {
            action: "videos",
            source: "live check videos unavailable".into(),
        },
        || Error::Invalid(super::super::Invalid::LiveCheckVideoCount),
    ];
    for failure in failures {
        let reader = Recording {
            operational: vec!["UC_OPS".to_owned()],
            failure: Some(failure),
            ..Recording::default()
        };
        let builder = PolicyBuilder {
            reader,
            schedules: default_policy_schedules(),
        };
        let error = build_with(&f, &builder).await.expect_err("failure");
        assert!(error.is_input_read(), "{error:?}");
        assert_eq!(
            std::error::Error::source(&error).map(ToString::to_string),
            Some(failure().to_string())
        );
    }
    let mut schedules = default_policy_schedules();
    schedules.remove(&ObservationKind::LiveSnapshot);
    let builder = PolicyBuilder {
        reader: Recording::default(),
        schedules,
    };
    let error = build_with(&f, &builder)
        .await
        .expect_err("missing schedule");
    assert!(error.is_invalid() && !error.is_input_read(), "{error:?}");
    assert!(builder.reader.query.lock().expect("query lock").is_none());
}
