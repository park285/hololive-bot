use std::assert_matches;
use std::future::{self, Future};
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;

use bytes::Bytes;
use hololive_db::postgres::{self, Pool, Querier, Statement};
use hololive_dbtest::TestDatabase;
use hololive_store::member::Member;
use time::Duration;

use super::{ErrorLog, FakeReply, cmd, error_event, reported_key, test_formatter, test_now};
use crate::broadcasttype::Type;
use crate::command::BroadcastHistory;
use crate::handlers::broadcast_history::{to_formatter_entries, verified_ended_at};
use crate::handlers::fixture::FakeLookup;
use crate::handlers::{
    BroadcastHistoryHandler, BroadcastHistoryQuery, BroadcastHistoryResult, BroadcastHistoryStore,
    BroadcastHistoryStoreError, BroadcastThumbnailHandler, DispatchContext, EndedBroadcast,
    PgBroadcastHistoryStore, ThumbnailDownloader,
};
use crate::matcher::Group;
use crate::messaging::ErrorKey;
use crate::thumbnails::{Thumbnail, ThumbnailError};

#[derive(Clone, Default)]
struct FakeHistoryState {
    queries: Vec<BroadcastHistoryQuery>,
    result: BroadcastHistoryResult,
    single: Option<EndedBroadcast>,
    fail: bool,
}

#[derive(Clone, Default)]
struct FakeHistoryStore {
    state: Arc<Mutex<FakeHistoryState>>,
}

impl BroadcastHistoryStore for FakeHistoryStore {
    fn list_ended_broadcasts(
        &self,
        query: &BroadcastHistoryQuery,
    ) -> impl Future<Output = Result<BroadcastHistoryResult, BroadcastHistoryStoreError>> + Send
    {
        let mut guard = self.state.lock().expect("history");
        guard.queries.push(query.clone());
        let out = if guard.fail {
            Err(BroadcastHistoryStoreError::Query(
                postgres::Error::DeadlineExceeded,
            ))
        } else {
            Ok(guard.result.clone())
        };
        future::ready(out)
    }

    fn get_ended_broadcast(
        &self,
        _video_id: &str,
    ) -> impl Future<Output = Result<Option<EndedBroadcast>, BroadcastHistoryStoreError>> + Send
    {
        let guard = self.state.lock().expect("history");
        let out = if guard.fail {
            Err(BroadcastHistoryStoreError::Query(
                postgres::Error::DeadlineExceeded,
            ))
        } else {
            Ok(guard.state_single())
        };
        future::ready(out)
    }
}

impl FakeHistoryState {
    fn state_single(&self) -> Option<EndedBroadcast> {
        self.single.clone()
    }
}

#[derive(Clone, Default)]
struct FakeThumbDownloader {
    fail: Option<bool>,
}

impl ThumbnailDownloader for FakeThumbDownloader {
    fn download(
        &self,
        _video_id: &str,
        _thumbnail_url: &str,
    ) -> impl Future<Output = Result<Thumbnail, ThumbnailError>> + Send {
        let out = match self.fail {
            Some(true) => Err(ThumbnailError::InvalidVideoId("bad".to_owned())),
            Some(false) => Err(ThumbnailError::NotFound),
            None => Ok(Thumbnail {
                data: Bytes::from_static(b"jpeg-bytes"),
                content_type: "image/jpeg",
            }),
        };
        future::ready(out)
    }
}

fn sample_broadcast(video_id: &str) -> EndedBroadcast {
    let now = test_now();
    EndedBroadcast {
        video_id: video_id.to_owned(),
        channel_id: "UC1".to_owned(),
        member_name: "페코라".to_owned(),
        title: "【Forza】test".to_owned(),
        topic_id: "Forza".to_owned(),
        thumbnail_url: "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg".to_owned(),
        broadcast_type: Type::Game,
        scheduled_start_time: Some(now - Duration::hours(3)),
        started_at: Some(now - Duration::hours(2)),
        ended_at: Some(now - Duration::minutes(30)),
        last_seen_at: now - Duration::minutes(30),
        lifecycle_origin: "observed".to_owned(),
        last_live_positive_at: Some(now - Duration::minutes(31)),
        times_source: "observed".to_owned(),
        finalization_outcome: None,
        finalization_reason: None,
    }
}

