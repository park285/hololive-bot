use std::time::SystemTime;

use hololive_dbtest::TestDatabase;
use hololive_shared::contracts::youtube::{OutboxKind, Short, Video as VideoPayload};
use hololive_shared::postgres::{FromSql, Pool, Querier, Row, Statement, ToSql, Tx};
use hololive_shared::rfc3339::Timestamp;

use super::{CommunityBatch, VideoBatch, WriteError, persist_community_posts, persist_videos};
use crate::youtube::model::{
    CommunityPost, Notification, Payload, Tracking, Video, Watermark, WatermarkType, system_time,
};

mod community;
mod payload;
mod pure;
mod videos;

const ROLE: &str = "hololive_runtime";
const CHANNEL: &str = "channel-1";

const SEED_OUTBOX: Statement = Statement::asset(
    "INSERT INTO youtube_notification_outbox
     (kind, channel_id, content_id, payload, status, attempt_count, next_attempt_at, created_at, sent_at, error)
     VALUES ($1, $2, $3, $4::text::jsonb, $5, $6, $7, $7, $8, $9)
     RETURNING id",
);
const SEED_DELIVERY: Statement = Statement::asset(
    "INSERT INTO youtube_notification_delivery (outbox_id, room_id, status, sent_at)
     VALUES ($1, 'room-1', 'SENT', $2)",
);
const SEED_ALARM_STATE: Statement = Statement::asset(
    "INSERT INTO youtube_community_shorts_alarm_states
     (kind, post_id, content_id, channel_id, actual_published_at, detected_at, delivery_status)
     VALUES ($1, $2, $3, $4, $5, $6, 'DETECTED')",
);
const OUTBOX: Statement = Statement::asset(
    "SELECT id, kind, content_id, status, attempt_count, next_attempt_at, COALESCE(error, ''), payload::text
     FROM youtube_notification_outbox ORDER BY id",
);
const TRACKING: Statement = Statement::asset(
    "SELECT kind, content_id, canonical_content_id, channel_id, actual_published_at, detected_at,
            alarm_sent_at, alarm_latency_millis, alarm_latency_exceeded, delivery_status
     FROM youtube_content_alarm_tracking ORDER BY kind, canonical_content_id",
);
const ALARM_STATES: Statement = Statement::asset(
    "SELECT kind, post_id, content_id, channel_id, actual_published_at, detected_at, alarm_sent_at, delivery_status
     FROM youtube_community_shorts_alarm_states ORDER BY kind, post_id",
);
const SOURCE_POSTS: Statement = Statement::asset(
    "SELECT kind, post_id, channel_id, actual_published_at, detected_at
     FROM youtube_community_shorts_source_posts ORDER BY kind, post_id",
);
const WATERMARK: Statement = Statement::asset(
    "SELECT initialized, last_content_id FROM youtube_content_watermarks
     WHERE channel_id = $1 AND watermark_type = $2",
);
const COUNT_VIDEOS: Statement = Statement::asset("SELECT count(*) FROM youtube_videos");
const COUNT_POSTS: Statement = Statement::asset("SELECT count(*) FROM youtube_community_posts");

#[derive(Debug, PartialEq, Eq)]
struct OutboxRow {
    id: i64,
    kind: String,
    content_id: String,
    status: String,
    attempt_count: i32,
    next_attempt_at: SystemTime,
    error: String,
    payload: String,
}

#[derive(Debug, PartialEq, Eq)]
struct TrackingRow {
    kind: String,
    content_id: String,
    canonical_content_id: String,
    channel_id: String,
    actual_published_at: Option<SystemTime>,
    detected_at: SystemTime,
    alarm_sent_at: Option<SystemTime>,
    latency_millis: Option<i64>,
    latency_exceeded: Option<bool>,
    delivery_status: String,
}

#[derive(Debug, PartialEq, Eq)]
struct AlarmStateRow {
    kind: String,
    post_id: String,
    content_id: String,
    channel_id: String,
    actual_published_at: Option<SystemTime>,
    detected_at: SystemTime,
    alarm_sent_at: Option<SystemTime>,
    delivery_status: String,
}

