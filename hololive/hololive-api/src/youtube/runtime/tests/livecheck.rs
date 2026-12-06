use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_dbtest::refresh_all_live_runtime_state;
use hololive_shared::postgres::{Pool, Querier, Statement};
use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;

use super::super::roster::{Freshness, Roster};
use super::support::{database, deadline, exec, live_budget};
use crate::youtube::targetprojection::{
    InputReader, LiveCheckVideo, LiveCheckVideoQuery, PolicyBuilder, Refreshed, Refresher,
    default_policy_schedules,
};

const OPS_CHANNEL: &str = "UC_tp_stale_ops";
const FRESH_BOUNDARY_MARGIN: Duration = Duration::from_secs(10);

fn millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).expect("millis")
}

pub const MEMBERS: &str = "INSERT INTO members(slug, channel_id, english_name, org, sync_source, status, is_graduated)
    VALUES ('tp-stale-ops', 'UC_tp_stale_ops', 'Stale Ops', 'Hololive', 'manual', 'active', false),
           ('tp-stale-grad', 'UC_tp_stale_grad', 'Stale Grad', 'Hololive', 'manual', 'graduated', true)";

const SESSIONS: &str = "INSERT INTO youtube_live_sessions(video_id, channel_id, status, scheduled_start_time, lifecycle_origin)
    VALUES ('tp-fresh', 'UC_tp_stale_ops', 'LIVE', NULL, 'observed'),
           ('tp-stale', 'UC_tp_stale_ops', 'LIVE', NULL, 'observed'),
           ('tp-seen-stale', 'UC_tp_stale_ops', 'LIVE', NULL, 'observed'),
           ('tp-no-head', 'UC_tp_stale_ops', 'LIVE', NULL, 'observed'),
           ('tp-null-clock', 'UC_tp_stale_ops', 'LIVE', NULL, 'observed'),
           ('tp-future', 'UC_tp_stale_ops', 'LIVE', NULL, 'observed'),
           ('tp-future-seen', 'UC_tp_stale_ops', 'LIVE', NULL, 'observed'),
           ('tp-inside-boundary', 'UC_tp_stale_ops', 'LIVE', NULL, 'observed'),
           ('tp-past-boundary', 'UC_tp_stale_ops', 'LIVE', NULL, 'observed'),
           ('tp-upcoming', 'UC_tp_stale_ops', 'UPCOMING', statement_timestamp() - INTERVAL '1 hour', 'metadata_only'),
           ('tp-upcoming-unknown', 'UC_tp_stale_ops', 'UPCOMING', statement_timestamp() - INTERVAL '1 hour', 'metadata_only'),
           ('tp-upcoming-later', 'UC_tp_stale_ops', 'UPCOMING', statement_timestamp() + INTERVAL '1 hour', 'metadata_only'),
           ('tp-ended', 'UC_tp_stale_ops', 'ENDED', NULL, 'observed'),
           ('tp-graduated', 'UC_tp_stale_grad', 'LIVE', NULL, 'observed'),
           ('tp-unrostered', 'UC_tp_stale_none', 'LIVE', NULL, 'observed')";

const AVAILABILITY: &str = "INSERT INTO youtube_video_availability
    (video_id,channel_id,provider,identity_confirmed,availability,method,unknown_reason,evidence_sha256,
     scheduled_for,effective_at,observed_at,received_at)
    VALUES ('tp-upcoming-unknown','UC_tp_stale_ops','youtubejs',false,'UNKNOWN','unknown','identity_missing',repeat('a',64),
            statement_timestamp()-INTERVAL '1 minute',statement_timestamp()-INTERVAL '1 minute',statement_timestamp()-INTERVAL '1 minute',statement_timestamp())";

fn heads(budget: Duration) -> String {
    let (budget, margin) = (millis(budget), millis(FRESH_BOUNDARY_MARGIN));
    format!(
        "INSERT INTO youtube_live_reconciliation_heads(video_id, status, last_live_positive_at, last_live_positive_seen_at)
        SELECT v.video_id, v.status, clock.as_of + v.positive_offset, clock.as_of + v.seen_offset
        FROM (SELECT statement_timestamp() AS as_of) clock
        CROSS JOIN (VALUES
               ('tp-fresh', 'LIVE', INTERVAL '-30 seconds', INTERVAL '-29 seconds'),
               ('tp-stale', 'LIVE', INTERVAL '-10 minutes', INTERVAL '-10 minutes'),
               ('tp-seen-stale', 'LIVE', INTERVAL '-30 seconds', INTERVAL '-10 minutes'),
               ('tp-null-clock', 'LIVE', NULL, NULL),
               ('tp-future', 'LIVE', INTERVAL '1 minute', INTERVAL '0'),
               ('tp-future-seen', 'LIVE', INTERVAL '-30 seconds', INTERVAL '1 minute'),
               ('tp-inside-boundary', 'LIVE', -({budget}::bigint - {margin}::bigint) * INTERVAL '1 millisecond',
                                              -({budget}::bigint - {margin}::bigint) * INTERVAL '1 millisecond'),
               ('tp-past-boundary', 'LIVE', -({budget}::bigint + 1) * INTERVAL '1 millisecond', INTERVAL '-30 seconds'),
               ('tp-upcoming', 'UPCOMING', NULL, NULL),
               ('tp-ended', 'LIVE', INTERVAL '-10 minutes', INTERVAL '-10 minutes'),
               ('tp-graduated', 'LIVE', INTERVAL '-10 minutes', INTERVAL '-10 minutes'),
               ('tp-unrostered', 'LIVE', INTERVAL '-10 minutes', INTERVAL '-10 minutes')
        ) AS v(video_id, status, positive_offset, seen_offset)"
    )
}

