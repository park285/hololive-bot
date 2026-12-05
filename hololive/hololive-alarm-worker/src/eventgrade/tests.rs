use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use hololive_dbtest::TestDatabase;
use hololive_shared::contracts::alarm::{
    EVENT_GRADE_PATH, EventGradeRequest, EventGradeResponse, EventType, GradeRegion, Window,
};
use hololive_shared::health::Health;
use hololive_shared::httpserver::{Metrics, Router, RuntimeRoutes};
use hololive_shared::postgres::{self, Pool, Querier, Statement};
use hololive_shared::rfc3339::Timestamp;
use hololive_shared::secret::Secret;
use http::request::Builder;
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use time::OffsetDateTime;

use super::{
    REGISTER_DEADLINE, Register, RegisterError, RegisterFuture, Repository, routes, until,
};

const KEY: &str = "test-key";
const VALID: &str = r#"{"region":"jp","score":1,"room_id":"1","user_id":"2"}"#;
const INVALID: &str =
    r#"{"success":false,"error":"invalid_event_grade","message":"invalid event grade request"}"#;
const UNAVAILABLE: &str =
    r#"{"success":false,"error":"event_grade_unavailable","message":"registration unavailable"}"#;
const LOCK_CATALOG: Statement =
    Statement::asset("SELECT 1 FROM event_grade_catalogs WHERE region=$1 FOR UPDATE");

const CATALOG: Statement = Statement::asset(
    "INSERT INTO event_grade_catalogs(region,observed_at) VALUES ($1,$2)
     ON CONFLICT (region) DO UPDATE SET observed_at = EXCLUDED.observed_at",
);
const CHAPTER: Statement = Statement::asset(
    "INSERT INTO event_grade_chapters(region,event_id,chapter_id,event_type,starts_at,ends_at,event_ends_at,reveals_at,observed_at)
     VALUES ($1,$3::text,$3::text || '-chapter','relay',$4::timestamptz - interval '4 hours',$4,
             $4::timestamptz + interval '1 minute',$4::timestamptz + interval '2 minutes',$2)
     ON CONFLICT (region,event_id,chapter_id) DO UPDATE SET observed_at = EXCLUDED.observed_at",
);
const REQUESTS: Statement = Statement::asset(
    "SELECT count(*), coalesce(max(score),0), coalesce(max(event_id),'')
     FROM event_grade_requests WHERE region=$1",
);

enum Outcome {
    Unavailable,
    Failed,
}

struct Fake {
    outcome: Outcome,
    seen: Mutex<Vec<EventGradeRequest>>,
}

impl Fake {
    fn new(outcome: Outcome) -> Arc<Self> {
        Arc::new(Self {
            outcome,
            seen: Mutex::new(Vec::new()),
        })
    }

    fn seen(&self) -> Vec<EventGradeRequest> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Register for Fake {
    fn register(&self, request: EventGradeRequest) -> RegisterFuture<'_> {
        let region = request.region;
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request);
        let result = match self.outcome {
            Outcome::Unavailable => Ok(EventGradeResponse::Unavailable { region }),
            Outcome::Failed => Err(RegisterError::OutOfRange),
        };
        Box::pin(async move { result })
    }
}

struct Stalled;

impl Register for Stalled {
    fn register(&self, _: EventGradeRequest) -> RegisterFuture<'_> {
        Box::pin(async {
            let never = std::future::pending::<Result<EventGradeResponse, postgres::Error>>();
            until(Instant::now() + REGISTER_DEADLINE, never)
                .await
                .map_err(RegisterError::Db)
        })
    }
}

fn router<R: Register + 'static>(key: &str, grades: Arc<R>) -> Router {
    let metrics = Metrics {
        exposition: Arc::new(|| Box::pin(async { Vec::new() })),
        workers: None,
    };
    Router::runtime(
        Arc::new(Health::new("fixture")),
        metrics,
        RuntimeRoutes {
            api_key: Secret::new(key),
            internal: Some(routes(grades)),
            ..RuntimeRoutes::default()
        },
    )
}

