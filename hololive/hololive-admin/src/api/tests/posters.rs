use std::sync::atomic::{AtomicI64, Ordering};

use hololive_api_shared::scheduleposter::{
    COLLECTED_POST_URL, Candidate, CollectedSaveOutcome, CollectedSaveRequest, Image, ImageType,
    Row, RowStatus, Store, ThumbnailCandidate, Week, collected_poster_id,
};
use http::Method;
use serde_json::{Value, json};
use time::macros::datetime;
use time::{Duration, OffsetDateTime};

use hololive_shared::postgres::{Querier, Statement};

use super::harness::{Harness, Setup};

const CHANNEL: &str = "UCROQtXcp2loQEmvpe5rhJzQ";
const EXTRACTED: Statement = Statement::asset(
    "UPDATE schedule_posters SET rows_status = 'succeeded', rows_extracted_at = $1 WHERE id = $2",
);
const SHIFTED: Statement =
    Statement::asset("UPDATE schedule_posters SET rows_day_shift = 1 WHERE id = 101");
const THUMBNAIL: Statement =
    Statement::asset("SELECT id::text FROM schedule_posters WHERE source = 'youtube_thumbnail'");

pub fn candidate(id: i64, posted_at: OffsetDateTime) -> Candidate {
    Candidate {
        id,
        channel_id: CHANNEL.to_owned(),
        x_user_id: "2054825907916054528".to_owned(),
        post_url: hololive_api_shared::scheduleposter::post_url(id, ""),
        image_url: "https://pbs.twimg.com/media/a.jpg?name=orig".to_owned(),
        text_excerpt: "週間スケジュール".to_owned(),
        posted_at,
    }
}

async fn confirmed(store: &Store, id: i64, posted_at: OffsetDateTime, start: OffsetDateTime) {
    store
        .insert_candidates(&[candidate(id, posted_at)], false)
        .await
        .expect("insert");
    let week = Week::new(start.date(), (start + Duration::days(6)).date()).expect("week");
    store.confirm(id, 1, week).await.expect("confirm");
}

pub async fn extracted(harness: &Harness, id: i64, at: OffsetDateTime) {
    let lease = harness.admin.acquire().await.expect("lease");
    lease
        .execute(&EXTRACTED, &[&at, &id])
        .await
        .expect("extract");
}

fn summary(answer: &Value) -> Value {
    json!({
        "today": answer["today"],
        "rowsDayShift": answer["rowsDayShift"],
        "publishStart": answer["publishStart"],
        "publishEnd": answer["publishEnd"],
        "publishedToday": answer["publishedToday"],
        "todayPosterId": answer["todayPosterId"],
    })
}

async fn rows(harness: &Harness, id: i64) -> Value {
    let answer = harness
        .get(&format!("/api/holo/schedule-posters/{id}/rows"))
        .await;
    assert_eq!(answer.status, 200, "{:?}", answer.body);
    summary(&answer.json())
}

static JST_CLOCK: AtomicI64 = AtomicI64::new(0);

fn jst_clock() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(JST_CLOCK.load(Ordering::SeqCst)).expect("clock")
}

#[tokio::test]
async fn rows_judge_today_in_jst() {
    let harness = Harness::with(Setup {
        now: jst_clock,
        ..Setup::default()
    })
    .await;
    let store = Store::new(harness.admin.clone());
    let posted_at = datetime!(2026-11-09 03:00 UTC);
    confirmed(&store, 101, posted_at, datetime!(2026-11-09 00:00 UTC)).await;
    extracted(&harness, 101, posted_at + Duration::hours(1)).await;
    JST_CLOCK.store(
        datetime!(2026-11-15 14:59 UTC).unix_timestamp(),
        Ordering::SeqCst,
    );
    assert_eq!(
        rows(&harness, 101).await,
        json!({"today": "2026-11-15", "rowsDayShift": 0, "publishStart": "2026-11-09", "publishEnd": "2026-11-15", "publishedToday": true, "todayPosterId": "101"})
    );
    JST_CLOCK.store(
        datetime!(2026-11-15 15:00 UTC).unix_timestamp(),
        Ordering::SeqCst,
    );
    assert_eq!(
        rows(&harness, 101).await,
        json!({"today": "2026-11-16", "rowsDayShift": 0, "publishStart": "2026-11-09", "publishEnd": "2026-11-15", "publishedToday": false, "todayPosterId": null})
    );
    let lease = harness.admin.acquire().await.expect("lease");
    lease.execute(&SHIFTED, &[]).await.expect("shift");
    drop(lease);
    assert_eq!(
        rows(&harness, 101).await,
        json!({"today": "2026-11-16", "rowsDayShift": 1, "publishStart": "2026-11-10", "publishEnd": "2026-11-16", "publishedToday": true, "todayPosterId": "101"})
    );
    harness.stop().await;
}

fn sunday() -> OffsetDateTime {
    datetime!(2026-11-15 14:59 UTC)
}

