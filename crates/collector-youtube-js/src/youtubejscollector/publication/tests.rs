use hololive_shared::rfc3339::Timestamp;

use super::classify;
use crate::VideoLiveCheckResult;
use crate::protocol::decode_success;

type ResolvedCase = (&'static str, &'static str, &'static str);

const RESOLVED_CASES: [ResolvedCase; 6] = [
    (
        "public exact",
        r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_TEST","identity_confirmed":true,"is_live":false,"is_upcoming":false,"is_live_content":false,"is_private":false,"published_at":"2026-08-14T00:30:00Z","availability":"PUBLIC","method":"player_public"}"#,
        r#"{"status":"PUBLISHED","published_at":"2026-08-14T00:30:00Z","checked_at":"2026-08-14T01:30:00Z"}"#,
    ),
    (
        "members only exact",
        r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_TEST","identity_confirmed":true,"is_live":false,"is_upcoming":false,"is_live_content":false,"is_private":false,"published_at":"2026-08-14T00:30:00Z","availability":"MEMBERS_ONLY","method":"player_members_only"}"#,
        r#"{"status":"PUBLISHED","published_at":"2026-08-14T00:30:00Z","checked_at":"2026-08-14T01:30:00Z"}"#,
    ),
    (
        "published at check time",
        r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_TEST","identity_confirmed":true,"is_live":false,"is_upcoming":false,"is_live_content":false,"is_private":false,"published_at":"2026-08-14T01:30:00Z","availability":"PUBLIC","method":"player_public"}"#,
        r#"{"status":"PUBLISHED","published_at":"2026-08-14T01:30:00Z","checked_at":"2026-08-14T01:30:00Z"}"#,
    ),
    (
        "offset publish date",
        r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_TEST","identity_confirmed":true,"is_live":false,"is_upcoming":false,"is_live_content":false,"is_private":false,"published_at":"2026-08-14T09:30:00.120+09:00","availability":"PUBLIC","method":"player_public"}"#,
        r#"{"status":"PUBLISHED","published_at":"2026-08-14T00:30:00.12Z","checked_at":"2026-08-14T01:30:00Z"}"#,
    ),
    (
        "upcoming premiere",
        r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_TEST","identity_confirmed":true,"is_live":false,"is_upcoming":true,"is_live_content":false,"is_private":false,"scheduled_at":"2026-08-14T03:00:00Z","waiting_state_confirmed":true,"availability":"PUBLIC","method":"player_public"}"#,
        r#"{"status":"UPCOMING_PREMIERE","scheduled_for":"2026-08-14T03:00:00Z","checked_at":"2026-08-14T01:30:00Z"}"#,
    ),
    (
        "upcoming offset schedule",
        r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_TEST","identity_confirmed":true,"is_live":false,"is_upcoming":true,"is_live_content":false,"is_private":false,"scheduled_at":"2026-08-14T12:00:00.5+09:00","waiting_state_confirmed":true,"availability":"PUBLIC","method":"player_public"}"#,
        r#"{"status":"UPCOMING_PREMIERE","scheduled_for":"2026-08-14T03:00:00.5Z","checked_at":"2026-08-14T01:30:00Z"}"#,
    ),
];

const UNRESOLVED_CASES: [&str; 13] = [
    r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_TEST","identity_confirmed":true,"is_live":false,"is_upcoming":false,"is_live_content":false,"is_private":false,"published_at":"2026-08-14T01:30:01Z","availability":"PUBLIC","method":"player_public"}"#,
    r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_TEST","identity_confirmed":true,"is_live":false,"is_upcoming":false,"is_live_content":false,"is_private":false,"availability":"PUBLIC","method":"player_public"}"#,
    r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_OTHER","identity_confirmed":true,"is_live":false,"is_upcoming":false,"is_live_content":false,"is_private":false,"published_at":"2026-08-14T00:30:00Z","availability":"PUBLIC","method":"player_public"}"#,
    r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_TEST","identity_confirmed":true,"is_live":false,"is_upcoming":false,"is_live_content":false,"is_private":true,"published_at":"2026-08-14T00:30:00Z","availability":"PUBLIC_UNAVAILABLE","method":"player_private"}"#,
    r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_TEST","identity_confirmed":true,"is_live":false,"is_upcoming":true,"is_live_content":true,"is_private":false,"scheduled_at":"2026-08-14T03:00:00Z","waiting_state_confirmed":true,"availability":"PUBLIC","method":"player_public"}"#,
    r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_TEST","identity_confirmed":true,"is_live":false,"is_upcoming":true,"is_live_content":false,"is_private":false,"waiting_state_confirmed":true,"availability":"PUBLIC","method":"player_public"}"#,
    r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_TEST","identity_confirmed":true,"is_live":false,"is_upcoming":true,"is_live_content":false,"is_private":false,"scheduled_at":"2026-08-14T03:00:00Z","waiting_state_confirmed":false,"availability":"PUBLIC","method":"player_public"}"#,
    r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_TEST","identity_confirmed":true,"is_live":false,"is_upcoming":true,"is_live_content":false,"is_private":false,"scheduled_at":"2026-08-14T03:00:00Z","availability":"PUBLIC","method":"player_public"}"#,
    r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_TEST","identity_confirmed":true,"is_live":false,"is_upcoming":true,"is_live_content":false,"is_private":false,"waiting_state_confirmed":true,"availability":"PUBLIC","method":"player_public","published_at":"2026-08-14T00:30:00Z"}"#,
    r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_TEST","identity_confirmed":false,"is_live":false,"is_upcoming":false,"is_live_content":false,"is_private":false,"published_at":"2026-08-14T00:30:00Z","availability":"PUBLIC","method":"player_public"}"#,
    r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_TEST","identity_confirmed":true,"is_live":false,"is_upcoming":false,"is_live_content":false,"is_private":false,"published_at":"2026-08-14T00:30:00Z","availability":"UNKNOWN","method":"unknown","unknown_reason":"availability_unclassified"}"#,
    r#"{"protocol_version":1,"video_id":"v","channel_id":"UC_TEST","identity_confirmed":true,"is_live":false,"is_upcoming":true,"is_private":false,"scheduled_at":"2026-08-14T03:00:00Z","waiting_state_confirmed":true,"availability":"PUBLIC","method":"player_public"}"#,
    r#"{"protocol_version":1,"video_id":"v","channel_id":"","identity_confirmed":true,"is_live":false,"is_upcoming":false,"is_live_content":false,"is_private":false,"published_at":"2026-08-14T00:30:00Z","availability":"PUBLIC","method":"player_public"}"#,
];

#[test]
fn classification_handles_published_upcoming_premiere_and_unresolved_cases() {
    let checked_at: Timestamp = "2026-08-14T01:30:00Z".parse().expect("checked at");
    for (name, body, expected) in RESOLVED_CASES {
        let result: VideoLiveCheckResult = decode_success(body.as_bytes()).expect(name);
        let text = serde_json::to_string(&classify(&result, "UC_TEST", checked_at)).expect("json");
        assert_eq!(text, expected, "{name}");
    }
    let want = r#"{"status":"UNRESOLVED","checked_at":"2026-08-14T01:30:00Z"}"#;
    for body in UNRESOLVED_CASES {
        let result: VideoLiveCheckResult = decode_success(body.as_bytes()).expect(body);
        let text = serde_json::to_string(&classify(&result, "UC_TEST", checked_at)).expect("json");
        assert_eq!(text, want, "{body}");
    }
}

#[tokio::test]
async fn a_marshalled_cursor_survives_postgres_jsonb_storage() {
    use hololive_db::postgres::{Json, Querier, Statement};
    use serde_json::value::RawValue;

    const STORE: Statement = Statement::asset("SELECT $1::jsonb");
    let attempted = super::now().expect("now");
    let cursor = super::Cursor {
        version: super::CURSOR_VERSION,
        scheduled_for: attempted,
        head_video_id: "video-head".to_owned(),
        next_position: 3,
        entries: vec![super::Entry {
            video_id: "video-1".to_owned(),
            attempted_at: attempted,
            publication: None,
        }],
    };
    let raw = super::marshal(cursor).expect("marshal");
    let database = hololive_dbtest::TestDatabase::new().await;
    let pool = database.open_pool().await;
    let parsed: &RawValue = serde_json::from_str(&raw).expect("raw");
    let row = pool
        .acquire()
        .await
        .expect("lease")
        .query_one(&STORE, &[&Json(parsed)])
        .await
        .expect("store");
    let Json(stored): Json<Box<RawValue>> = row.get(0);
    assert_ne!(stored.get(), raw);
    let loaded = super::load(Some(stored.get())).expect("load");
    assert_eq!(loaded.scheduled_for, Some(attempted));
    assert_eq!(loaded.head_video_id, "video-head");
    assert_eq!(loaded.next_position, 3);
    assert!(loaded.entries.contains_key("video-1"));
}
