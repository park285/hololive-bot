use std::assert_matches;
use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Pool, Querier, Statement};
use hololive_dbtest::refresh_all_live_runtime_state;

use super::super::collection::{CollectionMetrics, CollectionSample, Snapshot};
use super::super::error::Fault;
use super::super::store::{Postgres, Store};
use super::exposition::{exposition, sample};
use super::support::{config, database, deadline, exec, live_budget};

pub const FIXTURE: &str = include_str!("testqueries/collection_target_observability.sql");
pub const OBSERVABILITY: &str = include_str!("../queries/collection_target_observability.sql");

pub async fn snapshot(pool: &Pool) -> Result<Snapshot, Fault> {
    Postgres::new(pool.clone(), &config(), None)
        .collection_snapshot(live_budget(), deadline())
        .await
}

fn kind_value(text: &str, metric: &str, kind: &str) -> Option<f64> {
    sample(
        text,
        &format!("hololive_youtube_collection_{metric}{{kind=\"{kind}\"}}"),
    )
}

fn rate(samples: &[CollectionSample], kind: &str) -> f64 {
    samples
        .iter()
        .find(|sample| sample.kind == kind)
        .map_or(f64::NAN, |sample| sample.per_kind[6])
}

fn progress(sample: &CollectionSample) -> [f64; 4] {
    [
        sample.per_kind[0],
        sample.per_kind[2],
        sample.per_kind[1],
        sample.per_kind[3],
    ]
}

fn assert_executable_samples(samples: &[CollectionSample]) {
    let rates = [
        ("community_collect", 1.0 / 120.0),
        ("youtubejs_content", 2.0 / 120.0),
        ("youtubejs_channel_live", 4.0 / 120.0),
        ("youtubejs_channel_live_check", 2.0 / 120.0),
        ("youtubejs_channel_metadata", 1.0 / 120.0),
        ("youtubejs_video_live", 1.0 / 120.0),
    ];
    let mut kinds: Vec<&str> = samples.iter().map(|sample| sample.kind.as_str()).collect();
    kinds.sort_unstable();
    let mut want: Vec<&str> = rates.iter().map(|(kind, _)| *kind).collect();
    want.sort_unstable();
    assert_eq!(kinds, want);
    for (kind, expected) in rates {
        assert!((rate(samples, kind) - expected).abs() == 0.0, "{kind}");
    }
    samples.iter().for_each(assert_job_progress);
}

fn assert_job_progress(sample: &CollectionSample) {
    let [completion_age, due_age] = [sample.per_kind[4], sample.per_kind[5]];
    match sample.kind.as_str() {
        "youtubejs_channel_live" => {
            assert_eq!(progress(sample), [4.0, 2.0, 1.0, 2.0]);
            assert!(completion_age >= 600.0 && due_age >= 600.0, "{sample:?}");
        }
        "youtubejs_channel_live_check" => {
            assert_eq!(progress(sample), [2.0, 0.0, 1.0, 1.0]);
            assert!(
                (30.0..600.0).contains(&completion_age) && due_age >= 600.0,
                "{sample:?}"
            );
        }
        _ => {
            assert_eq!(progress(sample), [1.0, 0.0, 1.0, 1.0], "{sample:?}");
            assert!(completion_age == 0.0, "{sample:?}");
        }
    }
}

fn live_diagnostics(sample: &CollectionSample) -> [i64; 6] {
    let live = &sample.live;
    [
        live.states[0],
        live.states[1],
        live.states[2],
        live.state_mismatch,
        live.past_due,
        live.past_due_7d,
    ]
}

fn unix(at: SystemTime) -> f64 {
    let seconds = at
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("epoch")
        .as_secs();
    f64::from(u32::try_from(seconds).expect("seconds"))
}