fn last_week() -> BroadcastHistoryQuery {
    BroadcastHistoryQuery {
        channel_ids: Vec::new(),
        broadcast_type: None,
        topic_id: String::new(),
        since: test_now() - Duration::days(7),
        limit: 10,
    }
}

async fn seed_pg_sessions(pool: &Pool) {
    let lease = pool.acquire().await.expect("lease");
    let now = test_now();
    for (id, channel, offset_h, title, topic) in [
        ("vid00000003", "UC-hist-1", -1, "Third", "minecraft"),
        ("vid00000002", "UC-hist-1", -2, "Second", "talk"),
        ("vid00000001", "UC-hist-2", -3, "First", "singing"),
    ] {
        let ended = now + Duration::hours(offset_h);
        let stmt = Statement::asset(
            "INSERT INTO youtube_live_sessions(video_id, channel_id, status, title, topic_id, ended_at, last_seen_at, lifecycle_origin) VALUES ($1, $2, 'ENDED', $3, $4, $5, $5, 'observed')",
        );
        lease
            .execute(&stmt, &[&id, &channel, &title, &topic, &ended])
            .await
            .expect("insert session");
    }
}

#[tokio::test]
async fn pg_broadcast_history_store_pages_filters_and_gets_single() {
    let db = TestDatabase::new().await;
    let pool = db.open_role_pool("hololive_runtime").await;
    seed_pg_sessions(&pool).await;
    let store = PgBroadcastHistoryStore::new(pool.clone());

    let all = store
        .list_ended_broadcasts(&last_week())
        .await
        .expect("list all");
    let ids: Vec<&str> = all.entries.iter().map(|e| e.video_id.as_str()).collect();
    assert_eq!(ids, vec!["vid00000003", "vid00000002", "vid00000001"]);

    let filtered = store
        .list_ended_broadcasts(&BroadcastHistoryQuery {
            channel_ids: vec!["UC-hist-1".to_owned()],
            topic_id: "minecraft".to_owned(),
            ..last_week()
        })
        .await
        .expect("list filtered");
    assert_eq!(filtered.entries.len(), 1);
    assert_eq!(filtered.entries[0].broadcast_type, Type::Game);

    let single = store
        .get_ended_broadcast("vid00000002")
        .await
        .expect("get single")
        .expect("found");
    assert_eq!(single.title, "Second");
    assert!(
        store
            .get_ended_broadcast("missing")
            .await
            .expect("none")
            .is_none()
    );

    let zero_budget = PgBroadcastHistoryStore::with_budget(pool, StdDuration::ZERO);
    let timed_out = zero_budget.list_ended_broadcasts(&last_week()).await;
    assert_matches!(
        timed_out,
        Err(BroadcastHistoryStoreError::Query(_)),
        "a timeout before the first page is an error, not an empty history: {timed_out:?}",
    );
}

async fn seed_paging_and_fallback_rows(pool: &Pool) {
    let lease = pool.acquire().await.expect("lease");
    let now = test_now();
    for i in 0..105i64 {
        let ended = now - Duration::minutes(i + 1);
        let id = format!("page{i:07}");
        let topic = if i == 102 { "minecraft" } else { "talk" };
        let stmt = Statement::asset(
            "INSERT INTO youtube_live_sessions(video_id, channel_id, status, title, topic_id, ended_at, last_seen_at, lifecycle_origin) VALUES ($1, 'UC-page', 'ENDED', 't', $2, $3, $3, 'observed')",
        );
        lease
            .execute(&stmt, &[&id, &topic, &ended])
            .await
            .expect("insert page row");
    }
    let fb_stmt = Statement::asset(
        "INSERT INTO youtube_live_sessions(video_id, channel_id, status, title, topic_id, ended_at, last_seen_at, lifecycle_origin) VALUES ('vidfallback', 'UC-fb', 'ENDED', 'fb', '', $1, $1, 'observed')",
    );
    lease.execute(&fb_stmt, &[&now]).await.expect("insert fb");
    let payload = r#"{"notification":{"stream":{"topic_id":"Singing","thumbnail":"https://i.ytimg.com/vi/vidfallback/hqdefault.jpg"}}}"#;
    let ev_stmt = Statement::asset(
        "INSERT INTO alarm_dispatch_events(event_key, payload_hash, alarm_type, channel_id, stream_id, payload) VALUES ('k1', repeat('a', 64), 'LIVE', 'UC-fb', 'vidfallback', $1::text::jsonb)",
    );
    lease
        .execute(&ev_stmt, &[&payload])
        .await
        .expect("insert ev");
}

