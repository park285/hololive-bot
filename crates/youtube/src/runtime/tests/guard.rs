use crate::projection::Builder;
use crate::projection::MAX_TARGET_COUNT;
use crate::projection::Projection;
use std::time::{Duration, Instant, SystemTime};

use crate::projection::{Error, PolicyBuilder, Refreshed, Refresher, default_policy_schedules};
use hololive_db::postgres::{self, Lease, Pool, Querier, Statement, Tx};
use hololive_dbtest::{TestDatabase, refresh_all_live_runtime_state};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::super::roster::Roster;
use super::diagnostics::seed_lifecycle_receipts;
use super::livecheck::ROSTER;
use super::support::{database, deadline, exec};

const GUARD_POPULATION: &str = "DELETE FROM alarms;
    UPDATE members SET status='graduated',is_graduated=true;
    INSERT INTO members(slug,channel_id,english_name,org,sync_source,status,is_graduated)
    SELECT 'guard-'||n,CASE WHEN n=1 THEN 'load-channel' ELSE 'guard-channel-'||n END,
           'Guard '||n,'Hololive','manual','active',false FROM generate_series(1,2249) n;
    INSERT INTO alarms(room_id,user_id,channel_id) VALUES ('guard-room','guard-user','load-channel');
    INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,lifecycle_origin)
    SELECT 'guard-live-'||n,'load-channel','LIVE',repeat('x',500),'observed'
    FROM generate_series(1,1000) n;
    INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,lifecycle_origin)
    SELECT 'load-'||n,'load-channel','UPCOMING',repeat('x',500),'legacy_unknown'
    FROM generate_series(1,500) n;
    INSERT INTO youtube_live_reconciliation_heads(video_id,status)
    SELECT video_id,status FROM youtube_live_sessions";

const GUARD_ANALYZE: &str = "ANALYZE members; ANALYZE alarms; ANALYZE youtube_live_sessions;
    ANALYZE youtube_live_reconciliation_heads; ANALYZE youtube_live_review_receipts";

const READERS: usize = 4;

struct GuardLoad {
    db: TestDatabase,
    pool: Pool,
    readers: [Lease; READERS],
}

fn policy() -> PolicyBuilder<Roster> {
    PolicyBuilder {
        reader: ROSTER,
        schedules: default_policy_schedules(),
    }
}

fn refresh_deadline() -> Instant {
    Instant::now() + Duration::from_mins(1)
}

async fn refresh(pool: &Pool, builder: &impl Builder) -> Refreshed {
    let mut projector = Refresher::new(pool.clone(), Duration::from_hours(1)).expect("refresher");
    let outcome = projector
        .refresh(builder, SystemTime::now(), refresh_deadline())
        .await
        .expect("refresh");
    assert_eq!(outcome.row_count, MAX_TARGET_COUNT);
    outcome
}

async fn reader(db: &TestDatabase) -> Lease {
    db.open_pool().await.acquire().await.expect("reader")
}

async fn seed_guard(admin: &Pool) {
    exec(admin, GUARD_POPULATION).await;
    refresh_all_live_runtime_state(admin).await;
    seed_lifecycle_receipts(admin).await;
    exec(admin, GUARD_ANALYZE).await;
}

async fn guard_load() -> GuardLoad {
    let (db, pool) = database().await;
    Box::pin(seed_guard(db.pool())).await;
    Box::pin(refresh(&pool, &policy())).await;
    let readers = [
        reader(&db).await,
        reader(&db).await,
        reader(&db).await,
        reader(&db).await,
    ];
    GuardLoad { db, pool, readers }
}

const SHARED_GUARD: Statement =
    Statement::asset("SELECT generation FROM lock_current_youtube_collection_projection()");

async fn read_shared_guard(lease: &mut Lease) -> Result<Option<i64>, postgres::Error> {
    let tx = lease.transaction().await?;
    let rows = tx.query(&SHARED_GUARD, &[]).await?;
    tx.commit().await?;
    Ok(rows.first().map(|row| row.get(0)))
}

struct Paused {
    builder: PolicyBuilder<Roster>,
    entered: CancellationToken,
}

impl Builder for Paused {
    async fn build(&self, tx: &Tx<'_>, now: SystemTime) -> Result<Projection, Error> {
        let projection = self.builder.build(tx, now).await?;
        self.entered.cancel();
        std::future::pending::<()>().await;
        Ok(projection)
    }
}

struct Observed<'a> {
    builder: &'a PolicyBuilder<Roster>,
    entered: CancellationToken,
}