#[derive(Debug, PartialEq, Eq)]
struct SourcePostRow {
    kind: String,
    post_id: String,
    channel_id: String,
    actual_published_at: Option<SystemTime>,
    detected_at: SystemTime,
}

struct Seed<'a> {
    kind: OutboxKind,
    content_id: &'a str,
    payload: &'a str,
    status: &'a str,
    attempt_count: i32,
    created_at: SystemTime,
    sent_at: Option<SystemTime>,
    error: Option<&'a str>,
}

struct Fixture {
    db: TestDatabase,
    runtime: Pool,
}

async fn finish(tx: Tx<'_>, result: Result<(), WriteError>) -> Result<(), WriteError> {
    if result.is_ok() {
        tx.commit().await.expect("commit");
    } else {
        tx.rollback().await.expect("rollback");
    }
    result
}

impl Fixture {
    async fn new() -> Self {
        let db = TestDatabase::new().await;
        let runtime = db.open_role_pool(ROLE).await;
        Self { db, runtime }
    }

    async fn videos(&self, batch: VideoBatch) -> Result<(), WriteError> {
        let mut lease = self.runtime.acquire().await.expect("lease");
        let tx = lease.transaction().await.expect("begin");
        let result = persist_videos(&tx, batch).await;
        finish(tx, result).await
    }

    async fn community(&self, batch: CommunityBatch) -> Result<(), WriteError> {
        let mut lease = self.runtime.acquire().await.expect("lease");
        let tx = lease.transaction().await.expect("begin");
        let result = persist_community_posts(&tx, batch).await;
        finish(tx, result).await
    }

    async fn rows(&self, statement: &Statement, params: &[&(dyn ToSql + Sync)]) -> Vec<Row> {
        let lease = self.db.pool().acquire().await.expect("lease");
        lease.query(statement, params).await.expect("admin query")
    }

    async fn scalar<T: for<'a> FromSql<'a>>(
        &self,
        statement: &Statement,
        params: &[&(dyn ToSql + Sync)],
    ) -> T {
        self.rows(statement, params).await[0].get(0)
    }

    async fn count(&self, statement: &Statement) -> i64 {
        self.scalar(statement, &[]).await
    }

    async fn seed_outbox(&self, seed: &Seed<'_>) -> i64 {
        self.scalar(
            &SEED_OUTBOX,
            &[
                &seed.kind.label(),
                &CHANNEL,
                &seed.content_id,
                &seed.payload,
                &seed.status,
                &seed.attempt_count,
                &seed.created_at,
                &seed.sent_at,
                &seed.error,
            ],
        )
        .await
    }

    async fn seed_delivery(&self, outbox_id: i64, sent_at: SystemTime) {
        self.rows(&SEED_DELIVERY, &[&outbox_id, &sent_at]).await;
    }

    async fn seed_alarm_state(&self, row: &Tracking, post_id: &str) {
        self.rows(
            &SEED_ALARM_STATE,
            &[
                &row.kind.label(),
                &post_id,
                &row.content_id,
                &row.channel_id,
                &row.actual_published_at,
                &row.detected_at,
            ],
        )
        .await;
    }

    async fn outbox(&self) -> Vec<OutboxRow> {
        let rows = self.rows(&OUTBOX, &[]).await;
        rows.iter()
            .map(|row| OutboxRow {
                id: row.get(0),
                kind: row.get(1),
                content_id: row.get(2),
                status: row.get(3),
                attempt_count: row.get(4),
                next_attempt_at: row.get(5),
                error: row.get(6),
                payload: row.get(7),
            })
            .collect()
    }

    async fn tracking(&self) -> Vec<TrackingRow> {
        let rows = self.rows(&TRACKING, &[]).await;
        rows.iter()
            .map(|row| TrackingRow {
                kind: row.get(0),
                content_id: row.get(1),
                canonical_content_id: row.get(2),
                channel_id: row.get(3),
                actual_published_at: row.get(4),
                detected_at: row.get(5),
                alarm_sent_at: row.get(6),
                latency_millis: row.get(7),
                latency_exceeded: row.get(8),
                delivery_status: row.get(9),
            })
            .collect()
    }