#[tokio::test]
async fn pg_broadcast_history_store_multi_channel_paging_and_dispatch_fallback() {
    let db = TestDatabase::new().await;
    let pool = db.open_role_pool("hololive_runtime").await;
    seed_paging_and_fallback_rows(&pool).await;
    let store = PgBroadcastHistoryStore::new(pool);

    let paged = store
        .list_ended_broadcasts(&BroadcastHistoryQuery {
            channel_ids: vec!["UC-page".to_owned(), "UC-other".to_owned()],
            topic_id: "minecraft".to_owned(),
            limit: 5,
            ..last_week()
        })
        .await
        .expect("multi-page query");
    assert_eq!(paged.entries.len(), 1);
    assert_eq!(paged.entries[0].video_id, "page0000102");

    let fb = store
        .get_ended_broadcast("vidfallback")
        .await
        .expect("fb get")
        .expect("fb found");
    assert_eq!(fb.topic_id, "Singing");
    assert!(fb.thumbnail_url.contains("vidfallback"));
}

#[tokio::test]
async fn broadcast_history_handler_validates_type_and_formats_entries() {
    let formatter = test_formatter().await;
    let store = FakeHistoryStore::default();
    store.state.lock().expect("state").result = BroadcastHistoryResult {
        entries: vec![sample_broadcast("dQw4w9WgXcQ")],
        truncated: false,
    };
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-bh-1");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let handler = BroadcastHistoryHandler::new(store, FakeLookup::new(vec![Member::default()]));
    handler
        .execute(
            &ctx,
            &BroadcastHistory {
                broadcast_type: "게임".to_owned(),
                days: 7,
                limit: 5,
                ..BroadcastHistory::default()
            },
        )
        .await
        .expect("history");
    handler
        .execute(
            &ctx,
            &BroadcastHistory {
                broadcast_type: "없는타입".to_owned(),
                ..BroadcastHistory::default()
            },
        )
        .await
        .expect("bad type");

    assert!(reply.messages()[0].contains("Forza"));
    assert_eq!(
        reply.messages()[1],
        formatter.resolve_error(ErrorKey::BroadcastTypeUnknown)
    );
}

#[tokio::test]
async fn broadcast_history_query_failure_replies_once_and_logs_the_cause() {
    let formatter = test_formatter().await;
    let store = FakeHistoryStore::default();
    store.state.lock().expect("state").fail = true;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-bh-fail");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let log = ErrorLog::default();
    let _logging = tracing::subscriber::set_default(log.clone());

    let failed = BroadcastHistoryHandler::new(store, FakeLookup::new(vec![]))
        .execute(&ctx, &BroadcastHistory::default())
        .await;

    assert_eq!(reported_key(failed), ErrorKey::BroadcastHistoryQueryFailed);
    assert_eq!(
        reply.messages(),
        [formatter.resolve_error(ErrorKey::BroadcastHistoryQueryFailed)]
    );
    assert_eq!(
        log.events(),
        [error_event(
            "broadcast history query failed",
            "query broadcast history: postgres: operation deadline exceeded",
        )]
    );
}

#[tokio::test]
async fn broadcast_thumbnail_handler_handles_usage_and_success() {
    let formatter = test_formatter().await;
    let store = FakeHistoryStore::default();
    store.state.lock().expect("state").single = Some(sample_broadcast("dQw4w9WgXcQ"));
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-bh-2");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };

    let thumb = BroadcastThumbnailHandler::new(store, FakeThumbDownloader::default());
    thumb.execute(&ctx, "").await.expect("empty id");
    thumb.execute(&ctx, "dQw4w9WgXcQ").await.expect("valid id");

    assert_eq!(
        reply.messages()[0],
        formatter.resolve_error(ErrorKey::BroadcastThumbnailUsage)
    );
    assert_eq!(reply.images().len(), 1);
    assert_eq!(
        reply.images()[0].content_type.as_deref(),
        Some("image/jpeg")
    );
}

