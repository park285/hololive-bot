use std::future::{Future, ready};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Pool, Querier, Statement};
use hololive_dbtest::TestDatabase;
use hololive_model::contracts::eventgrade::{BOARD_KIND_SCORE, KIND_CATALOG, KIND_CUTOFF, Score};
use hololive_shared::rfc3339::Timestamp;
use time::{Duration as Span, OffsetDateTime};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::{COLLECTOR_ROLE, GameClient, RunError, Runner, verify_session};
use crate::eventgrade::helper::HelperError;
use crate::eventgrade::wire::{
    BorderQuery, BorderResponse, CatalogResponse, WireBinding, WireBorder, WireChapter, WireRank,
};

const INSTANCE: &str = "collector-c";
const WORKER_CHAPTER: Statement = Statement::asset(
    "WITH catalog AS (
        INSERT INTO public.event_grade_catalogs(region, observed_at) VALUES ('jp', $1) RETURNING region
    )
    INSERT INTO public.event_grade_chapters(region,event_id,chapter_id,event_type,starts_at,ends_at,event_ends_at,reveals_at,observed_at)
    SELECT region,'ev1','ch1','normal',$1::timestamptz - interval '1 hour',$1::timestamptz + interval '1 hour',
           $1::timestamptz + interval '2 hours',$1::timestamptz + interval '2 hours',$1 FROM catalog",
);
const OBSERVATIONS: Statement =
    Statement::asset("SELECT kind FROM public.event_grade_observations ORDER BY region, seq");
const SEED_RETAINED: &str = "
    UPDATE public.event_grade_regions SET published_seq = 3 WHERE region = 'jp';
    UPDATE public.event_grade_consumer_offsets SET applied_seq = 2 WHERE region = 'jp';
    INSERT INTO public.event_grade_observations(region, seq, schema_version, kind, job_key, scheduled_for, owner_instance,
        fence_epoch, started_at, observed_at, published_at, payload)
    SELECT 'jp', seq, 1, 'catalog', 'retained:' || seq, at, 'collector-c:retained', 1, at, at, at, '{}'
    FROM (VALUES (1, now() - interval '31 days'), (2, now() - interval '29 days'), (3, now() - interval '31 days')) AS aged(seq, at)";
const RETAINED: Statement = Statement::asset(
    "SELECT seq FROM public.event_grade_observations WHERE region = 'jp' ORDER BY seq",
);
const HELD_CUTOFFS: Statement = Statement::asset(
    "SELECT count(*) FROM public.event_grade_collection_leases WHERE kind = 'cutoff' AND owner_instance IS NOT NULL",
);
const HELD_CATALOGS: Statement = Statement::asset(
    "SELECT count(*) FROM public.event_grade_collection_leases WHERE kind = 'catalog' AND owner_instance IS NOT NULL",
);
const BLOCK_PUBLISH: Statement =
    Statement::asset("LOCK TABLE public.event_grade_observations IN SHARE MODE");
const SECOND_CHAPTER: Statement = Statement::asset(
    "INSERT INTO public.event_grade_chapters(region,event_id,chapter_id,event_type,starts_at,ends_at,event_ends_at,reveals_at,observed_at)
    SELECT region,event_id,'ch2',event_type,starts_at,ends_at,event_ends_at,reveals_at,observed_at
    FROM public.event_grade_chapters WHERE region = 'jp' AND chapter_id = 'ch1'",
);
const UNDECODABLE_CH2_CLAIM: &str = "
ALTER FUNCTION public.event_grade_claim_cutoffs(text, text, integer, integer) RENAME TO event_grade_claim_cutoffs_decodable;
CREATE FUNCTION public.event_grade_claim_cutoffs(p_region text, p_owner text, p_ttl_ms integer, p_limit integer)
    RETURNS TABLE(job_key text, event_id text, chapter_id text, final_after timestamptz, binding_observed_at timestamptz, fence_epoch bigint, claimed_at timestamptz)
    LANGUAGE sql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
        SELECT c.job_key, c.event_id, c.chapter_id,
               CASE WHEN c.chapter_id = 'ch2' THEN NULL ELSE c.final_after END,
               c.binding_observed_at, c.fence_epoch, c.claimed_at
        FROM public.event_grade_claim_cutoffs_decodable(p_region, p_owner, p_ttl_ms, p_limit) AS c
    $$;