fn assert_snapshot_metrics(text: &str, at: SystemTime) {
    let kinds = [
        ("targets", "youtubejs_channel_live", 4.0),
        ("required_rpc_rate", "youtubejs_content", 2.0 / 120.0),
        ("required_rpc_rate", "youtubejs_channel_live", 4.0 / 120.0),
        (
            "required_rpc_rate",
            "youtubejs_channel_live_check",
            2.0 / 120.0,
        ),
        ("required_rpc_rate", "youtubejs_video_live", 1.0 / 120.0),
    ];
    for (metric, kind, want) in kinds {
        assert_eq!(
            kind_value(text, metric, kind),
            Some(want),
            "{metric} {kind}"
        );
    }
    let labelled = [
        ("live_states{state=\"LIVE\"}", 2.0),
        ("live_states{state=\"UPCOMING\"}", 3.0),
        ("live_states{state=\"other\"}", 2.0),
        ("live_state_review_targets{reason=\"state_mismatch\"}", 3.0),
        (
            "live_state_review_targets{reason=\"scheduled_before_now\"}",
            2.0,
        ),
        (
            "live_state_review_targets{reason=\"scheduled_overdue_7d\"}",
            1.0,
        ),
        ("snapshot_last_success_timestamp_seconds", unix(at)),
    ];
    for (series, want) in labelled {
        assert_eq!(
            sample(text, &format!("hololive_youtube_collection_{series}")),
            Some(want),
            "{series}"
        );
    }
}

fn observed(metrics: &CollectionMetrics, snapshot: Option<&Snapshot>, at: SystemTime) -> String {
    metrics.observe(snapshot, at);
    exposition(|families| metrics.export(families))
}

const SUCCESS: &str = "hololive_youtube_collection_snapshot_success";

#[tokio::test]
async fn collection_snapshot_includes_unqueued_and_excludes_inactive_targets() {
    let (db, pool) = database().await;
    exec(db.pool(), FIXTURE).await;
    refresh_all_live_runtime_state(db.pool()).await;
    let full = snapshot(&pool).await.expect("snapshot");
    assert_executable_samples(&full.0);
    assert_eq!(live_diagnostics(&full.0[0]), [2, 3, 2, 3, 2, 1]);
    let metrics = CollectionMetrics::default();
    let now = SystemTime::now();
    let succeeded = observed(&metrics, Some(&full), now);
    let failed = observed(&metrics, None, now + Duration::from_mins(1));
    let truncated = (full.0[..3].to_vec(), full.1.clone());
    let incomplete = observed(&metrics, Some(&truncated), now + Duration::from_mins(2));
    for (text, success) in [(&succeeded, 1.0), (&failed, 0.0), (&incomplete, 0.0)] {
        assert_eq!(sample(text, SUCCESS), Some(success));
        assert_snapshot_metrics(text, now);
    }
}

#[tokio::test]
async fn collection_snapshot_defers_sleeping_targets() {
    let (db, pool) = database().await;
    exec(db.pool(), FIXTURE).await;
    exec(
        db.pool(),
        "INSERT INTO youtube_collection_targets(projection_generation,subject_key,observation_kind,priority,poll_interval_ms,enabled,created_at,not_before)
        SELECT generation, subject, 'video_live_check', 20, 120000, true, now()-interval '10 minutes', now()+wake
        FROM youtube_collection_projection_generations CROSS JOIN (VALUES
         ('video-sleeping', interval '2 minutes'),
         ('video-awake', interval '-1 minute'),
         ('video-slept', interval '1 minute')
        ) AS seed(subject, wake)
        WHERE status='CURRENT';
        INSERT INTO youtube_collection_job_leases(job_key,provider,job_class,collection_job_kind,subject_key,
        projection_generation,poll_interval_ms,slot_state,scheduled_for,next_due_at,last_completed_at)
        SELECT 'collector:youtubejs:youtubejs_video_live:video-slept','youtubejs','SUBJECT','youtubejs_video_live','video-slept',
        generation,120000,'IDLE',now()-interval '12 minutes',now()-interval '5 minutes',now()-interval '10 minutes'
        FROM youtube_collection_projection_generations WHERE status='CURRENT'",
    )
    .await;
    let (samples, _) = snapshot(&pool).await.expect("snapshot");
    let video = samples
        .iter()
        .find(|sample| sample.kind == "youtubejs_video_live")
        .expect("video live row");
    let budget_ms = live_budget().as_secs_f64() * 1000.0;
    let want_rate = 2.0 * 1000.0 / 120_000.0 + 2.0 * 1000.0 / budget_ms;
    assert_eq!(samples.len(), 6);
    assert_eq!(
        [
            video.per_kind[0],
            video.per_kind[1],
            video.per_kind[2],
            video.per_kind[3]
        ],
        [4.0, 2.0, 0.0, 2.0]
    );
    assert!(
        video.per_kind[5] >= 60.0 && video.per_kind[4] == 0.0,
        "{video:?}"
    );
    assert!((video.per_kind[6] - want_rate).abs() <= 1e-9, "{video:?}");
}