async fn seed_live_check_videos(admin: &Pool) {
    exec(admin, MEMBERS).await;
    exec(admin, SESSIONS).await;
    exec(admin, &heads(live_budget())).await;
    exec(admin, AVAILABILITY).await;
    refresh_all_live_runtime_state(admin).await;
}

pub const ROSTER: Roster = Roster {
    time_finalization_backlog_batch_size: 0,
};

async fn read_live_check_videos(pool: &Pool) -> (Vec<LiveCheckVideo>, SystemTime) {
    let mut lease = pool.acquire().await.expect("lease");
    let tx = lease.transaction().await.expect("tx");
    let operational = ROSTER
        .operational_channel_ids(&tx)
        .await
        .expect("operational");
    let query = LiveCheckVideoQuery {
        operational_channel_ids: operational,
        freshness_budget: live_budget(),
    };
    let videos = ROSTER.live_check_videos(&tx, &query).await.expect("videos");
    let queried = tx
        .query_one_unprepared("SELECT statement_timestamp()")
        .await
        .expect("clock")
        .get(0);
    (videos, queried)
}

fn classify(videos: &[LiveCheckVideo], queried: SystemTime) -> BTreeMap<&str, &'static str> {
    videos
        .iter()
        .map(|video| {
            assert_eq!(video.channel_id, OPS_CHANNEL, "{}", video.video_id);
            let class = match video.not_before {
                None => "none",
                Some(at) if at > queried => "sleeping",
                Some(_) => "eligible",
            };
            (video.video_id.as_str(), class)
        })
        .collect()
}

#[tokio::test]
async fn live_check_video_input_keeps_structural_membership_with_not_before() {
    let (db, pool) = database().await;
    seed_live_check_videos(db.pool()).await;
    let (videos, queried) = read_live_check_videos(&pool).await;
    let want = BTreeMap::from([
        ("tp-fresh", "sleeping"),
        ("tp-inside-boundary", "sleeping"),
        ("tp-upcoming-unknown", "sleeping"),
        ("tp-stale", "eligible"),
        ("tp-seen-stale", "eligible"),
        ("tp-past-boundary", "eligible"),
        ("tp-future", "none"),
        ("tp-future-seen", "none"),
        ("tp-no-head", "none"),
        ("tp-null-clock", "none"),
        ("tp-upcoming", "none"),
    ]);
    let ids: Vec<&str> = videos.iter().map(|video| video.video_id.as_str()).collect();
    assert_eq!(classify(&videos, queried), want);
    assert!(ids.is_sorted(), "{ids:?}");
}

struct Latency {
    pool: Pool,
    admin: Pool,
    refresher: Refresher,
    builder: PolicyBuilder<Roster>,
}

impl Latency {
    async fn refresh(&mut self, at: SystemTime) -> Refreshed {
        self.refresher
            .refresh(&self.builder, at, deadline())
            .await
            .expect("refresh")
    }
}

async fn latency_projection(admin: Pool, pool: Pool) -> Latency {
    exec(&admin, MEMBERS).await;
    exec(
        &admin,
        "INSERT INTO youtube_live_sessions(video_id, channel_id, status, lifecycle_origin) VALUES ('tp-latency', 'UC_tp_stale_ops', 'LIVE', 'observed');
        INSERT INTO youtube_live_reconciliation_heads(video_id, status, last_live_positive_at, last_live_positive_seen_at)
        VALUES ('tp-latency', 'LIVE', statement_timestamp(), statement_timestamp())",
    )
    .await;
    refresh_all_live_runtime_state(&admin).await;
    Latency {
        refresher: Refresher::new(pool.clone(), Duration::from_hours(1)).expect("refresher"),
        builder: PolicyBuilder {
            reader: ROSTER,
            schedules: default_policy_schedules(),
        },
        pool,
        admin,
    }
}