    async fn alarm_states(&self) -> Vec<AlarmStateRow> {
        let rows = self.rows(&ALARM_STATES, &[]).await;
        rows.iter()
            .map(|row| AlarmStateRow {
                kind: row.get(0),
                post_id: row.get(1),
                content_id: row.get(2),
                channel_id: row.get(3),
                actual_published_at: row.get(4),
                detected_at: row.get(5),
                alarm_sent_at: row.get(6),
                delivery_status: row.get(7),
            })
            .collect()
    }

    async fn source_posts(&self) -> Vec<SourcePostRow> {
        let rows = self.rows(&SOURCE_POSTS, &[]).await;
        rows.iter()
            .map(|row| SourcePostRow {
                kind: row.get(0),
                post_id: row.get(1),
                channel_id: row.get(2),
                actual_published_at: row.get(3),
                detected_at: row.get(4),
            })
            .collect()
    }

    async fn watermark(&self, kind: WatermarkType) -> (bool, String) {
        let rows = self.rows(&WATERMARK, &[&CHANNEL, &kind.label()]).await;
        (rows[0].get(0), rows[0].get(1))
    }
}

fn at(text: &str) -> SystemTime {
    system_time(text.parse::<Timestamp>().expect("timestamp"))
}

fn video(video_id: &str, is_short: bool, published_at: Option<SystemTime>) -> Video {
    Video {
        video_id: video_id.to_owned(),
        channel_id: CHANNEL.to_owned(),
        title: format!("title-{video_id}"),
        published_at,
        is_short,
        view_count: 1,
        ..Video::default()
    }
}

fn new_video(video: &Video) -> Notification {
    Notification {
        channel_id: CHANNEL.to_owned(),
        content_id: video.video_id.clone(),
        payload: Payload::NewVideo(VideoPayload {
            fields: video.outbox_fields(),
            ..VideoPayload::default()
        }),
    }
}

fn new_short(video: &Video, content_id: &str) -> Notification {
    Notification {
        channel_id: CHANNEL.to_owned(),
        content_id: content_id.to_owned(),
        payload: Payload::NewShort(Short {
            fields: video.outbox_fields(),
            canonical_post_id: format!("short:{}", video.video_id),
        }),
    }
}

fn post(post_id: &str, published_at: Option<SystemTime>, like_count: i64) -> CommunityPost {
    CommunityPost {
        post_id: post_id.to_owned(),
        channel_id: CHANNEL.to_owned(),
        author_name: "author".to_owned(),
        content_text: "hello".to_owned(),
        published_text: "1 hour ago".to_owned(),
        published_at,
        like_count,
        comment_count: 2,
        ..CommunityPost::default()
    }
}

fn community_post(post: &CommunityPost, content_id: &str) -> Notification {
    let canonical = format!(
        "community:{}",
        post.post_id.trim_start_matches("community:")
    );
    let resource = post.post_id.trim_start_matches("community:");
    Notification {
        channel_id: CHANNEL.to_owned(),
        content_id: content_id.to_owned(),
        payload: Payload::CommunityPost(post.outbox_payload(resource, &canonical)),
    }
}

fn tracked(
    kind: OutboxKind,
    content_id: &str,
    published: Option<SystemTime>,
    detected: SystemTime,
) -> Tracking {
    Tracking {
        kind,
        content_id: content_id.to_owned(),
        channel_id: CHANNEL.to_owned(),
        actual_published_at: published,
        detected_at: detected,
        alarm_sent_at: None,
    }
}

fn watermark(kind: WatermarkType, last: &str) -> Watermark {
    Watermark {
        channel_id: CHANNEL.to_owned(),
        kind,
        initialized: true,
        last_content_id: last.to_owned(),
    }
}
