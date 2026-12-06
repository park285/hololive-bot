use http::Method;
use serde_json::json;

use super::harness::Harness;

#[tokio::test]
async fn alarm_list_maps_worker_entries() {
    let harness = Harness::new().await;
    let answer = harness.get("/api/holo/alarms").await;
    assert_eq!(answer.status, 200);
    assert_eq!(
        answer.json(),
        json!({"status": "ok", "alarms": [{"roomId": "1001", "roomName": "Room", "channelId": "UC1", "memberName": "Suisei"}]})
    );
    harness.stop().await;
}

#[tokio::test]
async fn alarm_delete_requires_room_and_channel() {
    let harness = Harness::new().await;
    for body in [r#"{"roomId":"room-1"}"#, r#"{"channelId":"c"}"#, "{"] {
        let answer = harness
            .send(Method::DELETE, "/api/holo/alarms", Some(body))
            .await;
        assert_eq!(answer.status, 400, "{body}");
        assert_eq!(answer.json(), json!({"error": "invalid request body"}));
    }
    assert_eq!(harness.alarm_paths(), Vec::<String>::new());
    harness.stop().await;
}

#[tokio::test]
async fn alarm_delete_reports_removed_false_from_the_worker() {
    let harness = Harness::new().await;
    let answer = harness
        .send(
            Method::DELETE,
            "/api/holo/alarms",
            Some(r#"{"roomId":"room-1","channelId":"channel-1"}"#),
        )
        .await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.json(), json!({"status": "ok", "removed": false}));
    let calls = harness.alarm_paths();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(
        calls[0].starts_with("POST /internal/alarm/remove "),
        "{calls:?}"
    );
    let sent: serde_json::Value =
        serde_json::from_str(calls[0].splitn(3, ' ').nth(2).expect("body")).expect("json");
    assert_eq!(sent["room_id"], "room-1");
    assert_eq!(sent["channel_id"], "channel-1");
    harness.stop().await;
}

#[tokio::test]
async fn stats_count_members_and_alarm_entries_without_the_alarm_list() {
    let harness = Harness::new().await;
    let answer = harness.get("/api/holo/stats").await;
    assert_eq!(answer.status, 200);
    let stats = answer.json();
    let members = hololive_shared::member::count(&harness.admin.acquire().await.expect("lease"))
        .await
        .expect("count");
    assert_eq!(stats["status"], "ok");
    assert_eq!(stats["members"], json!(members));
    assert_eq!(stats["alarms"], 7);
    assert_eq!(stats["rooms"], 1);
    assert_eq!(stats["version"], "test-version");
    assert!(stats["uptime"].is_string());
    assert!(
        harness
            .alarm_paths()
            .iter()
            .all(|call| call.contains("/internal/alarm/count")),
        "{:?}",
        harness.alarm_paths()
    );
    harness.stop().await;
}

#[tokio::test]
async fn alarm_worker_failures_are_sanitized() {
    let harness = Harness::with(super::harness::Setup {
        alarms: crate::alarmhttp::tests::scripted(&[]),
        ..super::harness::Setup::default()
    })
    .await;
    let list = harness.get("/api/holo/alarms").await;
    assert_eq!(
        (list.status, list.json()),
        (500, json!({"error": "Failed to get alarms"}))
    );
    let removed = harness
        .send(
            Method::DELETE,
            "/api/holo/alarms",
            Some(r#"{"roomId":"1","channelId":"c"}"#),
        )
        .await;
    assert_eq!(
        (removed.status, removed.json()),
        (500, json!({"error": "Failed to delete alarm"}))
    );
    let stats = harness.get("/api/holo/stats").await;
    assert_eq!(
        (stats.status, stats.json()),
        (500, json!({"error": "failed to collect stats"}))
    );
    harness.stop().await;
}

#[tokio::test]
async fn joined_rooms_without_iris_are_unavailable() {
    let harness = Harness::new().await;
    let answer = harness.get("/api/holo/rooms/joined").await;
    assert_eq!(
        (answer.status, answer.json()),
        (503, json!({"error": "iris room listing not available"}))
    );
    harness.stop().await;
}

#[tokio::test]
async fn stream_failures_answer_500_without_streams() {
    let harness = Harness::new().await;
    let live = harness.get("/api/holo/streams/live?org=hololive").await;
    assert_eq!(
        (live.status, live.json()),
        (500, json!({"error": "Failed to get live streams"}))
    );
    let upcoming = harness.get("/api/holo/streams/upcoming").await;
    assert_eq!(
        (upcoming.status, upcoming.json()),
        (500, json!({"error": "Failed to get upcoming streams"}))
    );
    let unknown = harness.get("/api/holo/streams/live?org=nijisanji").await;
    assert_eq!(unknown.status, 400);
    assert_eq!(unknown.json()["error"], "Invalid org parameter");
    harness.stop().await;
}