#[tokio::test]
async fn collection_snapshot_rejects_an_invalid_projection() {
    let updates = [
        None,
        Some(
            "UPDATE youtube_collection_projection_generations SET valid_until = now() - interval '1 second' WHERE status = 'CURRENT'",
        ),
        Some(
            "UPDATE youtube_collection_projection_generations SET status = 'RETIRED' WHERE status = 'CURRENT'",
        ),
    ];
    for update in updates {
        let (db, pool) = database().await;
        if let Some(update) = update {
            exec(db.pool(), FIXTURE).await;
            exec(db.pool(), update).await;
        }
        let result = snapshot(&pool).await;
        assert_matches!(
            result,
            Err(Fault::NoCurrentProjection),
            "{update:?}: {result:?}"
        );
    }
}

pub fn state_visits(node: &serde_json::Value) -> f64 {
    let number = |key: &str| {
        node.get(key)
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0)
    };
    let relation = node
        .get("Relation Name")
        .and_then(serde_json::Value::as_str);
    let own = if matches!(
        relation,
        Some("youtube_live_reconciliation_heads" | "youtube_live_sessions")
    ) {
        (number("Actual Rows") + number("Rows Removed by Filter")) * number("Actual Loops")
    } else {
        0.0
    };
    let children = node
        .get("Plans")
        .and_then(serde_json::Value::as_array)
        .map_or(0.0, |plans| plans.iter().map(state_visits).sum());
    own + children
}

#[tokio::test]
async fn collection_live_state_work_excludes_retained_ended_history() {
    let (db, pool) = database().await;
    exec(db.pool(), FIXTURE).await;
    exec(
        db.pool(),
        "INSERT INTO youtube_live_reconciliation_heads (video_id, status)
        SELECT 'retained-' || n, 'ENDED' FROM generate_series(1, 30000) n;
        INSERT INTO youtube_live_sessions (video_id, channel_id, status, lifecycle_origin)
        SELECT 'retained-' || n, 'stale', 'ENDED', 'observed' FROM generate_series(1, 30000) n;
        ANALYZE youtube_live_reconciliation_heads;
        ANALYZE youtube_live_sessions",
    )
    .await;
    let explain =
        Statement::asset(format!("EXPLAIN (ANALYZE, FORMAT JSON) {OBSERVABILITY}").leak());
    let budget_ms = i64::try_from(live_budget().as_millis()).expect("budget");
    let plan: serde_json::Value = pool
        .acquire()
        .await
        .expect("lease")
        .query_one(&explain, &[&budget_ms])
        .await
        .expect("explain")
        .get(0);
    let plans = plan.as_array().expect("plan list");
    assert_eq!(plans.len(), 1);
    let visits = state_visits(&plans[0]["Plan"]);
    assert!(
        visits <= 256.0,
        "state snapshot visited {visits} live-state rows"
    );
}

#[derive(Clone, Copy, Debug)]
struct Cadence {
    previous: i64,
    current: i64,
    state: &'static str,
    state_due: i64,
    eligibility: i64,
    expired: bool,
    want_due: i64,
    want_effective: i64,
}