#[test]
fn verified_ended_at_enforces_uncertainty_and_legacy_origin() {
    let mut entry = sample_broadcast("dQw4w9WgXcQ");
    assert!(verified_ended_at(&entry).is_some());

    entry.last_live_positive_at = entry.ended_at.map(|at| at - Duration::minutes(6));
    assert!(verified_ended_at(&entry).is_none());

    entry.last_live_positive_at = entry.ended_at;
    entry.lifecycle_origin = "legacy_unknown".to_owned();
    assert!(verified_ended_at(&entry).is_none());
}

#[tokio::test]
async fn broadcast_thumbnail_handler_matches_go_error_paths() {
    let formatter = test_formatter().await;
    let store = FakeHistoryStore::default();
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-bh-err");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };

    BroadcastThumbnailHandler::new(store.clone(), FakeThumbDownloader::default())
        .execute(&ctx, "invalid-nonempty")
        .await
        .expect("not found");
    store.state.lock().expect("state").single = Some(sample_broadcast("dQw4w9WgXcQ"));
    let undownloaded =
        BroadcastThumbnailHandler::new(store.clone(), FakeThumbDownloader { fail: Some(true) })
            .execute(&ctx, "dQw4w9WgXcQ")
            .await;
    store.state.lock().expect("state").fail = true;
    let unread = BroadcastThumbnailHandler::new(store, FakeThumbDownloader::default())
        .execute(&ctx, "dQw4w9WgXcQ")
        .await;

    assert_eq!(
        [undownloaded, unread].map(reported_key),
        [
            ErrorKey::BroadcastThumbnailDownloadFailed,
            ErrorKey::BroadcastHistoryQueryFailed,
        ]
    );
    assert_eq!(
        reply.messages(),
        vec![
            formatter.resolve_error(ErrorKey::BroadcastThumbnailNotFound),
            formatter.resolve_error(ErrorKey::BroadcastThumbnailDownloadFailed),
            formatter.resolve_error(ErrorKey::BroadcastHistoryQueryFailed),
        ]
    );
}

fn history_group_lookup() -> FakeLookup {
    let m1 = Member {
        id: 1,
        channel_id: "UC1".to_owned(),
        name: "Pekora".to_owned(),
        short_korean_name: "페코라".to_owned(),
        ..Member::default()
    };
    let grad = Member {
        id: 2,
        channel_id: "UC2".to_owned(),
        name: "Coco".to_owned(),
        name_ko: "코코".to_owned(),
        is_graduated: true,
        ..Member::default()
    };
    FakeLookup::new(vec![m1.clone(), grad]).with_group(
        "3기생",
        Group {
            name: "3기생".to_owned(),
            members: vec![m1],
        },
    )
}

#[tokio::test]
async fn broadcast_history_handler_covers_group_graduated_and_archive_unavailable() {
    let formatter = test_formatter().await;
    let mut unavail = sample_broadcast("unavail1234");
    unavail.started_at = None;
    unavail.times_source = "observed".to_owned();
    unavail.finalization_outcome = Some("exhausted".to_owned());
    unavail.finalization_reason = Some("identity_missing".to_owned());
    assert_eq!(to_formatter_entries(&[unavail])[0].time_label, "기록");

    let reply = FakeReply::plain();
    let command_ctx = cmd("room-bh-3");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let handler = BroadcastHistoryHandler::new(FakeHistoryStore::default(), history_group_lookup());
    handler
        .execute(
            &ctx,
            &BroadcastHistory {
                member: "3기생".to_owned(),
                ..BroadcastHistory::default()
            },
        )
        .await
        .expect("group empty");
    handler
        .execute(
            &ctx,
            &BroadcastHistory {
                member: "코코".to_owned(),
                ..BroadcastHistory::default()
            },
        )
        .await
        .expect("graduated");

    assert!(reply.messages()[0].contains("멤버: 3기생"));
    assert_eq!(
        reply.messages()[1],
        formatter.resolve_error(ErrorKey::GraduatedMemberBlocked)
    );
}

