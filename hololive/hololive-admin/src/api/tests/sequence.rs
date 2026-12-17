use hololive_api_shared::scheduleposter::{Store, Week};
use http::Method;
use time::macros::datetime;
use time::{Duration, OffsetDateTime};

use hololive_shared::postgres::Querier;

use super::harness::{Answer, Harness, Sent, Setup};
use super::posters::{candidate, extracted};

const CREATE_MEMBER: &str = r#"{"name":"Created Info Member","nameKo":"등록 멤버","org":"New Org","units":["Gen 1","GAMERS"],"officialUrl":"https://example.com/member","birthday":"2000-02-29T00:00:00Z","debutDate":"2025-10-15T00:00:00Z","shortKoreanName":"등록","chzzkChannelId":"registered-chzzk","channelId":"UCcreatedinfo0000000000a","aliases":{"ko":["등록"],"ja":[]}}"#;

async fn send_json(harness: &Harness, method: Method, path: &str, text: &str) -> Answer {
    harness
        .send_as(
            method,
            path,
            Some(Sent {
                text,
                media: "application/json",
            }),
        )
        .await
}

async fn check_member_updates(harness: &Harness, member_id: i64) {
    let alias_path = format!("/api/holo/members/{member_id}/aliases");
    let added = send_json(
        harness,
        Method::POST,
        &alias_path,
        r#"{"type":"ko","alias":"  새   별칭\t테스트 "}"#,
    )
    .await;
    let removed = send_json(
        harness,
        Method::DELETE,
        &alias_path,
        r#"{"type":"ko","alias":"새 별칭 테스트"}"#,
    )
    .await;
    let grad = send_json(
        harness,
        Method::PATCH,
        &format!("/api/holo/members/{member_id}/graduation"),
        r#"{"isGraduated":true}"#,
    )
    .await;
    let member_i32 = i32::try_from(member_id).expect("member id fits i32");
    assert_eq!((added.status, removed.status, grad.status), (200, 200, 200));
    assert!(harness.changed().contains(&member_i32));
}

#[tokio::test]
async fn member_lifecycle_routes_enforce_idempotency_validation_and_updates() {
    let harness = Harness::new().await;
    let created = send_json(&harness, Method::POST, "/api/holo/members", CREATE_MEMBER).await;
    assert_eq!(created.status, 201, "{:?}", created.body);
    let member_id = created.json()["memberId"].as_i64().expect("member id");
    assert_eq!(created.json()["replayed"], false);

    let replayed = send_json(&harness, Method::POST, "/api/holo/members", CREATE_MEMBER).await;
    assert_eq!(
        (
            replayed.status,
            replayed.json()["replayed"].as_bool(),
            replayed.json()["memberId"].as_i64(),
        ),
        (201, Some(true), Some(member_id))
    );

    let conflict = send_json(
        &harness,
        Method::POST,
        "/api/holo/members",
        &CREATE_MEMBER.replace("등록 멤버", "다른 이름"),
    )
    .await;
    let bad = send_json(
        &harness,
        Method::POST,
        "/api/holo/members",
        r#"{"name":""}"#,
    )
    .await;
    assert_eq!((conflict.status, bad.status), (409, 400));

    check_member_updates(&harness, member_id).await;
    harness.stop().await;
}

#[tokio::test]
async fn member_calendar_and_settings_routes_validate_inputs() {
    let harness = Harness::new().await;
    assert_eq!(
        harness
            .get("/api/holo/members/calendar?month=2&year=2026")
            .await
            .status,
        200
    );
    for bad in [
        "/api/holo/members/calendar?month=13",
        "/api/holo/members/calendar?month=0",
        "/api/holo/members/calendar?year=abc",
        "/api/holo/streams/live?org=",
        "/api/holo/streams/live?org=%20",
        "/api/holo/streams/upcoming?org=",
    ] {
        assert_eq!(harness.get(bad).await.status, 400, "{bad}");
    }

    let initial = harness.get("/api/holo/settings").await;
    let updated = send_json(
        &harness,
        Method::POST,
        "/api/holo/settings",
        r#"{"alarmAdvanceMinutes":10}"#,
    )
    .await;
    let bad_settings = send_json(
        &harness,
        Method::POST,
        "/api/holo/settings",
        r#"{"alarmAdvanceMinutes":0}"#,
    )
    .await;
    assert_eq!(
        (
            initial.status,
            initial.json()["settings"]["alarmAdvanceMinutes"].as_i64(),
            updated.status,
            updated.json()["settings"]["alarmAdvanceMinutes"].as_i64(),
            bad_settings.status,
        ),
        (200, Some(5), 200, Some(10), 400)
    );
    harness.stop().await;
}

