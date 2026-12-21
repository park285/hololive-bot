use bytes::Bytes;
use hololive_api_shared::scheduleposter::{Image, ImageType, Store, ThumbnailCandidate};
use hololive_db::postgres::{Querier, Statement};
use http::{Method, Request};
use http_body_util::Full;
use iris_client::RoomSummary;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::macros::datetime;

use super::super::rooms::Joined;
use super::harness::{Answer, Harness, KEY, Setup};
use super::openapi::{self, Row, exchange, get, rows, run};
use super::posters::candidate;

const ROOMS: &str = "/api/holo/rooms";
const JOINED: &str = "/api/holo/rooms/joined";
const ACL: &str = "/api/holo/rooms/acl";
const PAUSES: &str = "/api/holo/rooms/delivery-pauses";
const PAUSE: &str = "/api/holo/rooms/delivery-pauses/{roomId}";
const POSTERS: &str = "/api/holo/schedule-posters";
const POSTER: &str = "/api/holo/schedule-posters/{id}";
const SUMMARY: &str = "/api/holo/schedule-posters/summary";
const IMAGE: &str = "/api/holo/schedule-posters/{id}/image";
const ROWS: &str = "/api/holo/schedule-posters/{id}/rows";
const CONFIRM: &str = "/api/holo/schedule-posters/{id}/confirm";
const WEEK: &str = "/api/holo/schedule-posters/{id}/week";
const REJECT: &str = "/api/holo/schedule-posters/{id}/reject";
const COLLECT: &str = "/api/holo/schedule-posters/collect";
const UPLOADS: &str = "/api/holo/schedule-posters/uploads";
const CHANNEL: &str = "UCROQtXcp2loQEmvpe5rhJzQ";
const MELA: &str = "UC8eitCE9Z6EwUCs-VUi1blg";
const POST_URL: &str = "https://www.youtube.com/live/2e5j7Ni80As?t=8410";
const INVALID_STATE: &str =
    r#"{"error":"schedule poster state does not allow this change","code":"invalid_state"}"#;
const INVALID_WEEK: &str =
    r#"{"error":"week must span at most 7 days within 7 days of the post","code":"invalid_week"}"#;

const PAUSED: Statement = Statement::asset(
    "INSERT INTO kakao_room_delivery_pauses (room_id, reason, paused_at) VALUES ('-3013', 'room_not_joined', now())",
);
const COMMUNITY: Statement = Statement::asset(
    "INSERT INTO schedule_posters (id, source, channel_id, x_user_id, post_url, image_url, posted_at, text_excerpt) VALUES (7, 'youtube_community', $1, '', 'https://www.youtube.com/post/UgkxSchedule', 'https://yt3.ggpht.com/poster=s0', now(), 'スケジュール')",
);
const THUMBNAIL: Statement =
    Statement::asset("SELECT id::text FROM schedule_posters WHERE source = 'youtube_thumbnail'");