fn request(key: &str) -> Builder {
    let request = Request::builder()
        .method(Method::POST)
        .uri(EVENT_GRADE_PATH)
        .header("content-type", "application/json");
    if key.is_empty() {
        request
    } else {
        request.header("x-api-key", key)
    }
}

async fn post(router: &Router, key: &str, body: impl Into<Bytes>) -> (StatusCode, String) {
    let reply = router
        .respond(
            request(key).body(Full::new(body.into())).expect("request"),
            None,
        )
        .await;
    let text = String::from_utf8(reply.body().to_vec()).expect("utf-8 body");
    (reply.status(), text)
}

#[tokio::test]
async fn event_grade_rejects_a_declared_oversized_body_without_reading_it() {
    let grades = Fake::new(Outcome::Unavailable);
    let router = router(KEY, Arc::clone(&grades));
    let pulled = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&pulled);
    let body = Full::new(Bytes::from(vec![b' '; 1 << 20])).inspect_frame(move |frame| {
        counted.fetch_add(frame.data_ref().map_or(0, Bytes::len), Ordering::Relaxed);
    });

    let reply = router
        .respond(request(KEY).body(body).expect("request"), None)
        .await;

    assert_eq!(reply.status(), StatusCode::BAD_REQUEST);
    assert_eq!(reply.body().as_ref(), INVALID.as_bytes());
    assert_eq!(pulled.load(Ordering::Relaxed), 0);
    assert_eq!(grades.seen(), []);
}

#[tokio::test(start_paused = true)]
async fn registration_past_its_deadline_is_reported_unavailable() {
    let router = router(KEY, Arc::new(Stalled));
    let started = tokio::time::Instant::now();

    let reply = post(&router, KEY, VALID).await;

    assert_eq!(
        reply,
        (StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE.to_owned())
    );
    assert!(started.elapsed() >= REGISTER_DEADLINE);
}

#[tokio::test]
async fn event_grade_requires_the_internal_key_before_reading_the_body() {
    let grades = Fake::new(Outcome::Unavailable);
    let keyed = router(KEY, Arc::clone(&grades));
    let unconfigured = router(" ", Arc::clone(&grades));

    let statuses = [
        post(&keyed, "", VALID).await.0,
        post(&keyed, "wrong-key", VALID).await.0,
        post(&unconfigured, KEY, VALID).await.0,
    ];

    assert_eq!(
        statuses,
        [
            StatusCode::UNAUTHORIZED,
            StatusCode::FORBIDDEN,
            StatusCode::SERVICE_UNAVAILABLE
        ]
    );
    assert_eq!(grades.seen(), []);
}

#[tokio::test]
async fn event_grade_rejects_bodies_go_rejects_without_registering() {
    let grades = Fake::new(Outcome::Unavailable);
    let router = router(KEY, Arc::clone(&grades));
    let padded = format!("{}{VALID}", " ".repeat(1025));

    for body in [
        r#"{"region":"global","score":1,"room_id":"1","user_id":"2"}"#.to_owned(),
        r#"{"region":"jp","score":1,"room_id":"1","user_id":"2","chapter":"injected"}"#.to_owned(),
        padded,
    ] {
        assert_eq!(
            post(&router, KEY, body.clone()).await,
            (StatusCode::BAD_REQUEST, INVALID.to_owned()),
            "{body}"
        );
    }
    assert_eq!(grades.seen(), []);
}

#[tokio::test]
async fn event_grade_separates_unavailable_from_registration_failure() {
    let unavailable = Fake::new(Outcome::Unavailable);
    let failed = Fake::new(Outcome::Failed);
    let padded = format!("{VALID:<1024}");

    assert_eq!(
        post(&router(KEY, Arc::clone(&unavailable)), KEY, padded).await,
        (
            StatusCode::OK,
            r#"{"success":true,"data":{"status":"unavailable","region":"jp"}}"#.to_owned()
        )
    );
    assert_eq!(
        post(&router(KEY, Arc::clone(&failed)), KEY, VALID).await,
        (StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE.to_owned())
    );
    let expected = EventGradeRequest::decode(VALID.as_bytes()).expect("valid");
    assert_eq!(unavailable.seen(), std::slice::from_ref(&expected));
    assert_eq!(failed.seen(), [expected]);
}