#[tokio::test]
async fn rows_point_at_the_upcoming_week_when_nothing_covers_today() {
    let harness = Harness::with(Setup {
        now: sunday,
        ..Setup::default()
    })
    .await;
    let store = Store::new(harness.admin.clone());
    let posted_at = datetime!(2026-11-09 03:00 UTC);
    let week_start = datetime!(2026-11-09 00:00 UTC);
    confirmed(&store, 101, posted_at, week_start).await;
    confirmed(
        &store,
        102,
        posted_at + Duration::days(6),
        week_start + Duration::days(7),
    )
    .await;
    extracted(&harness, 102, posted_at + Duration::hours(1)).await;
    assert_eq!(
        rows(&harness, 102).await,
        json!({"today": "2026-11-15", "rowsDayShift": 0, "publishStart": "2026-11-16", "publishEnd": "2026-11-22", "publishedToday": true, "todayPosterId": "102"})
    );
    assert_eq!(
        rows(&harness, 101).await,
        json!({"today": "2026-11-15", "rowsDayShift": 0, "publishStart": "2026-11-09", "publishEnd": "2026-11-15", "publishedToday": false, "todayPosterId": "102"})
    );
    harness.stop().await;
}

async fn seed_images(harness: &Harness) -> String {
    let store = Store::new(harness.admin.clone());
    store
        .insert_candidates(&[candidate(101, OffsetDateTime::now_utc())], false)
        .await
        .expect("insert");
    store
        .insert_thumbnail_candidates(
            &[ThumbnailCandidate {
                channel_id: "UC8eitCE9Z6EwUCs-VUi1blg".to_owned(),
                video_id: "4uuYjSf0rpU".to_owned(),
                image: Image {
                    mime: ImageType::Png,
                    data: b"\x89PNG stored".to_vec(),
                },
                posted_at: OffsetDateTime::now_utc(),
            }],
            false,
        )
        .await
        .expect("thumbnail");
    let lease = harness.admin.acquire().await.expect("lease");
    let row = lease
        .query_one(&THUMBNAIL, &[])
        .await
        .expect("thumbnail id");
    let thumbnail: String = row.get(0);
    drop(lease);
    thumbnail
}

#[tokio::test]
async fn image_serves_the_stored_bytes_and_type() {
    let harness = Harness::new().await;
    let thumbnail = seed_images(&harness).await;
    let stored = harness
        .get(&format!("/api/holo/schedule-posters/{thumbnail}/image"))
        .await;
    assert_eq!(stored.status, 200);
    assert_eq!(stored.header("content-type"), "image/png");
    assert_eq!(stored.body.as_ref(), b"\x89PNG stored");
    let unstored = harness.get("/api/holo/schedule-posters/101/image").await;
    assert_eq!(
        (unstored.status, unstored.json()),
        (404, json!({"error": "schedule poster image not stored"}))
    );
    let missing = harness.get("/api/holo/schedule-posters/1/image").await;
    assert_eq!(
        (missing.status, missing.json()),
        (404, json!({"error": "schedule poster not found"}))
    );
    assert_eq!(
        harness
            .get("/api/holo/schedule-posters/01/image")
            .await
            .status,
        400
    );
    harness.stop().await;
}

async fn seed_collected_poster(harness: &Harness) -> (i64, Week) {
    let week = Week::new(
        datetime!(2099-11-09 00:00 UTC).date(),
        datetime!(2099-11-15 00:00 UTC).date(),
    )
    .expect("week");
    let id = collected_poster_id(CHANNEL, week);
    let mut row = Row::new(week.start(), RowStatus::Planned, "雑談");
    "21:00".clone_into(&mut row.start);
    "JST".clone_into(&mut row.tz);
    "수집 잡담".clone_into(&mut row.title_ko);
    let store = Store::new(harness.admin.clone());
    let outcome = store
        .save_collected_poster(&CollectedSaveRequest {
            poster_id: id,
            channel_id: CHANNEL,
            week,
            expected: None,
            rows: &[row],
        })
        .await
        .expect("save collected");
    assert_eq!(outcome, CollectedSaveOutcome::Saved);
    (id, week)
}

async fn post_json(harness: &Harness, path: &str, body: &Value) -> u16 {
    let encoded = body.to_string();
    harness
        .send(Method::POST, path, Some(&encoded))
        .await
        .status
}

#[tokio::test]
async fn admin_http_endpoints_serve_and_guard_collected_posters() {
    let harness = Harness::new().await;
    let (id, _) = seed_collected_poster(&harness).await;
    let base = format!("/api/holo/schedule-posters/{id}");

    let poster = harness.get(&base).await;
    assert_eq!(poster.status, 200);
    assert_eq!(poster.json()["postUrl"], COLLECTED_POST_URL);
    assert_eq!(poster.json()["imageUrl"], "");
    assert_eq!(harness.get(&format!("{base}/image")).await.status, 404);

    let fetched = harness.get(&format!("{base}/rows")).await;
    assert_eq!(fetched.status, 200);
    let seen = fetched.json()["updatedAt"]
        .as_str()
        .expect("updatedAt")
        .to_owned();
    let polish_body = json!({
        "ordinal": 1,
        "expectedUpdatedAt": seen,
        "titleKo": "관리자 수정 수집 잡담",
        "withKo": [],
        "placeKo": "",
        "tagsKo": [],
        "noteKo": ""
    });
    assert_eq!(
        post_json(&harness, &format!("{base}/rows/polish"), &polish_body).await,
        200
    );

    let week_body =
        json!({"expectedRevision": "1", "weekStart": "2099-11-16", "weekEnd": "2099-11-22"});
    assert_eq!(
        post_json(&harness, &format!("{base}/week"), &week_body).await,
        409
    );

    let rev = json!({"expectedRevision": "1"});
    assert_eq!(
        post_json(&harness, &format!("{base}/rows"), &rev).await,
        200
    );
    assert_eq!(
        post_json(&harness, &format!("{base}/reject"), &rev).await,
        200
    );
    harness.stop().await;
}