const ROOM_STEPS: &[Row] = &[
    ("GET", ROOMS, ROOMS, "", 200, ""),
    (
        "POST",
        ROOMS,
        ROOMS,
        r#"{"room":"3010","mode":"whitelist"}"#,
        200,
        "",
    ),
    (
        "POST",
        ROOMS,
        ROOMS,
        r#"{"room":"3010","mode":"whitelist"}"#,
        200,
        "",
    ),
    (
        "POST",
        ROOMS,
        ROOMS,
        r#"{"room":"3011","mode":"blacklist"}"#,
        409,
        "",
    ),
    (
        "POST",
        ROOMS,
        ROOMS,
        r#"{"room":"room name","mode":"whitelist"}"#,
        400,
        "",
    ),
    ("POST", ROOMS, ROOMS, r#"{"room":"3012"}"#, 400, ""),
    (
        "POST",
        ROOMS,
        ROOMS,
        r#"{"room":"3012","mode":"graylist"}"#,
        400,
        "",
    ),
    (
        "POST",
        ROOMS,
        ROOMS,
        r#"{"room":"3012","mode":"whitelist","note":"ignored"}"#,
        200,
        "",
    ),
    ("GET", ROOMS, ROOMS, "", 200, ""),
    (
        "DELETE",
        ROOMS,
        ROOMS,
        r#"{"room":"3010","mode":"whitelist"}"#,
        200,
        "",
    ),
    (
        "DELETE",
        ROOMS,
        ROOMS,
        r#"{"room":"3010","mode":"whitelist"}"#,
        200,
        "",
    ),
    (
        "DELETE",
        ROOMS,
        ROOMS,
        r#"{"room":"","mode":"whitelist"}"#,
        400,
        "",
    ),
    ("GET", JOINED, JOINED, "", 503, ""),
    (
        "POST",
        ACL,
        ACL,
        r#"{"enabled":true,"mode":"blacklist"}"#,
        200,
        "",
    ),
    ("POST", ACL, ACL, r#"{"mode":"graylist"}"#, 400, ""),
    ("POST", ACL, ACL, r#"{"enabled":"yes"}"#, 400, ""),
];

const PAUSE_STEPS: &[Row] = &[
    (
        "DELETE",
        "$pauses/-3013",
        PAUSE,
        "",
        200,
        r#"{"status":"ok","resumed":true}"#,
    ),
    (
        "DELETE",
        "$pauses/-3013",
        PAUSE,
        "",
        200,
        r#"{"status":"ok","resumed":false}"#,
    ),
    (
        "GET",
        "$pauses",
        PAUSES,
        "",
        200,
        r#"{"status":"ok","pauses":[]}"#,
    ),
    ("DELETE", "$pauses/room", PAUSE, "", 400, ""),
];

const POSTER_STEPS: &[Row] = &[
    ("GET", SUMMARY, SUMMARY, "", 200, ""),
    ("GET", "$base?status=pending_review", POSTERS, "", 200, ""),
    ("GET", "$base?status=unknown", POSTERS, "", 400, ""),
    ("GET", "$poster", POSTER, "", 200, ""),
    ("GET", "$base/1", POSTER, "", 404, ""),
    ("GET", "$base/$thumbnail/image", IMAGE, "", 200, ""),
    ("GET", "$poster/image", IMAGE, "", 404, ""),
    ("GET", "$base/1/image", IMAGE, "", 404, ""),
    ("GET", "$base/01/image", IMAGE, "", 400, ""),
    ("GET", "$poster/rows", ROWS, "", 200, ""),
    (
        "POST",
        "$poster/confirm",
        CONFIRM,
        r#"{"expectedRevision":"2","weekStart":"2026-11-09","weekEnd":"2026-11-15"}"#,
        409,
        "",
    ),
    (
        "POST",
        "$poster/confirm",
        CONFIRM,
        r#"{"expectedRevision":"1","weekStart":"2026-12-07","weekEnd":"2026-12-13"}"#,
        409,
        "",
    ),
    (
        "POST",
        "$poster/confirm",
        CONFIRM,
        r#"{"expectedRevision":"1","weekStart":"11/9"}"#,
        400,
        "",
    ),
    (
        "POST",
        "$poster/week",
        WEEK,
        r#"{"expectedRevision":"1","weekStart":"2026-11-09","weekEnd":"2026-11-15"}"#,
        409,
        INVALID_STATE,
    ),
    (
        "POST",
        "$poster/confirm",
        CONFIRM,
        r#"{"expectedRevision":"1","weekStart":"2026-11-09","weekEnd":"2026-11-15"}"#,
        200,
        "",
    ),
    (
        "GET",
        "$base?status=confirmed&weekStart=2026-11-15",
        POSTERS,
        "",
        200,
        "",
    ),
    (
        "GET",
        "$base?status=confirmed&weekStart=2026-11-16",
        POSTERS,
        "",
        200,
        r#"{"posters":[]}"#,
    ),
    (
        "GET",
        "$base?status=pending_review&weekStart=2026-11-09",
        POSTERS,
        "",
        400,
        "",
    ),
    (
        "GET",
        "$base?status=confirmed&weekStart=11/9",
        POSTERS,
        "",
        400,
        "",
    ),
    (
        "GET",
        "$base?status=confirmed&weekStart=2026-02-30",
        POSTERS,
        "",
        400,
        "",
    ),
    (
        "GET",
        "$base?status=confirmed&weekStart=2026-11-09&weekStart=2026-11-16",
        POSTERS,
        "",
        400,
        "",
    ),
    (
        "GET",
        "$base?status=confirmed&limit=10",
        POSTERS,
        "",
        400,
        "",
    ),
    ("GET", "$poster", POSTER, "", 200, ""),
    ("GET", "$poster/rows", ROWS, "", 200, ""),
    (
        "POST",
        "$poster/week",
        WEEK,
        r#"{"expectedRevision":"2","weekStart":"2026-11-23","weekEnd":"2026-11-29"}"#,
        409,
        INVALID_WEEK,
    ),
    (
        "POST",
        "$poster/week",
        WEEK,
        r#"{"expectedRevision":"2","weekStart":"11/16"}"#,
        400,
        "",
    ),
    (
        "POST",
        "$poster/week",
        WEEK,
        r#"{"expectedRevision":"2","weekStart":"2026-11-16","weekEnd":"2026-11-22"}"#,
        200,
        "",
    ),
    (
        "POST",
        "$poster/reject",
        REJECT,
        r#"{"expectedRevision":"x"}"#,
        400,
        "",
    ),
    (
        "POST",
        "$poster/reject",
        REJECT,
        r#"{"expectedRevision":"3","note":"x"}"#,
        400,
        "",
    ),
    (
        "POST",
        "$poster/reject",
        REJECT,
        r#"{"expectedRevision":"3"}"#,
        200,
        "",
    ),
    ("GET", "$base?status=rejected", POSTERS, "", 200, ""),
    ("GET", SUMMARY, SUMMARY, "", 200, ""),
];

const COLLECT_STEPS: &[Row] = &[
    ("POST", COLLECT, COLLECT, r#"{"now":true}"#, 400, ""),
    ("POST", COLLECT, COLLECT, "null", 400, ""),
    ("POST", COLLECT, COLLECT, "{}", 200, r#"{"queued":true}"#),
];

async fn live_harness() -> Harness {
    Harness::with(Setup {
        now: OffsetDateTime::now_utc,
        ..Setup::default()
    })
    .await
}

#[tokio::test]
async fn room_operations_match_the_admin_contract() {
    let harness = live_harness().await;
    let lease = harness.admin.acquire().await.expect("lease");
    lease.execute(&PAUSED, &[]).await.expect("pause");
    drop(lease);
    run(&harness, rows(ROOM_STEPS, &[])).await;
    let listed = exchange(&harness, get(PAUSES, PAUSES, 200)).await;
    assert_eq!(listed.json()["pauses"][0]["roomId"], "-3013");
    run(
        &harness,
        rows(PAUSE_STEPS, &[("$pauses", PAUSES.to_owned())]),
    )
    .await;
    harness.stop().await;
}

#[test]
fn joined_rooms_match_the_admin_contract() {
    let mut named = RoomSummary::default();
    named.chat_id = 3001;
    named.link_name = Some("운영방".to_owned());
    for summary in [named, RoomSummary::default()] {
        let rendered = serde_json::to_value(Joined::from(&summary)).expect("json");
        openapi::assert_component("JoinedRoom", &rendered);
    }
}

async fn seed_sources(harness: &Harness) -> String {
    let store = Store::new(harness.admin.clone());
    let posted = datetime!(2026-11-09 03:00 UTC);
    store
        .insert_candidates(&[candidate(2_119_784_604_752_343_207, posted)], false)
        .await
        .expect("insert");
    let lease = harness.admin.acquire().await.expect("lease");
    lease
        .execute(&COMMUNITY, &[&MELA])
        .await
        .expect("community");
    drop(lease);
    let thumbnail = ThumbnailCandidate {
        channel_id: MELA.to_owned(),
        video_id: "4uuYjSf0rpU".to_owned(),
        image: Image {
            mime: ImageType::Jpeg,
            data: b"thumbnail".to_vec(),
        },
        posted_at: OffsetDateTime::now_utc(),
    };
    store
        .insert_thumbnail_candidates(&[thumbnail], false)
        .await
        .expect("thumbnail");
    let lease = harness.admin.acquire().await.expect("lease");
    lease
        .query_one(&THUMBNAIL, &[])
        .await
        .expect("thumbnail id")
        .get(0)
}

#[tokio::test]
async fn schedule_poster_operations_match_the_admin_contract() {
    let harness = live_harness().await;
    let thumbnail = seed_sources(&harness).await;
    let vars = [
        ("$poster", format!("{POSTERS}/2119784604752343207")),
        ("$base", POSTERS.to_owned()),
        ("$thumbnail", thumbnail),
    ];
    run(&harness, rows(POSTER_STEPS, &vars)).await;
    harness.stop().await;
}

#[tokio::test]
async fn schedule_poster_collect_matches_the_admin_contract() {
    let harness = live_harness().await;
    run(&harness, rows(COLLECT_STEPS, &[])).await;
    harness.stop().await;
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\xff\x00manual poster";
const OCTETS: &str = "application/octet-stream";

fn frame(metadata: &[u8], image: &[u8]) -> Bytes {
    let size = u32::try_from(metadata.len()).unwrap().to_be_bytes();
    [size.as_slice(), metadata, image].concat().into()
}

async fn send_upload(harness: &Harness, raw: Bytes, status: u16) -> Answer {
    let request = Request::post(UPLOADS)
        .header("x-api-key", KEY)
        .header("content-type", OCTETS)
        .body(Full::new(raw))
        .unwrap();
    let answer = harness.request(request).await;
    assert_eq!(answer.status, status, "{:?}", answer.body);
    openapi::assert_response(&Method::POST, UPLOADS, &answer);
    answer
}

async fn upload(harness: &Harness, info: Value, image: &[u8], status: u16) -> Value {
    let metadata = serde_json::to_vec(&info).unwrap();
    openapi::assert_upload(UPLOADS, &info, (metadata.len(), image.len()), status != 400);
    send_upload(harness, frame(&metadata, image), status)
        .await
        .json()
}

fn source(text: &str) -> Value {
    json!({"channelId":CHANNEL,"postUrl":text})
}

#[tokio::test]
async fn schedule_poster_upload_matches_the_admin_contract() {
    let harness = live_harness().await;
    for url in [
        "",
        " ",
        " 소피아 방송",
        "소피아 방송 ",
        "소피아\n방송",
        "소피아\u{7f}방송",
        &"가".repeat(2049),
    ] {
        upload(&harness, source(url), PNG, 400).await;
    }
    for invalid in [
        json!({"channelId":"UC1", "postUrl":POST_URL}),
        json!({"channelId":CHANNEL}),
        json!({"postUrl":POST_URL}),
        json!({"channelId":CHANNEL,"postUrl":POST_URL,"note":"x"}),
        json!({"channelId":CHANNEL,"postUrl":POST_URL,"image":"abc"}),
    ] {
        upload(&harness, invalid, PNG, 400).await;
    }
    upload(&harness, source(POST_URL), &[], 400).await;
    upload(&harness, source(POST_URL), &vec![0; 750_001], 400).await;
    upload(&harness, source("소피아 방송 2:20:10"), PNG, 200).await;
    upload(
        &harness,
        source(&"가".repeat(2048)),
        b"\xff\xd8\xffjpeg",
        200,
    )
    .await;
    upload(&harness, source(POST_URL), b"RIFFabcdWEBPVP", 200).await;
    let unknown = json!({"channelId":"UCaaaaaaaaaaaaaaaaaaaaaa","postUrl":POST_URL});
    assert_eq!(
        upload(&harness, unknown, PNG, 409).await["code"],
        "unknown_member"
    );
    assert_eq!(
        upload(&harness, source(POST_URL), b"<html>", 409).await["code"],
        "unsupported_image"
    );
    harness.stop().await;
}

#[tokio::test]
async fn upload_checks_frame_boundaries_before_using_opaque_image_bytes() {
    let harness = live_harness().await;
    let mut largest = vec![0_u8; 750_000];
    largest[..PNG.len()].copy_from_slice(PNG);
    let mut escaped = source("$escaped")
        .to_string()
        .replace("$escaped", &r"\ud83d\ude00".repeat(2048))
        .into_bytes();
    escaped.resize(32 * 1024, b' ');
    let accepted = send_upload(&harness, frame(&escaped, &largest), 200)
        .await
        .json();
    let url = format!("{POSTERS}/{}/image", accepted["id"].as_str().unwrap());
    assert_eq!(harness.get(&url).await.body, largest);
    escaped.push(b' ');
    let duplicate = format!(r#"{{"channelId":"{CHANNEL}","postUrl":"a","postUrl":"b"}}"#);
    for invalid in [
        Bytes::new(),
        Bytes::from_static(&[0, 0, 1]),
        Bytes::from_static(&[255; 4]),
        frame(&[], PNG),
        frame(b"\xff", PNG),
        frame(b"{}{}", PNG),
        frame(&escaped, PNG),
        frame(duplicate.as_bytes(), PNG),
    ] {
        send_upload(&harness, invalid, 400).await;
    }
    let rejected = harness
        .send(
            Method::POST,
            UPLOADS,
            Some(r#"{"channelId":"UC8eitCE9Z6EwUCs-VUi1blg","postUrl":"a","image":"AA=="}"#),
        )
        .await;
    assert_eq!(rejected.status, 415);
    for (name, value) in [("content-type", OCTETS), ("content-encoding", "gzip")] {
        let request = Request::post(UPLOADS)
            .header("x-api-key", KEY)
            .header("content-type", OCTETS)
            .header(name, value)
            .body(Full::new(frame(
                source(POST_URL).to_string().as_bytes(),
                PNG,
            )))
            .unwrap();
        assert_eq!(harness.request(request).await.status, 415);
    }
    harness.stop().await;
}

#[tokio::test]
async fn schedule_poster_upload_hands_over_a_matching_poster() {
    let harness = live_harness().await;
    let created = upload(&harness, source(POST_URL), PNG, 200).await;
    assert_eq!(created["created"], true);
    let id = created["id"].as_str().expect("id").to_owned();
    let poster = format!("{POSTERS}/{id}");
    assert_eq!(
        upload(&harness, source(POST_URL), PNG, 200).await,
        json!({"id": id,"created":false})
    );
    run(
        &harness,
        vec![
            get(format!("{POSTERS}?status=pending_review"), POSTERS, 200),
            get(&poster, POSTER, 200),
            get(format!("{poster}/image"), IMAGE, 200),
        ],
    )
    .await;
    let detail = harness.get(&poster).await.json();
    let shown = openapi::project(
        &detail,
        &["channelId", "postUrl", "imageUrl", "reviewStatus"],
    );
    assert_eq!(
        shown,
        json!({"channelId": CHANNEL, "postUrl": POST_URL, "imageUrl": "", "reviewStatus": "pending_review"})
    );
    harness.stop().await;
}