GRANT EXECUTE ON FUNCTION public.event_grade_claim_cutoffs(text, text, integer, integer) TO hololive_collector_c;
";
const HELD_CUTOFF_CHAPTERS: Statement = Statement::asset(
    "SELECT chapter_id::text FROM public.event_grade_collection_leases
    WHERE kind = 'cutoff' AND owner_instance IS NOT NULL ORDER BY chapter_id",
);

struct Fake {
    now: OffsetDateTime,
    conflicts: Vec<String>,
    border_fails: AtomicBool,
    border_hangs: bool,
    border_called: Notify,
    borders: AtomicUsize,
    ack_hangs: bool,
    ack_called: Notify,
    acked: Mutex<Vec<Vec<String>>>,
}

impl Fake {
    fn new(conflicts: &[&str]) -> Self {
        let now = OffsetDateTime::now_utc();
        Self {
            now: now
                .replace_nanosecond(u32::from(now.millisecond()) * 1_000_000)
                .expect("millis"),
            conflicts: conflicts
                .iter()
                .map(|conflict| (*conflict).to_owned())
                .collect(),
            border_fails: AtomicBool::new(false),
            border_hangs: false,
            border_called: Notify::new(),
            borders: AtomicUsize::new(0),
            ack_hangs: false,
            ack_called: Notify::new(),
            acked: Mutex::new(Vec::new()),
        }
    }

    fn at(&self, hours: i64) -> Timestamp {
        Timestamp::new(self.now + Span::hours(hours)).expect("timestamp")
    }

    fn chapters(&self, region: &str) -> Vec<WireChapter> {
        if region != "jp" {
            return Vec::new();
        }
        vec![WireChapter {
            event_id: "ev1".to_owned(),
            chapter_id: "ch1".to_owned(),
            event_type: "normal".to_owned(),
            starts_at: self.at(-1),
            ends_at: self.at(1),
            event_ends_at: self.at(2),
            reveals_at: self.at(2),
        }]
    }
}

impl GameClient for &Fake {
    fn catalog(
        &self,
        region: &str,
    ) -> impl Future<Output = Result<CatalogResponse, HelperError>> + Send {
        let jp = region == "jp";
        ready(Ok(CatalogResponse {
            version: 1,
            region: region.to_owned(),
            chapters: Some(self.chapters(region)),
            bindings: Some(if jp {
                vec![WireBinding {
                    event_id: "ev1".to_owned(),
                    chapter_id: "ch1".to_owned(),
                }]
            } else {
                Vec::new()
            }),
            conflicts: Some(if jp {
                self.conflicts.clone()
            } else {
                Vec::new()
            }),
            quarantine_pending: Some(false),
        }))
    }

    async fn border(&self, query: &BorderQuery) -> Result<BorderResponse, HelperError> {
        self.borders.fetch_add(1, Ordering::SeqCst);
        self.border_called.notify_one();
        if self.border_hangs {
            std::future::pending::<()>().await;
        }
        if self.border_fails.load(Ordering::SeqCst) {
            return Err(HelperError::Unavailable("upstream unavailable".to_owned()));
        }
        let now = Timestamp::new(OffsetDateTime::now_utc()).expect("now");
        Ok(BorderResponse {
            version: 1,
            border: WireBorder {
                region: query.region.clone(),
                event_id: query.event_id.clone(),
                chapter_id: query.chapter_id.clone(),
                board_kind: BOARD_KIND_SCORE.to_owned(),
                started_at: now,
                observed_at: now,
                is_final: Some(false),
                ranks: Some(vec![WireRank {
                    rank: 1,
                    score: Some(Score(1234)),
                }]),
            },
        })
    }

    async fn acknowledge(&self, _: &str, conflicts: &[String]) -> Result<(), HelperError> {
        self.acked.lock().expect("acked").push(conflicts.to_vec());
        self.ack_called.notify_one();
        if self.ack_hangs {
            std::future::pending::<()>().await;
        }
        Ok(())
    }
}

async fn worker_chapter(db: &TestDatabase, now: OffsetDateTime) {
    let at = SystemTime::from(now);
    let lease = db.pool().acquire().await.expect("admin lease");
    lease
        .execute(&WORKER_CHAPTER, &[&at])
        .await
        .expect("worker chapter");
}

async fn observations(db: &TestDatabase) -> Vec<String> {
    let lease = db.pool().acquire().await.expect("admin lease");
    let rows = lease.query(&OBSERVATIONS, &[]).await.expect("observations");
    rows.iter().map(|row| row.get(0)).collect()
}