impl Builder for Observed<'_> {
    async fn build(&self, tx: &Tx<'_>, now: SystemTime) -> Result<Projection, Error> {
        self.entered.cancel();
        self.builder.build(tx, now).await
    }
}

const EXPIRE_SOON: Statement = Statement::asset(
    "UPDATE youtube_collection_projection_generations
    SET valid_until=clock_timestamp()+interval '5 seconds' WHERE status='CURRENT' RETURNING valid_until",
);

const CURRENT_VALID_UNTIL: Statement = Statement::asset(
    "SELECT valid_until FROM youtube_collection_projection_generations WHERE status='CURRENT'",
);

const BACKEND_PID: Statement = Statement::asset("SELECT pg_backend_pid()");

const WAITING_READERS: Statement = Statement::asset(
    "SELECT count(*) FROM pg_stat_activity
    WHERE pid=ANY($1::int[]) AND wait_event_type='Lock' AND cardinality(pg_blocking_pids(pid))>0",
);

const BEGAN_BEFORE_EXPIRY: Statement = Statement::asset(
    "SELECT count(*)=cardinality($1::int[]) AND bool_and(query_start<$2)
    FROM pg_stat_activity WHERE pid=ANY($1::int[])",
);

const EXPIRED: Statement = Statement::asset("SELECT clock_timestamp()>$1");

const CANCEL_BACKEND: Statement = Statement::asset("SELECT pg_cancel_backend($1)");

type ReaderTask = JoinHandle<(Lease, Result<Option<i64>, postgres::Error>)>;

fn start_reader(mut lease: Lease) -> ReaderTask {
    tokio::spawn(async move {
        let sample = read_shared_guard(&mut lease).await;
        (lease, sample)
    })
}

async fn pids(readers: &[Lease; READERS]) -> Vec<i32> {
    let mut pids = Vec::with_capacity(READERS);
    for lease in readers {
        pids.push(
            lease
                .query_one(&BACKEND_PID, &[])
                .await
                .expect("pid")
                .get(0),
        );
    }
    pids
}