#[tokio::test]
async fn room_name_and_memo_media_type_routes_validate_requests() {
    let harness = Harness::new().await;
    let set_room = send_json(
        &harness,
        Method::POST,
        "/api/holo/names/room",
        r#"{"roomId":"1001","roomName":"Room"}"#,
    )
    .await;
    let bad_room = send_json(
        &harness,
        Method::POST,
        "/api/holo/names/room",
        r#"{"roomId":"","roomName":"Room"}"#,
    )
    .await;
    let wrong_media = harness
        .send_as(
            Method::POST,
            "/api/holo/schedule-posters/memo",
            Some(Sent {
                text: r#"{"expectedRevision":"1","body":"x"}"#,
                media: "text/plain",
            }),
        )
        .await;
    assert_eq!(
        (set_room.status, bad_room.status, wrong_media.status),
        (200, 400, 415)
    );
    assert!(
        harness
            .alarm_paths()
            .iter()
            .any(|call| call.contains("room-name"))
    );
    harness.stop().await;
}

async fn seed_poster_candidates(harness: &Harness) {
    let store = Store::new(harness.admin.clone());
    let posted_at = datetime!(2026-11-09 03:00 UTC);
    store
        .insert_candidates(&[candidate(101, posted_at)], false)
        .await
        .expect("insert");
    store
        .insert_candidates(&[candidate(102, posted_at + Duration::days(6))], false)
        .await
        .expect("insert");
    let start = datetime!(2026-11-09 00:00 UTC).date();
    let week = Week::new(start, start + Duration::days(6)).expect("week");
    store.confirm(101, 1, week).await.expect("confirm");
    extracted(harness, 101, posted_at + Duration::hours(1)).await;
}

const POSTER_REVIEW_PATHS: [&str; 8] = [
    "/api/holo/schedule-posters/summary",
    "/api/holo/schedule-posters/101",
    "/api/holo/schedule-posters/102",
    "/api/holo/schedule-posters?status=confirmed",
    "/api/holo/schedule-posters?status=confirmed&weekStart=2026-11-09",
    "/api/holo/schedule-posters/101/changes",
    "/api/holo/schedule-posters/101/rows",
    "/api/holo/schedule-posters/102/rows",
];

#[tokio::test]
async fn poster_review_routes_enforce_state_transitions_and_filters() {
    let harness = Harness::new().await;
    seed_poster_candidates(&harness).await;

    for ok_path in POSTER_REVIEW_PATHS {
        assert_eq!(harness.get(ok_path).await.status, 200, "{ok_path}");
    }
    assert_eq!(
        harness
            .get("/api/holo/schedule-posters?status=unreviewed")
            .await
            .status,
        400
    );

    let confirm_102 = send_json(
        &harness,
        Method::POST,
        "/api/holo/schedule-posters/102/confirm",
        r#"{"expectedRevision":"1","weekStart":"2026-11-16","weekEnd":"2026-11-22"}"#,
    )
    .await;
    let reject_after = send_json(
        &harness,
        Method::POST,
        "/api/holo/schedule-posters/102/reject",
        r#"{"expectedRevision":"1"}"#,
    )
    .await;
    let missing_revoke = send_json(
        &harness,
        Method::POST,
        "/api/holo/schedule-posters/101/changes/revoke",
        r#"{"postId":"999999"}"#,
    )
    .await;
    assert_eq!(
        (
            confirm_102.status,
            reject_after.status,
            missing_revoke.status
        ),
        (200, 409, 404)
    );
    harness.stop().await;
}