async fn session(db: &TestDatabase) -> Pool {
    db.open_session_pool(COLLECTOR_ROLE).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn publishes_catalog_then_cutoff_and_acknowledges_after_publish() {
    let db = TestDatabase::new().await;
    let pool = session(&db).await;
    verify_session(&pool).await.expect("collector c session");
    let game = Fake::new(&["gone"]);
    worker_chapter(&db, game.now).await;
    let runner = Runner::new(pool, &game, INSTANCE);
    runner.cycle(&CancellationToken::new()).await;
    assert_eq!(
        observations(&db).await,
        [KIND_CATALOG, KIND_CATALOG, KIND_CUTOFF, KIND_CATALOG]
    );
    assert_eq!(
        *game.acked.lock().expect("acked"),
        [vec!["gone".to_owned()]]
    );
    runner.cycle(&CancellationToken::new()).await;
    assert_eq!(observations(&db).await.len(), 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn publishing_deletes_only_applied_observations_past_the_retention() {
    let db = TestDatabase::new().await;
    let game = Fake::new(&[]);
    let admin = db.pool().acquire().await.expect("admin lease");
    admin
        .batch_execute(SEED_RETAINED)
        .await
        .expect("seed observations");
    let runner = Runner::new(session(&db).await, &game, INSTANCE);
    runner
        .collect_catalog("jp", &CancellationToken::new())
        .await
        .expect("publish");
    let retained: Vec<i64> = admin
        .query(&RETAINED, &[])
        .await
        .expect("retained observations")
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(retained, [2, 3, 4]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn releases_the_cutoff_lease_when_collection_fails() {
    let db = TestDatabase::new().await;
    let game = Fake::new(&[]);
    game.border_fails.store(true, Ordering::SeqCst);
    worker_chapter(&db, game.now).await;
    let runner = Runner::new(session(&db).await, &game, INSTANCE);
    runner.cycle(&CancellationToken::new()).await;
    assert_eq!(observations(&db).await, [KIND_CATALOG; 3]);
    game.border_fails.store(false, Ordering::SeqCst);
    runner
        .collect_cutoffs("jp", &CancellationToken::new())
        .await
        .expect("retry");
    assert_eq!(game.borders.load(Ordering::SeqCst), 2);
    assert_eq!(
        observations(&db).await,
        [KIND_CATALOG, KIND_CATALOG, KIND_CUTOFF, KIND_CATALOG]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undecodable_cutoff_claim_does_not_block_the_other_claims() {
    let db = TestDatabase::new().await;
    let game = Fake::new(&[]);
    worker_chapter(&db, game.now).await;
    let admin = db.pool().acquire().await.expect("admin lease");
    admin
        .execute(&SECOND_CHAPTER, &[])
        .await
        .expect("second chapter");
    admin
        .batch_execute(UNDECODABLE_CH2_CLAIM)
        .await
        .expect("undecodable ch2 claim");
    let runner = Runner::new(session(&db).await, &game, INSTANCE);
    let shutdown = CancellationToken::new();
    runner
        .collect_catalog("jp", &shutdown)
        .await
        .expect("catalog");
    let outcome = runner.collect_cutoffs("jp", &shutdown).await;
    assert!(matches!(outcome, Err(RunError::Claim(_))), "{outcome:?}");
    assert_eq!(game.borders.load(Ordering::SeqCst), 1);
    assert_eq!(observations(&db).await, [KIND_CATALOG, KIND_CUTOFF]);
    let held: Vec<String> = admin
        .query(&HELD_CUTOFF_CHAPTERS, &[])
        .await
        .expect("held")
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(held, ["ch2"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_during_a_helper_call_releases_the_claim() {
    let db = TestDatabase::new().await;
    let mut game = Fake::new(&[]);
    game.border_hangs = true;
    worker_chapter(&db, game.now).await;
    let runner = Runner::new(session(&db).await, &game, INSTANCE);
    let shutdown = CancellationToken::new();
    runner
        .collect_catalog("jp", &shutdown)
        .await
        .expect("catalog");
    let collection = async {
        tokio::join!(runner.collect_cutoffs("jp", &shutdown), async {
            game.border_called.notified().await;
            shutdown.cancel();
        })
        .0
    };
    let outcome = tokio::time::timeout(Duration::from_secs(30), collection)
        .await
        .expect("cancellation ends the collection");
    assert!(matches!(outcome, Err(RunError::Cancelled)), "{outcome:?}");
    let lease = db.pool().acquire().await.expect("admin lease");
    let held: i64 = lease
        .query_one(&HELD_CUTOFFS, &[])
        .await
        .expect("held")
        .get(0);
    assert_eq!(held, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_during_a_blocked_publish_releases_the_claim() {
    let db = TestDatabase::new().await;
    let game = Fake::new(&[]);
    let runner = Runner::new(session(&db).await, &game, INSTANCE);
    let mut holder = db.pool().acquire().await.expect("admin lease");
    let tx = holder.transaction().await.expect("begin");
    tx.execute(&BLOCK_PUBLISH, &[])
        .await
        .expect("block publish");
    let shutdown = CancellationToken::new();
    let trigger = shutdown.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        trigger.cancel();
    });
    let outcome = tokio::time::timeout(
        Duration::from_secs(3),
        runner.collect_catalog("jp", &shutdown),
    )
    .await
    .expect("shutdown ends the blocked publish");
    assert!(matches!(outcome, Err(RunError::Cancelled)), "{outcome:?}");
    tx.rollback().await.expect("rollback");
    let lease = db.pool().acquire().await.expect("admin lease");
    let held: i64 = lease
        .query_one(&HELD_CATALOGS, &[])
        .await
        .expect("held")
        .get(0);
    assert_eq!(held, 0);
    assert_eq!(observations(&db).await, Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_stops_on_shutdown_or_helper_exit_and_checks_the_login() {
    let db = TestDatabase::new().await;
    let other = db.open_session_pool("hololive_collector_d").await;
    assert!(matches!(
        verify_session(&other).await,
        Err(RunError::WrongSession)
    ));
    let game = Fake::new(&[]);
    let runner = Runner::new(session(&db).await, &game, INSTANCE);
    let exited = runner.run(&CancellationToken::new(), ready(())).await;
    assert!(matches!(exited, Err(RunError::HelperExited)));
    let shutdown = CancellationToken::new();
    shutdown.cancel();
    let stopped = runner.run(&shutdown, std::future::pending()).await;
    assert!(stopped.is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_cancels_in_flight_acknowledge() {
    let db = TestDatabase::new().await;
    let mut game = Fake::new(&["conflict-a"]);
    game.ack_hangs = true;
    let runner = Runner::new(session(&db).await, &game, INSTANCE);
    let shutdown = CancellationToken::new();
    let outcome = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(runner.collect_catalog("jp", &shutdown), async {
            game.ack_called.notified().await;
            shutdown.cancel();
        })
        .0
    })
    .await
    .expect("shutdown cancels hanging acknowledge");
    assert!(outcome.is_ok(), "{outcome:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn helper_exit_aborts_an_active_cycle() {
    let db = TestDatabase::new().await;
    let mut game = Fake::new(&[]);
    game.border_hangs = true;
    worker_chapter(&db, game.now).await;
    let runner = Runner::new(session(&db).await, &game, INSTANCE);
    let shutdown = CancellationToken::new();
    let helper_exited = Notify::new();
    let outcome = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(runner.run(&shutdown, helper_exited.notified()), async {
            game.border_called.notified().await;
            helper_exited.notify_one();
        })
        .0
    })
    .await
    .expect("helper exit aborts active cycle");
    assert!(
        matches!(outcome, Err(RunError::HelperExited)),
        "{outcome:?}"
    );
    let lease = db.pool().acquire().await.expect("admin lease");
    let held: i64 = lease
        .query_one(&HELD_CUTOFFS, &[])
        .await
        .expect("held")
        .get(0);
    assert_eq!(held, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_shutdown_during_an_active_cycle_releases_the_claim() {
    let db = TestDatabase::new().await;
    let mut game = Fake::new(&[]);
    game.border_hangs = true;
    worker_chapter(&db, game.now).await;
    let runner = Runner::new(session(&db).await, &game, INSTANCE);
    let shutdown = CancellationToken::new();
    let outcome = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(runner.run(&shutdown, std::future::pending()), async {
            game.border_called.notified().await;
            shutdown.cancel();
        })
        .0
    })
    .await
    .expect("shutdown completes active cycle");
    assert!(outcome.is_ok(), "{outcome:?}");
    let lease = db.pool().acquire().await.expect("admin lease");
    let held: i64 = lease
        .query_one(&HELD_CUTOFFS, &[])
        .await
        .expect("held")
        .get(0);
    assert_eq!(held, 0);
}
