use hololive_shared::postgres::{Querier, Statement};
use http::Method;
use iris_client::RoomSummary;
use serde_json::json;

use super::super::rooms::Joined;
use super::harness::Harness;

const PAUSE: Statement = Statement::asset(
    "INSERT INTO kakao_room_delivery_pauses (room_id, reason, paused_at) VALUES ($1, 'room_not_joined', $2::text::timestamptz)",
);

#[test]
fn joined_rooms_render_iris_summaries_with_go_zero_values() {
    let named = RoomSummary {
        chat_id: 123_456,
        link_name: Some("운영방".to_owned()),
        kind: Some("OM".to_owned()),
        active_members_count: Some(17),
        ..RoomSummary::default()
    };
    let bare = RoomSummary {
        chat_id: 789,
        ..RoomSummary::default()
    };
    let rendered = serde_json::to_value([Joined::from(&named), Joined::from(&bare)]).expect("json");
    assert_eq!(
        rendered,
        json!([
            {"chatId": "123456", "name": "운영방", "type": "OM", "memberCount": 17},
            {"chatId": "789", "name": "", "type": "", "memberCount": 0}
        ])
    );
}

#[tokio::test]
async fn delivery_pauses_render_in_utc_and_resume_once() {
    let harness = Harness::new().await;
    let lease = harness.admin.acquire().await.expect("lease");
    lease
        .execute(&PAUSE, &[&"-42", &"2026-11-25T01:02:03+09:00"])
        .await
        .expect("pause");
    drop(lease);
    let listed = harness.get("/api/holo/rooms/delivery-pauses").await;
    assert_eq!(
        (listed.status, listed.json()),
        (
            200,
            json!({"status": "ok", "pauses": [{"roomId": "-42", "reason": "room_not_joined", "pausedAt": "2026-11-24T16:02:03Z"}]})
        )
    );
    for resumed in [true, false] {
        let answer = harness
            .send(Method::DELETE, "/api/holo/rooms/delivery-pauses/-42", None)
            .await;
        assert_eq!(
            (answer.status, answer.json()),
            (200, json!({"status": "ok", "resumed": resumed}))
        );
    }
    harness.stop().await;
}