fn whole_seconds_now() -> SystemTime {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch");
    UNIX_EPOCH + Duration::from_secs(since.as_secs())
}

fn timestamp(at: SystemTime) -> Timestamp {
    Timestamp::new(OffsetDateTime::from(at))
        .expect("timestamp")
        .utc()
}

async fn store_catalog(
    pool: &Pool,
    region: &str,
    observed: SystemTime,
    chapters: &[(&str, SystemTime)],
) {
    let lease = pool.acquire().await.expect("lease");
    lease
        .execute(&CATALOG, &[&region, &observed])
        .await
        .expect("catalog");
    for (event, ends) in chapters {
        lease
            .execute(&CHAPTER, &[&region, &observed, event, ends])
            .await
            .expect("chapter");
    }
}

async fn requests(pool: &Pool, region: &str) -> (i64, i64, String) {
    let row = pool
        .acquire()
        .await
        .expect("lease")
        .query_one(&REQUESTS, &[&region])
        .await
        .expect("requests");
    (row.get(0), row.get(1), row.get(2))
}

fn grade(region: GradeRegion, score: i64) -> EventGradeRequest {
    EventGradeRequest {
        room_id: "12".to_owned(),
        user_id: "34".to_owned(),
        region,
        score,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn registration_pins_only_the_fresh_active_chapter_and_updates_the_score() {
    let db = TestDatabase::new().await;
    let pool = db.open_pool().await;
    let repository = Repository::new(pool.clone());
    let now = whole_seconds_now();
    let active = now + Duration::from_secs(3600);
    let chapters = [("old", now - Duration::from_secs(3600)), ("active", active)];
    let register = |request| repository.register(request);

    store_catalog(&pool, "jp", now - Duration::from_secs(180), &chapters).await;
    let stale = register(grade(GradeRegion::Jp, 1)).await.expect("stale");
    store_catalog(&pool, "jp", now, &chapters).await;
    let registered = register(grade(GradeRegion::Jp, 1)).await.expect("fresh");
    register(grade(GradeRegion::Jp, 91)).await.expect("rescore");
    let other_region = register(grade(GradeRegion::As, 91)).await.expect("as");
    store_catalog(&pool, "jp", now + Duration::from_micros(1), &[]).await;
    let emptied = register(grade(GradeRegion::Jp, 91)).await.expect("emptied");

    let unavailable = |region| EventGradeResponse::Unavailable { region };
    assert_eq!(stale, unavailable(GradeRegion::Jp));
    assert_eq!(
        registered,
        EventGradeResponse::Registered {
            region: GradeRegion::Jp,
            window: Window {
                event_type: EventType::Relay,
                ends_at: timestamp(active),
                reveals_at: timestamp(active + Duration::from_secs(120)),
            },
        }
    );
    assert_eq!(requests(&pool, "jp").await, (1, 91, "active".to_owned()));
    assert_eq!(other_region, unavailable(GradeRegion::As));
    assert_eq!(emptied, unavailable(GradeRegion::Jp));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn registration_blocked_past_its_deadline_answers_unavailable_without_storing() {
    let db = TestDatabase::new().await;
    let pool = db.open_pool().await;
    let now = whole_seconds_now();
    store_catalog(
        &pool,
        "jp",
        now,
        &[("active", now + Duration::from_secs(3600))],
    )
    .await;
    let repository = Repository {
        pool: pool.clone(),
        deadline: Duration::from_millis(300),
    };
    let router = router(KEY, Arc::new(repository));
    let mut holder = pool.acquire().await.expect("lease");
    let lock = holder.transaction().await.expect("transaction");
    lock.execute(&LOCK_CATALOG, &[&"jp"]).await.expect("lock");

    let reply = tokio::time::timeout(Duration::from_secs(5), post(&router, KEY, VALID))
        .await
        .expect("registration bounded by its deadline");
    lock.rollback().await.expect("rollback");

    assert_eq!(
        reply,
        (StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE.to_owned())
    );
    assert_eq!(requests(&pool, "jp").await, (0, 0, String::new()));
}