async fn set_positive_age(admin: &Pool, age: Duration) {
    let age = millis(age);
    exec(
        admin,
        &format!(
            "UPDATE youtube_live_reconciliation_heads
             SET last_live_positive_at = statement_timestamp() - {age}::bigint * INTERVAL '1 millisecond',
                 last_live_positive_seen_at = statement_timestamp() - {age}::bigint * INTERVAL '1 millisecond'
             WHERE video_id = 'tp-latency'"
        ),
    )
    .await;
    refresh_all_live_runtime_state(admin).await;
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Target {
    found: bool,
    reason: String,
    member_since: i64,
    not_before: Option<SystemTime>,
    sleeping: bool,
}

impl Target {
    fn held_since(&self, generation: i64) -> bool {
        self.found && self.member_since == generation
    }
}

const VIDEO_TARGET: Statement = Statement::asset(
    "SELECT r.reason_kind || '/' || r.reason_key, t.member_since_generation, t.not_before,
            COALESCE(t.not_before > statement_timestamp(), false)
     FROM youtube_collection_targets t
     JOIN youtube_collection_projection_generations g ON g.generation = t.projection_generation
     JOIN youtube_collection_target_reasons r
       ON r.projection_generation = t.projection_generation
      AND r.subject_key = t.subject_key AND r.observation_kind = t.observation_kind
     WHERE g.status = 'CURRENT' AND t.subject_key = 'tp-latency' AND t.observation_kind = 'video_live_check'",
);

async fn current_video_target(admin: &Pool) -> Target {
    let rows = admin
        .acquire()
        .await
        .expect("admin")
        .query(&VIDEO_TARGET, &[])
        .await
        .expect("target");
    assert!(
        rows.len() <= 1,
        "tp-latency has more than one video live check reason"
    );
    rows.first().map_or_else(Target::default, |row| Target {
        found: true,
        reason: row.get(0),
        member_since: row.get(1),
        not_before: row.get(2),
        sleeping: row.get(3),
    })
}

const LIVE_SNAPSHOT_MEMBER_SINCE: Statement = Statement::asset(
    "SELECT member_since_generation FROM youtube_collection_targets
     WHERE projection_generation = $1 AND subject_key = $2 AND observation_kind = 'live_snapshot'",
);

async fn live_snapshot_member_since(admin: &Pool, generation: i64) -> i64 {
    admin
        .acquire()
        .await
        .expect("admin")
        .query_one(&LIVE_SNAPSHOT_MEMBER_SINCE, &[&generation, &OPS_CHANNEL])
        .await
        .expect("member since")
        .get(0)
}

async fn stale_phase(latency: &mut Latency, first: &Refreshed) {
    set_positive_age(&latency.admin, live_budget() + Duration::from_mins(1)).await;
    let stale = latency.refresh(SystemTime::now()).await;
    let target = current_video_target(&latency.admin).await;
    assert_eq!((stale.changed, stale.generation), (false, first.generation));
    let held = target.held_since(first.generation);
    assert_eq!(
        (held, target.sleeping, target.not_before.is_some()),
        (true, false, true),
        "{target:?}"
    );
}

async fn recovered_phase(latency: &mut Latency, first: &Refreshed) {
    set_positive_age(&latency.admin, Duration::ZERO).await;
    let recovered = latency.refresh(SystemTime::now()).await;
    let target = current_video_target(&latency.admin).await;
    assert_eq!(
        (recovered.changed, recovered.generation, target.sleeping),
        (false, first.generation, true),
        "{target:?}"
    );
}

#[tokio::test]
async fn projection_refresh_keeps_live_video_membership_across_freshness() {
    let (db, pool) = database().await;
    let mut latency = latency_projection(db.pool().clone(), pool).await;
    let first = latency.refresh(SystemTime::now()).await;
    let fresh = current_video_target(&latency.admin).await;
    assert!(
        fresh.held_since(first.generation) && fresh.sleeping,
        "{fresh:?}"
    );
    assert_eq!(fresh.reason, format!("live_session_check/{OPS_CHANNEL}"));
    stale_phase(&mut latency, &first).await;
    recovered_phase(&mut latency, &first).await;
    exec(
        &latency.admin,
        "UPDATE youtube_live_sessions SET status = 'ENDED', ended_at = statement_timestamp() WHERE video_id = 'tp-latency'",
    )
    .await;
    refresh_all_live_runtime_state(&latency.admin).await;
    let ended = latency.refresh(SystemTime::now()).await;
    let after_end = current_video_target(&latency.admin).await;
    assert!(ended.changed && !after_end.found, "{ended:?} {after_end:?}");
    assert_eq!(
        live_snapshot_member_since(&latency.admin, ended.generation).await,
        first.generation
    );
    drop(latency.pool);
}

const CLOCK: Statement = Statement::asset("SELECT clock_timestamp()");

const POSITIVE_NOW: Statement = Statement::asset(
    "UPDATE youtube_live_reconciliation_heads
     SET last_live_positive_at = statement_timestamp(), last_live_positive_seen_at = statement_timestamp()
     WHERE video_id = 'tp-latency'
     RETURNING last_live_positive_at > $1::timestamptz",
);

#[tokio::test]
async fn projection_refresh_judges_a_positive_committed_after_the_refresh_clock() {
    let (db, pool) = database().await;
    let mut latency = latency_projection(db.pool().clone(), pool).await;
    set_positive_age(&latency.admin, live_budget() + Duration::from_mins(1)).await;
    let admin = latency.admin.acquire().await.expect("admin");
    let captured: SystemTime = admin.query_one(&CLOCK, &[]).await.expect("clock").get(0);
    let after_capture: bool = admin
        .query_one(&POSITIVE_NOW, &[&captured])
        .await
        .expect("positive")
        .get(0);
    drop(admin);
    refresh_all_live_runtime_state(&latency.admin).await;
    latency.refresh(captured).await;
    let target = current_video_target(&latency.admin).await;
    assert!(after_capture);
    assert!(target.found && target.sleeping, "{target:?}");
}

const SQL_DEADLINE: Statement = Statement::asset(
    "SELECT $2::text::timestamptz, $3::text::timestamptz, $4::text::timestamptz, $5::text::timestamptz,
     GREATEST(
        CASE WHEN $2::text::timestamptz <= $1 AND $3::text::timestamptz <= $1
            THEN LEAST($2::text::timestamptz,$3::text::timestamptz)+$6::bigint*INTERVAL '1 millisecond' END,
        CASE WHEN $4::text::timestamptz <= $1 AND $5::text::timestamptz <= $1
            THEN LEAST($4::text::timestamptz,$5::text::timestamptz)+$6::bigint*INTERVAL '1 millisecond' END)",
);

type Facts = [Option<String>; 4];

fn freshness_cases(as_of: SystemTime) -> Vec<(&'static str, Facts)> {
    let stamp = |offset_micros: i64| {
        let magnitude = Duration::from_micros(offset_micros.unsigned_abs());
        let at = if offset_micros < 0 {
            as_of - magnitude
        } else {
            as_of + magnitude
        };
        Some(
            Timestamp::new(OffsetDateTime::from(at))
                .expect("timestamp")
                .to_string(),
        )
    };
    let word = |text: &str| Some(text.to_owned());
    let (second, hour, minute) = (1_000_000, 3_600_000_000, 60_000_000);
    vec![
        ("null", [None, None, None, None]),
        ("exact_clock", [stamp(0), stamp(0), None, None]),
        ("effective_future", [stamp(1), stamp(0), None, None]),
        ("seen_future", [stamp(0), stamp(1), None, None]),
        ("missing_seen", [stamp(0), None, None, None]),
        ("earlier_seen", [stamp(-second), stamp(-hour), None, None]),
        ("exact_budget", [stamp(-270 * second), stamp(0), None, None]),
        (
            "availability_later",
            [
                stamp(-hour),
                stamp(-hour),
                stamp(-second),
                stamp(-2 * second),
            ],
        ),
        (
            "invalid_availability",
            [stamp(-minute), stamp(-minute), stamp(second), stamp(0)],
        ),
        (
            "positive_infinity",
            [word("infinity"), stamp(0), None, None],
        ),
        (
            "negative_infinity",
            [word("-infinity"), stamp(0), None, None],
        ),
    ]
}

#[tokio::test]
async fn live_check_freshness_matches_sql_clock_boundaries() {
    let (db, _pool) = database().await;
    let as_of = UNIX_EPOCH + Duration::from_hours(497_712);
    let budget = Duration::from_secs(270) + Duration::from_micros(999);
    let budget_ms = millis(budget);
    let lease = db.pool().acquire().await.expect("admin");
    for (name, facts) in freshness_cases(as_of) {
        let [positive, positive_seen, availability, availability_seen] = &facts;
        let row = lease
            .query_one(
                &SQL_DEADLINE,
                &[
                    &as_of,
                    positive,
                    positive_seen,
                    availability,
                    availability_seen,
                    &budget_ms,
                ],
            )
            .await
            .expect("sql deadline");
        let freshness = Freshness {
            as_of,
            positive: (row.get(0), row.get(1)),
            availability: (row.get(2), row.get(3)),
        };
        let want: Option<SystemTime> = if name.ends_with("_infinity") {
            None
        } else {
            row.get(4)
        };
        assert_eq!(freshness.not_before(budget), want, "{name}");
    }
}
