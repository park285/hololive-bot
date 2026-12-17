use http::Method;
use serde_json::json;

use super::harness::Harness;

const UNIT_B: &str = "UC3OH5FKQ3qtl4uRme_vZTgA";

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
async fn an_alarm_page_passes_only_one_bounded_composite_cursor_to_the_worker() {
    let harness = Harness::with(super::harness::Setup {
        alarms: hololive_api_shared::alarmhttp::fixture::scripted(&[(
            "/internal/alarm/keys/page", 200,
            r#"{"success":true,"data":{"entries":[{"room_id":"room-2","room_name":"Room","channel_id":"UC1","member_name":"Suisei"}],"next":{"room_id":"room-2","channel_id":"UC1"}}}"#,
        )]),
        ..super::harness::Setup::default()
    }).await;
    for query in [
        "limit=0",
        "limit=201",
        "limit=1&limit=2",
        "afterRoomId=x",
        "afterChannelId=y",
        "afterRoomId=a&afterChannelId=",
        "bad=1",
        "afterRoomId=%ZZ&afterChannelId=y",
        "afterRoomId=x%00&afterChannelId=y",
        "afterRoomId=x&afterChannelId=y%00",
    ] {
        let response = harness.get(&format!("/api/holo/alarms/page?{query}")).await;
        assert_eq!(response.status, 400, "{query}");
    }
    assert_eq!(harness.alarm_paths(), Vec::<String>::new());
    let response = harness
        .get("/api/holo/alarms/page?limit=1&afterRoomId=a%20b%2Fc&afterChannelId=UC1")
        .await;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.json(),
        json!({"status":"ok","alarms":[{"roomId":"room-2","roomName":"Room","channelId":"UC1","memberName":"Suisei"}],
        "next":{"roomId":"room-2","channelId":"UC1"}})
    );
    let calls = harness.alarm_paths();
    assert_eq!(calls.len(), 1);
    let body = calls[0]
        .strip_prefix("POST /internal/alarm/keys/page ")
        .expect("one bounded request");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(body).expect("cursor"),
        json!({"limit":1,"after":{"room_id":"a b/c","channel_id":"UC1"}})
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
    assert!(sent.get("host_id").is_none());
    harness.stop().await;
}

#[tokio::test]
async fn room_detail_and_removal_identify_the_selected_host() {
    let harness = Harness::with(super::harness::Setup {
        alarms: hololive_api_shared::alarmhttp::fixture::scripted(&[
            ("/internal/alarm/room/room-1/view", 200,
                r#"{"success":true,"data":[{"channel_id":"UC3OH5FKQ3qtl4uRme_vZTgA","member_name":"UNIT B","alarm_types":["LIVE"]},{"channel_id":"UC3OH5FKQ3qtl4uRme_vZTgA","host_id":"kiyosumi-lyra","member_name":"라이라","alarm_types":["SHORTS"]}]}"#),
            ("/internal/alarm/remove", 200, r#"{"success":true,"data":{"removed":true}}"#),
        ]),
        ..super::harness::Setup::default()
    }).await;
    let view = harness.get("/api/holo/alarms/room?roomId=room-1").await;
    assert_eq!(view.status, 200);
    assert_eq!(
        view.json(),
        json!({
            "status":"ok", "roomId":"room-1", "subscriptions":[
                {"channelId":UNIT_B, "memberName":"UNIT B", "alarmTypes":["LIVE"]},
                {"channelId":UNIT_B, "hostId":"kiyosumi-lyra", "memberName":"라이라", "alarmTypes":["SHORTS"]},
            ]
        })
    );
    let request = json!({"roomId":"room-1","channelId":UNIT_B,"hostId":"kiyosumi-lyra"});
    let removed = harness
        .send(
            Method::DELETE,
            "/api/holo/alarms/host",
            Some(&request.to_string()),
        )
        .await;
    assert_eq!(removed.json(), json!({"status":"ok","removed":true}));
    let calls = harness.alarm_paths();
    assert_eq!(calls.len(), 2);
    let body = calls[1]
        .strip_prefix("POST /internal/alarm/remove ")
        .expect("removal");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(body).expect("json"),
        json!({"room_id":"room-1", "channel_id":UNIT_B, "host_id":"kiyosumi-lyra"})
    );
    harness.stop().await;
}

#[tokio::test]
async fn a_malformed_host_target_never_falls_back_to_the_channel() {
    let harness = Harness::new().await;
    for body in [
        json!({"roomId":"r","channelId":UNIT_B}),
        json!({"roomId":"r","channelId":UNIT_B,"host_id":"kiyosumi-lyra"}),
        json!({"roomId":"r","channelId":UNIT_B,"hostId":"unknown"}),
        json!({"roomId":"r","channelId":UNIT_B,"hostId":null}),
        json!({"roomId":"r","channelId":UNIT_B,"hostId":""}),
        json!({"roomId":"r","channelId":UNIT_B,"hostId":"  "}),
        json!({"roomId":"r","channelId":"UC1","hostId":"kiyosumi-lyra"}),
        json!({"roomId":"r\0","channelId":UNIT_B,"hostId":"kiyosumi-lyra"}),
    ] {
        let response = harness
            .send(
                Method::DELETE,
                "/api/holo/alarms/host",
                Some(&body.to_string()),
            )
            .await;
        assert_eq!(response.status, 400, "{body}");
    }
    assert_eq!(harness.alarm_paths(), Vec::<String>::new());
    harness.stop().await;
}

#[tokio::test]
async fn channel_removal_rejects_any_host_argument_or_invalid_channel_key() {
    let harness = Harness::new().await;
    for body in [
        json!({"roomId":"r","channelId":UNIT_B,"hostId":"kiyosumi-lyra"}),
        json!({"roomId":"r","channelId":UNIT_B,"host_id":"kiyosumi-lyra"}),
        json!({"roomId":"r","channelId":UNIT_B,"hostId":null}),
        json!({"roomId":"r","channelId":UNIT_B,"hostId":""}),
        json!({"roomId":"r\0","channelId":UNIT_B}),
        json!({"roomId":"r","channelId":"UC\0"}),
    ] {
        let response = harness
            .send(Method::DELETE, "/api/holo/alarms", Some(&body.to_string()))
            .await;
        assert_eq!(response.status, 400, "{body}");
    }
    let channel = json!({"roomId":"r","channelId":UNIT_B});
    let response = harness
        .send(
            Method::DELETE,
            "/api/holo/alarms?hostId=kiyosumi-lyra",
            Some(&channel.to_string()),
        )
        .await;
    assert_eq!(response.status, 400);
    assert_eq!(harness.alarm_paths(), Vec::<String>::new());
    harness.stop().await;
}

#[tokio::test]
async fn room_detail_requires_one_unambiguous_room() {
    let harness = Harness::new().await;
    for query in [
        "",
        "roomId=",
        "roomId=%20",
        "roomId=r%00",
        "roomId=r&roomId=s",
        "roomId=r&unexpected=s",
    ] {
        assert_eq!(
            harness
                .get(&format!("/api/holo/alarms/room?{query}"))
                .await
                .status,
            400,
            "{query}"
        );
    }
    assert_eq!(harness.alarm_paths(), Vec::<String>::new());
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
        alarms: hololive_api_shared::alarmhttp::fixture::scripted(&[]),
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