async fn wait_readers_blocked(admin: &Lease, pids: &[i32]) {
    let want = i64::try_from(pids.len()).expect("reader count");
    while admin
        .query_one(&WAITING_READERS, &[&pids])
        .await
        .expect("waiting")
        .get::<_, i64>(0)
        != want
    {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn wait_header_expiry(admin: &Lease, pids: &[i32], expires_at: SystemTime) {
    let began: bool = admin
        .query_one(&BEGAN_BEFORE_EXPIRY, &[&pids, &expires_at])
        .await
        .expect("began")
        .get(0);
    assert!(
        began,
        "reader statements must start before the header expires"
    );
    while !admin
        .query_one(&EXPIRED, &[&expires_at])
        .await
        .expect("expired")
        .get::<_, bool>(0)
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn spawn_paused_writer(
    pool: Pool,
    entered: CancellationToken,
) -> JoinHandle<Result<Refreshed, Error>> {
    tokio::spawn(async move {
        let paused = Paused {
            builder: policy(),
            entered,
        };
        let mut refresher = Refresher::new(pool, Duration::from_hours(1)).expect("refresher");
        refresher
            .refresh(&paused, SystemTime::now(), refresh_deadline())
            .await
    })
}

async fn finish_reader(task: ReaderTask) -> (Lease, Result<Option<i64>, postgres::Error>) {
    task.await.expect("reader task")
}

fn canceled(sample: &Result<Option<i64>, postgres::Error>) -> bool {
    matches!(sample, Err(error) if error.code().map(postgres::SqlState::code) == Some("57014"))
}

type Writer = JoinHandle<Result<Refreshed, Error>>;

struct Expired {
    admin: Lease,
    before: SystemTime,
    writer: Writer,
    pids: Vec<i32>,
    tasks: [ReaderTask; READERS],
}

async fn paused_writer(pool: &Pool) -> Writer {
    let entered = CancellationToken::new();
    let mut writer = spawn_paused_writer(pool.clone(), entered.clone());
    tokio::select! {
        () = entered.cancelled() => {}
        result = &mut writer => panic!("real Build did not start: {result:?}"),
    }
    writer
}

async fn block_readers_past_expiry(
    db: &TestDatabase,
    pool: &Pool,
    readers: [Lease; READERS],
) -> Expired {
    let admin = db.pool().acquire().await.expect("admin");
    let before: SystemTime = admin
        .query_one(&EXPIRE_SOON, &[])
        .await
        .expect("expire soon")
        .get(0);
    let writer = paused_writer(pool).await;
    let pids = pids(&readers).await;
    let tasks = readers.map(start_reader);
    wait_readers_blocked(&admin, &pids).await;
    wait_header_expiry(&admin, &pids, before).await;
    Expired {
        admin,
        before,
        writer,
        pids,
        tasks,
    }
}

async fn reject_expired(tasks: [ReaderTask; READERS - 1]) -> Vec<Lease> {
    let mut leases = Vec::with_capacity(READERS);
    for task in tasks {
        let (lease, sample) = finish_reader(task).await;
        let rejected = matches!(sample, Ok(None));
        assert!(
            rejected,
            "an expired CURRENT must be rejected after the shared guard wait: {sample:?}"
        );
        leases.push(lease);
    }
    leases
}

async fn cancel_first_reader_and_writer(expired: Expired) -> (Lease, SystemTime, Vec<Lease>) {
    let Expired {
        admin,
        before,
        writer,
        pids,
        tasks,
    } = expired;
    admin
        .execute(&CANCEL_BACKEND, &[&pids[0]])
        .await
        .expect("cancel reader");
    let [first, rest @ ..] = tasks;
    let (first, sample) = finish_reader(first).await;
    assert!(canceled(&sample), "{sample:?}");
    writer.abort();
    assert!(writer.await.expect_err("aborted writer").is_cancelled());
    let mut leases = reject_expired(rest).await;
    leases.push(first);
    (admin, before, leases)
}

async fn assert_recovered(admin: &Lease, pool: &Pool, before: SystemTime, leases: &mut [Lease]) {
    let after: SystemTime = admin
        .query_one(&CURRENT_VALID_UNTIL, &[])
        .await
        .expect("valid until")
        .get(0);
    assert_eq!(before, after, "the canceled Build updated the header");
    let recovered = Box::pin(refresh(pool, &policy())).await;
    for lease in leases {
        let sample = read_shared_guard(lease).await.expect("recovered guard");
        assert_eq!(sample, Some(recovered.generation));
    }
}

async fn cancel_and_expire(load: GuardLoad) {
    let GuardLoad { db, pool, readers } = load;
    let expired = Box::pin(block_readers_past_expiry(&db, &pool, readers)).await;
    let (admin, before, mut leases) = cancel_first_reader_and_writer(expired).await;
    assert_recovered(&admin, &pool, before, &mut leases).await;
}

#[tokio::test]
async fn collection_real_policy_guard_survives_cancellation_and_expiry() {
    let load = Box::pin(guard_load()).await;
    Box::pin(tokio::time::timeout(
        Duration::from_secs(20),
        cancel_and_expire(load),
    ))
    .await
    .expect("guard cancellation within 20 s");
}

async fn read_when_building(
    building: &CancellationToken,
    lease: &mut Lease,
) -> Result<Option<i64>, postgres::Error> {
    building.cancelled().await;
    read_shared_guard(lease).await
}

async fn contended_round(
    pool: &Pool,
    builder: &PolicyBuilder<Roster>,
    readers: &mut [Lease; READERS],
) {
    let building = CancellationToken::new();
    let observed = Observed {
        builder,
        entered: building.clone(),
    };
    let mut projector = Refresher::new(pool.clone(), Duration::from_hours(1)).expect("refresher");
    let [first, second, third, fourth] = readers;
    let (outcome, samples) = tokio::join!(
        projector.refresh(&observed, SystemTime::now(), deadline()),
        async {
            tokio::join!(
                read_when_building(&building, first),
                read_when_building(&building, second),
                read_when_building(&building, third),
                read_when_building(&building, fourth),
            )
        }
    );
    let outcome = outcome.expect("refresh under contention");
    assert_eq!(outcome.row_count, MAX_TARGET_COUNT);
    for sample in <[_; READERS]>::from(samples) {
        assert_eq!(sample.expect("shared guard"), Some(outcome.generation));
    }
}

async fn shared_guard_rounds(mut load: GuardLoad) {
    let builder = policy();
    for _ in 0..32 {
        Box::pin(contended_round(&load.pool, &builder, &mut load.readers)).await;
    }
}

#[tokio::test]
async fn collection_real_policy_shared_guard_load() {
    let load = Box::pin(guard_load()).await;
    Box::pin(tokio::time::timeout(
        Duration::from_mins(1),
        shared_guard_rounds(load),
    ))
    .await
    .expect("shared guard load within 60 s");
}