const fn idle(intervals: [i64; 2], eligibility: i64, want: [i64; 2]) -> Cadence {
    Cadence {
        previous: intervals[0],
        current: intervals[1],
        state: "IDLE",
        state_due: 0,
        eligibility,
        expired: false,
        want_due: want[0],
        want_effective: want[1],
    }
}

const fn held(state: &'static str, state_due: i64, want_due: i64) -> Cadence {
    Cadence {
        previous: 600,
        current: 60,
        state,
        state_due,
        eligibility: 0,
        expired: false,
        want_due,
        want_effective: state_due,
    }
}

const CADENCES: [Cadence; 10] = [
    idle([600, 60], 0, [1, -60]),
    idle([60, 600], 0, [1, -60]),
    idle([180, 600], 0, [0, 60]),
    held("ACTIVE", 60, 0),
    held("ACTIVE", -30, 1),
    held("DEFERRED", 60, 0),
    held("DEFERRED", -30, 1),
    idle([600, 60], 180, [0, 180]),
    idle([600, 60], -15, [1, -15]),
    Cadence {
        expired: true,
        ..idle([600, 60], 0, [0, 0])
    },
];

fn shift(at: SystemTime, seconds: i64) -> SystemTime {
    let magnitude = Duration::from_secs(seconds.unsigned_abs());
    if seconds < 0 {
        at - magnitude
    } else {
        at + magnitude
    }
}

const CURRENT_GENERATION: Statement = Statement::asset(
    "INSERT INTO youtube_collection_projection_generations(status,row_count,projection_sha256,valid_until,activated_at)
     VALUES ('CURRENT',1,repeat('c',64),statement_timestamp()+interval '1 hour',statement_timestamp())
     RETURNING generation,statement_timestamp()",
);

const CADENCE_TARGET: Statement = Statement::asset(
    "INSERT INTO youtube_collection_targets(projection_generation,subject_key,observation_kind,priority,poll_interval_ms,enabled,created_at,not_before)
     VALUES ($1,'cadence-video','video_live_check',20,$2,true,$3,$4)",
);

const CADENCE_LEASE: Statement = Statement::asset(
    "INSERT INTO youtube_collection_job_leases(job_key,provider,job_class,collection_job_kind,subject_key,
     projection_generation,poll_interval_ms,slot_state,scheduled_for,next_due_at,last_completed_at,owner_instance,lease_expires_at,retry_not_before)
     VALUES ('collector:youtubejs:youtubejs_video_live:cadence-video','youtubejs','SUBJECT','youtubejs_video_live','cadence-video',
     $1,$2,$3,$4,$5,$4,$6,$7,$8)",
);

const RETARGET: Statement = Statement::asset(
    "UPDATE youtube_collection_targets SET poll_interval_ms=$2 WHERE projection_generation=$1",
);

const EXPIRE: Statement = Statement::asset(
    "UPDATE youtube_collection_projection_generations SET valid_until=$2 WHERE generation=$1",
);

const CANDIDATES: Statement = Statement::asset(include_str!(
    "../../../../collector-lease/src/queries/subject_candidates_for_projection.sql"
));

const NOW: Statement = Statement::asset("SELECT statement_timestamp()");

async fn seed_cadence(admin: &Pool, case: Cadence) -> (i64, SystemTime) {
    let lease = admin.acquire().await.expect("admin");
    let row = lease
        .query_one(&CURRENT_GENERATION, &[])
        .await
        .expect("generation");
    let (generation, now): (i64, SystemTime) = (row.get(0), row.get(1));
    let eligible = (case.eligibility != 0).then(|| shift(now, case.eligibility));
    let (previous, current) = (case.previous * 1000, case.current * 1000);
    lease
        .execute(
            &CADENCE_TARGET,
            &[&generation, &previous, &shift(now, -600), &eligible],
        )
        .await
        .expect("target");
    let owner = (case.state == "ACTIVE").then_some("cadence-collector");
    let expires = (case.state == "ACTIVE").then(|| shift(now, case.state_due));
    let retry = (case.state == "DEFERRED").then(|| shift(now, case.state_due));
    let slot = shift(now, -120);
    let next_due = shift(slot, case.previous);
    lease
        .execute(
            &CADENCE_LEASE,
            &[
                &generation,
                &previous,
                &case.state,
                &slot,
                &next_due,
                &owner,
                &expires,
                &retry,
            ],
        )
        .await
        .expect("lease row");
    lease
        .execute(&RETARGET, &[&generation, &current])
        .await
        .expect("retarget");
    if case.expired {
        lease
            .execute(&EXPIRE, &[&generation, &shift(now, -1)])
            .await
            .expect("expire");
    }
    (generation, now)
}