fn mid_week() -> OffsetDateTime {
    datetime!(2026-11-10 03:00 UTC)
}

async fn seeded_harness() -> Harness {
    let harness = Harness::with(Setup {
        now: mid_week,
        ..Setup::default()
    })
    .await;
    let lease = harness.admin.acquire().await.expect("lease");
    lease
        .batch_execute(include_str!("dispatch_seed.sql"))
        .await
        .expect("seed");
    drop(lease);
    harness
}

#[tokio::test]
async fn seeded_poster_changes_enforce_revoke_and_restore_conflicts() {
    let harness = seeded_harness().await;
    for ok_path in [
        "/api/holo/schedule-posters/201/rows",
        "/api/holo/schedule-posters/201/changes",
        "/api/holo/schedule-posters/201",
        "/api/holo/schedule-posters/summary",
    ] {
        assert_eq!(harness.get(ok_path).await.status, 200, "{ok_path}");
    }

    let revoke = send_json(
        &harness,
        Method::POST,
        "/api/holo/schedule-posters/201/changes/revoke",
        r#"{"postId":"9002"}"#,
    )
    .await;
    let revoke_again = send_json(
        &harness,
        Method::POST,
        "/api/holo/schedule-posters/201/changes/revoke",
        r#"{"postId":"9002"}"#,
    )
    .await;
    let restore = send_json(
        &harness,
        Method::POST,
        "/api/holo/schedule-posters/201/changes/restore",
        r#"{"postId":"9003"}"#,
    )
    .await;
    let restore_again = send_json(
        &harness,
        Method::POST,
        "/api/holo/schedule-posters/201/changes/restore",
        r#"{"postId":"9003"}"#,
    )
    .await;
    assert_eq!(
        (
            revoke.status,
            revoke_again.status,
            restore.status,
            restore_again.status,
        ),
        (200, 409, 200, 409)
    );
    harness.stop().await;
}

#[tokio::test]
async fn seeded_dispatch_routes_and_requeue_enforce_unit_and_cache_rules() {
    let harness = seeded_harness().await;
    for ok_path in [
        "/api/holo/dispatch/summary",
        "/api/holo/dispatch/failures",
        "/api/holo/dispatch/deliveries",
        "/api/holo/dispatch/deliveries?beforeId=9007199254740995",
        "/api/holo/dispatch/deliveries/9007199254740993",
        "/api/holo/dispatch/deliveries/9007199254740993/actions",
    ] {
        assert_eq!(harness.get(ok_path).await.status, 200, "{ok_path}");
    }
    assert_eq!(
        harness
            .get("/api/holo/dispatch/deliveries?status=failed")
            .await
            .status,
        400
    );

    let partial = send_json(
        &harness,
        Method::POST,
        "/api/holo/dispatch/deliveries/9007199254740993/requeue",
        r#"{"operatorId":"operator-1","reason":"verified repair","duplicateRiskAck":true,"targets":[{"id":"9007199254740993","updatedAt":"2026-11-20T01:02:03.456789Z"}]}"#,
    )
    .await;
    let full = send_json(
        &harness,
        Method::POST,
        "/api/holo/dispatch/deliveries/9007199254740993/requeue",
        r#"{"operatorId":"operator-1","reason":"verified repair","duplicateRiskAck":true,"targets":[{"id":"9007199254740993","updatedAt":"2026-11-20T01:02:03.456789Z"},{"id":"9007199254740994","updatedAt":"2026-11-20T01:02:03.456789Z"}]}"#,
    )
    .await;
    assert_eq!(
        (
            partial.status,
            partial.header("cache-control"),
            full.status,
            full.header("cache-control"),
            full.json()["ids"].clone(),
        ),
        (
            409,
            "no-store",
            200,
            "no-store",
            serde_json::json!(["9007199254740993", "9007199254740994"]),
        )
    );
    harness.stop().await;
}
