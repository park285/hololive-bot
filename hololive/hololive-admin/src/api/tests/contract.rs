use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hololive_api_shared::scheduleposter::{Image, ImageType, Store, ThumbnailCandidate};
use hololive_shared::postgres::{Querier, Statement};
use http::Method;
use iris_client::RoomSummary;
use serde_json::json;
use time::OffsetDateTime;
use time::macros::datetime;

use super::super::rooms::Joined;
use super::harness::{Harness, Setup};
use super::openapi::{self, Row, exchange, get, post, rows, run};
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

const UPLOAD_STEPS: &[Row] = &[
    (
        "POST",
        UPLOADS,
        UPLOADS,
        r#"{"channelId":"$channel","postUrl":"$url"}"#,
        400,
        "",
    ),
    (
        "POST",
        UPLOADS,
        UPLOADS,
        r#"{"channelId":"$channel","postUrl":"$url","image":"abc"}"#,
        400,
        "",
    ),
    (
        "POST",
        UPLOADS,
        UPLOADS,
        r#"{"channelId":"$channel","postUrl":"$url","image":"$too_large"}"#,
        400,
        "",
    ),
    (
        "POST",
        UPLOADS,
        UPLOADS,
        r#"{"channelId":"$channel","postUrl":"","image":"$png"}"#,
        400,
        "",
    ),
    (
        "POST",
        UPLOADS,
        UPLOADS,
        r#"{"channelId":"$channel","postUrl":" ","image":"$png"}"#,
        400,
        "",
    ),
    (
        "POST",
        UPLOADS,
        UPLOADS,
        r#"{"channelId":"$channel","postUrl":" 소피아 방송","image":"$png"}"#,
        400,
        "",
    ),
    (
        "POST",
        UPLOADS,
        UPLOADS,
        r#"{"channelId":"$channel","postUrl":"소피아 방송 ","image":"$png"}"#,
        400,
        "",
    ),
    (
        "POST",
        UPLOADS,
        UPLOADS,
        r#"{"channelId":"$channel","postUrl":"소피아\n방송","image":"$png"}"#,
        400,
        "",
    ),
    (
        "POST",
        UPLOADS,
        UPLOADS,
        r#"{"channelId":"$channel","postUrl":"소피아$del방송","image":"$png"}"#,
        400,
        "",
    ),
    (
        "POST",
        UPLOADS,
        UPLOADS,
        r#"{"channelId":"$channel","postUrl":"$too_long","image":"$png"}"#,
        400,
        "",
    ),
    (
        "POST",
        UPLOADS,
        UPLOADS,
        r#"{"channelId":"$channel","postUrl":"소피아 방송 2:20:10","image":"$png"}"#,
        200,
        "",
    ),
    (
        "POST",
        UPLOADS,
        UPLOADS,
        r#"{"channelId":"$channel","postUrl":"$longest","image":"$text"}"#,
        200,
        "",
    ),
    (
        "POST",
        UPLOADS,
        UPLOADS,
        r#"{"channelId":"UC1","postUrl":"$url","image":"$png"}"#,
        400,
        "",
    ),
    (
        "POST",
        UPLOADS,
        UPLOADS,
        r#"{"channelId":"$channel","postUrl":"$url","image":"$png","note":"x"}"#,
        400,
        "",
    ),
    (
        "POST",
        UPLOADS,
        UPLOADS,
        r#"{"channelId":"UCaaaaaaaaaaaaaaaaaaaaaa","postUrl":"$url","image":"$png"}"#,
        409,
        r#"{"error":"schedule poster member not found","code":"unknown_member"}"#,
    ),
    (
        "POST",
        UPLOADS,
        UPLOADS,
        r#"{"channelId":"$channel","postUrl":"$url","image":"$html"}"#,
        409,
        r#"{"error":"schedule poster image must be JPEG, PNG or WebP","code":"unsupported_image"}"#,
    ),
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

fn png(label: &[u8]) -> String {
    STANDARD.encode([b"\x89PNG\r\n\x1a\n".as_slice(), label].concat())
}

#[tokio::test]
async fn schedule_poster_upload_matches_the_admin_contract() {
    let harness = live_harness().await;
    let mut largest = vec![0_u8; 750_000];
    largest[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    let escaped = r"\ud83d\ude00".repeat(2048);
    let full =
        json!({"channelId": CHANNEL, "postUrl": "$escaped", "image": STANDARD.encode(&largest)})
            .to_string()
            .replace("$escaped", &escaped);
    assert!(full.len() > 1_000_000 + 12 * 2048);
    let accepted = harness.send(Method::POST, UPLOADS, Some(&full)).await;
    assert_eq!(accepted.status, 200, "{:?}", accepted.body);
    let vars = [
        ("$channel", CHANNEL.to_owned()),
        ("$url", POST_URL.to_owned()),
        ("$png", png(b"manual poster")),
        ("$text", png(b"text source")),
        ("$too_large", "A".repeat(1_000_004)),
        ("$too_long", "가".repeat(2049)),
        ("$longest", "가".repeat(2048)),
        ("$del", "\u{7f}".to_owned()),
        ("$html", STANDARD.encode(b"<html>")),
    ];
    run(&harness, rows(UPLOAD_STEPS, &vars)).await;
    harness.stop().await;
}

#[tokio::test]
async fn schedule_poster_upload_hands_over_a_matching_poster() {
    let harness = live_harness().await;
    let body = json!({"channelId": CHANNEL, "postUrl": POST_URL, "image": png(b"manual poster")})
        .to_string();
    let created = exchange(&harness, post(UPLOADS, UPLOADS, body.clone(), 200))
        .await
        .json();
    assert_eq!(created["created"], true);
    let id = created["id"].as_str().expect("id").to_owned();
    let poster = format!("{POSTERS}/{id}");
    run(
        &harness,
        vec![
            post(UPLOADS, UPLOADS, body, 200).answers(json!({"id": id, "created": false})),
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