#[derive(Clone, Copy)]
struct DecisionSeed {
    stored_title: &'static str,
    outcome: &'static str,
    broadcast_type: Option<&'static str>,
    confidence: Option<f64>,
}

const fn decided_seed(title: &'static str, confidence: f64) -> DecisionSeed {
    DecisionSeed {
        stored_title: title,
        outcome: "decided",
        broadcast_type: Some("membership"),
        confidence: Some(confidence),
    }
}

async fn seed_decision_boundary_sessions(pool: &Pool) {
    let lease = pool.acquire().await.expect("lease");
    let now = test_now();
    let cases = [
        (
            "dec00000299",
            "Plain 0.299",
            Some(decided_seed("Plain 0.299", 0.299)),
        ),
        (
            "dec00000300",
            "Plain 0.300",
            Some(decided_seed("Plain 0.300", 0.300)),
        ),
        (
            "dec00000301",
            "Plain 0.301",
            Some(decided_seed("Plain 0.301", 0.301)),
        ),
        (
            "dec00000400",
            "Plain 0.400",
            Some(decided_seed("Plain 0.400", 0.400)),
        ),
        (
            "dec00000500",
            "Plain 0.500",
            Some(decided_seed("Plain 0.500", 0.500)),
        ),
        ("dec0000none", "Plain Missing", None),
        (
            "dec0000blkd",
            "Plain Blocked",
            Some(DecisionSeed {
                stored_title: "Plain Blocked",
                outcome: "blocked",
                broadcast_type: None,
                confidence: None,
            }),
        ),
        (
            "dec0000titl",
            "Plain Current",
            Some(decided_seed("Plain Stale", 0.95)),
        ),
    ];
    for (idx, (id, title, decision)) in cases.into_iter().enumerate() {
        let ended = now - Duration::minutes(i64::try_from(idx + 1).expect("idx"));
        let session_stmt = Statement::asset(
            "INSERT INTO youtube_live_sessions(video_id, channel_id, status, title, topic_id, ended_at, last_seen_at, lifecycle_origin) VALUES ($1, 'UC-dec', 'ENDED', $2, '', $3, $3, 'observed')",
        );
        lease
            .execute(&session_stmt, &[&id, &title, &ended])
            .await
            .expect("insert session");
        if let Some(spec) = decision {
            let decision_stmt = Statement::asset(
                "INSERT INTO youtube_broadcast_type_decisions(video_id, title, outcome, broadcast_type, confidence, model) VALUES ($1, $2, $3, $4, $5, 'gemini-decision-2')",
            );
            lease
                .execute(
                    &decision_stmt,
                    &[
                        &id,
                        &spec.stored_title,
                        &spec.outcome,
                        &spec.broadcast_type,
                        &spec.confidence,
                    ],
                )
                .await
                .expect("insert decision");
        }
    }
}

#[tokio::test]
async fn pg_broadcast_history_store_enforces_shared_decision_confidence_and_title_match() {
    let db = TestDatabase::new().await;
    let pool = db.open_role_pool("hololive_runtime").await;
    seed_decision_boundary_sessions(&pool).await;

    let default_store = PgBroadcastHistoryStore::new(pool.clone());
    for (id, expected) in [
        ("dec00000299", Type::Unknown),
        ("dec00000300", Type::Membership),
        ("dec00000301", Type::Membership),
        ("dec00000400", Type::Membership),
        ("dec00000500", Type::Membership),
        ("dec0000none", Type::Unknown),
        ("dec0000blkd", Type::Unknown),
        ("dec0000titl", Type::Unknown),
    ] {
        let got = default_store
            .get_ended_broadcast(id)
            .await
            .expect("query")
            .expect("row");
        assert_eq!(got.broadcast_type, expected, "default {id}");
    }

    let stricter_store = PgBroadcastHistoryStore::new(pool).with_min_decision_confidence(0.5);
    for (id, expected) in [
        ("dec00000400", Type::Unknown),
        ("dec00000500", Type::Membership),
    ] {
        let got = stricter_store
            .get_ended_broadcast(id)
            .await
            .expect("query")
            .expect("row");
        assert_eq!(got.broadcast_type, expected, "stricter {id}");
    }
}