async fn assert_candidates(admin: &Pool, generation: i64, case: Cadence) {
    let kinds = vec!["video_live_check".to_owned()];
    let excluded: Vec<String> = Vec::new();
    let rows = admin
        .acquire()
        .await
        .expect("admin")
        .query(
            &CANDIDATES,
            &[
                &generation,
                &kinds,
                &"youtubejs",
                &"youtubejs_video_live",
                &excluded,
                &10_i32,
            ],
        )
        .await
        .expect("candidates");
    assert_eq!(rows.len(), 1, "{case:?}");
    let row = &rows[0];
    let (valid, subject): (bool, Option<String>) = (row.get(0), row.get(1));
    let intervals: (Option<i64>, Option<i64>) = (row.get(2), row.get(3));
    assert_eq!(valid, !case.expired, "{case:?}");
    let candidates = i64::from(subject.is_some());
    assert_eq!(candidates, case.want_due, "{case:?}");
    if let Some(subject) = subject {
        let current = Some(case.current * 1000);
        assert_eq!(
            (subject.as_str(), intervals),
            ("cadence-video", (current, current))
        );
    }
}

async fn statement_now(admin: &Pool) -> SystemTime {
    admin
        .acquire()
        .await
        .expect("admin")
        .query_one(&NOW, &[])
        .await
        .expect("now")
        .get(0)
}

fn age(later: SystemTime, earlier: SystemTime) -> f64 {
    later
        .duration_since(earlier)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

fn cadence_values(text: &str) -> [Option<f64>; 4] {
    let kind = "youtubejs_video_live";
    [
        sample(text, SUCCESS),
        kind_value(text, "targets", kind),
        kind_value(text, "due_targets", kind),
        kind_value(text, "oldest_due_age_seconds", kind),
    ]
}

async fn assert_cadence_metrics(
    admin: &Pool,
    pool: &Pool,
    fixture_time: SystemTime,
    case: Cadence,
) {
    let before = statement_now(admin).await;
    let result = snapshot(pool).await;
    let after = statement_now(admin).await;
    let metrics = CollectionMetrics::default();
    let text = observed(&metrics, result.as_ref().ok(), fixture_time);
    let [success, targets, due, oldest] = cadence_values(&text);
    if case.expired {
        assert_eq!((result.is_err(), success), (true, Some(0.0)), "{case:?}");
        return;
    }
    let due_at = shift(fixture_time, case.want_effective);
    let window = age(before, due_at)..=age(after, due_at);
    #[expect(clippy::cast_precision_loss, reason = "small test counts")]
    let want_due = case.want_due as f64;
    assert_eq!(
        (success, targets, due),
        (Some(1.0), Some(1.0), Some(want_due)),
        "{case:?}"
    );
    let oldest = oldest.expect("oldest due age");
    assert!(
        window.contains(&oldest),
        "{case:?}: {oldest} not in {window:?}"
    );
}

#[tokio::test]
async fn collection_target_cadence_matches_scheduler_candidates() {
    for case in CADENCES {
        let (db, pool) = database().await;
        let (generation, fixture_time) = seed_cadence(db.pool(), case).await;
        assert_candidates(db.pool(), generation, case).await;
        assert_cadence_metrics(db.pool(), &pool, fixture_time, case).await;
    }
}
