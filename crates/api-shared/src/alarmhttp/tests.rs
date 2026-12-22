use hololive_model::contracts::alarm::subscription::{
    ENTRY_PAGE_PATH, EntryCursor, EntryPageRequest, Subscribe, Unsubscribe,
};
use hololive_model::contracts::alarm::{EventGradeRequest, EventGradeResponse, GradeRegion};

use super::fixture::{KEY, Script, fixture};
use super::{Advance, Client, Error, InternalH3Options, Trust, connect_provider};

fn later() -> std::time::Instant {
    std::time::Instant::now() + std::time::Duration::from_secs(10)
}

const SCRIPTS: [Script; 5] = [
    (
        "/internal/alarm/remove",
        200,
        r#"{"success":true,"data":{"removed":true}}"#,
    ),
    (
        "/internal/alarm/keys",
        200,
        r#"{"success":true,"data":[{"room_id":"1","room_name":"r","channel_id":"UC","member_name":"m"}]}"#,
    ),
    (
        "/internal/alarm/count",
        200,
        r#"{"success":true,"data":{"count":7}}"#,
    ),
    (
        "/internal/alarm/add",
        200,
        r#"{"success":false,"error":"invalid_request","message":"  "}"#,
    ),
    (
        "/internal/alarm/room-name",
        503,
        r#"{"success":false,"error":"alarm_store_unavailable"}"#,
    ),
];

#[test]
fn the_alarm_provider_requires_its_url() {
    let error = connect_provider("  ", KEY, &InternalH3Options::default())
        .expect_err("blank alarm url must fail");
    assert_eq!(
        error.to_string(),
        "alarm provider URL (ALARM_INTERNAL_URL) is required"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inconsistent_subscription_pages_do_not_advance_or_restart_a_cursor() {
    let request = EntryPageRequest {
        limit: 1,
        after: Some(EntryCursor {
            room_id: "r1".to_owned(),
            channel_id: "UC".to_owned(),
        }),
    };
    for data in [
        r#"{"success":true,"data":{"entries":[],"next":{"room_id":"r1","channel_id":"UC"}}}"#,
        r#"{"success":true,"data":{"entries":[{"room_id":"r1","channel_id":"UC","room_name":"r","member_name":"m"}],"next":null}}"#,
        r#"{"success":true,"data":{"entries":[{"room_id":"r2","channel_id":"UC","room_name":"r","member_name":"m"}],"next":{"room_id":"r3","channel_id":"UC"}}}"#,
        r#"{"success":true,"data":{"entries":[{"room_id":"r2","channel_id":"UC","room_name":"r","member_name":"m"},{"room_id":"r3","channel_id":"UC","room_name":"s","member_name":"n"}],"next":null}}"#,
    ] {
        let fx = fixture(&[(ENTRY_PAGE_PATH, 200, data)]);
        assert!(matches!(
            fx.client.entry_page(&request).await,
            Err(Error::InvalidEntryPage)
        ));
        fx.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_omitted_cursor_is_not_the_end_of_the_subscription_list() {
    let request = EntryPageRequest {
        limit: 1,
        after: None,
    };
    let fx = fixture(&[(
        ENTRY_PAGE_PATH,
        200,
        r#"{"success":true,"data":{"entries":[{"room_id":"r1","channel_id":"UC","room_name":"r","member_name":"m"}]}}"#,
    )]);
    assert!(matches!(
        fx.client.entry_page(&request).await,
        Err(Error::Decode { .. })
    ));
    fx.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_final_page_rejects_duplicate_and_unusable_subscription_keys() {
    let request = EntryPageRequest {
        limit: 2,
        after: None,
    };
    for data in [
        r#"{"success":true,"data":{"entries":[{"room_id":"r1","channel_id":"UC","room_name":"r","member_name":"m"},{"room_id":"r1","channel_id":"UC","room_name":"s","member_name":"n"}],"next":null}}"#,
        r#"{"success":true,"data":{"entries":[{"room_id":" ","channel_id":"UC","room_name":"r","member_name":"m"}],"next":null}}"#,
        r#"{"success":true,"data":{"entries":[{"room_id":"r1","channel_id":"","room_name":"r","member_name":"m"}],"next":null}}"#,
    ] {
        let fx = fixture(&[(ENTRY_PAGE_PATH, 200, data)]);
        assert!(matches!(
            fx.client.entry_page(&request).await,
            Err(Error::InvalidEntryPage)
        ));
        fx.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_final_page_allows_a_full_set_of_distinct_room_channel_pairs() {
    let request = EntryPageRequest {
        limit: 3,
        after: Some(EntryCursor {
            room_id: "r1".to_owned(),
            channel_id: "UC1".to_owned(),
        }),
    };
    let fx = fixture(&[(
        ENTRY_PAGE_PATH,
        200,
        r#"{"success":true,"data":{"entries":[
            {"room_id":"r1","channel_id":"UC2","room_name":"a","member_name":"m"},
            {"room_id":"r2","channel_id":"UC1","room_name":"b","member_name":"n"},
            {"room_id":"r2","channel_id":"UC2","room_name":"b","member_name":"m"}
        ],"next":null}}"#,
    )]);
    let page = fx.client.entry_page(&request).await.expect("complete page");
    assert_eq!((page.entries.len(), page.next), (3, None));
    fx.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_subscription_lists_are_distinct_from_empty_lists() {
    for missing in [r#"{"success":true}"#, r#"{"success":true,"data":null}"#] {
        let fx = fixture(&[
            ("/internal/alarm/keys", 200, missing),
            ("/internal/alarm/room/1/view", 200, missing),
            (
                "/internal/alarm/room/2/view",
                200,
                r#"{"success":true,"data":[]}"#,
            ),
        ]);
        assert!(matches!(
            fx.client.entries().await,
            Err(Error::Missing { .. })
        ));
        assert!(matches!(
            fx.client.room_view("1").await,
            Err(Error::Missing { .. })
        ));
        assert_eq!(fx.client.room_view("2").await.expect("empty view"), []);
        fx.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_carry_the_key_and_json_and_unwrap_envelopes() {
    let fx = fixture(&SCRIPTS);
    let request = Unsubscribe {
        room_id: "1".to_owned(),
        channel_id: "UC".to_owned(),
        ..Unsubscribe::default()
    };
    assert!(fx.client.unsubscribe(&request).await.expect("remove"));
    let entries = fx.client.entries().await.expect("entries");
    assert_eq!(
        (entries[0].room_id.as_str(), entries[0].member_name.as_str()),
        ("1", "m")
    );
    assert_eq!(fx.client.count().await.expect("count"), 7);
    let seen = fx.seen();
    assert_eq!(
        (
            seen[0].method.as_str(),
            seen[0].path.as_str(),
            seen[0].key.as_str()
        ),
        ("POST", "/internal/alarm/remove", KEY)
    );
    assert_eq!(seen[0].content_type, "application/json");
    assert_eq!(seen[0].body, r#"{"room_id":"1","channel_id":"UC"}"#);
    assert_eq!(
        (seen[1].method.as_str(), seen[1].content_type.as_str()),
        ("GET", "")
    );
    fx.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_envelopes_and_statuses_surface_their_codes() {
    let fx = fixture(&SCRIPTS);
    let failed = fx.client.subscribe(&Subscribe::default()).await;
    assert!(
        matches!(&failed, Err(Error::Failed { message, .. }) if message == "invalid_request"),
        "{failed:?}"
    );
    let unavailable = fx.client.name_room("1", "name").await;
    assert!(
        matches!(&unavailable, Err(Error::Status { status, code, .. }) if status.as_u16() == 503 && code == "alarm_store_unavailable"),
        "{unavailable:?}"
    );
    assert_eq!(fx.seen()[1].body, r#"{"room_id":"1","room_name":"name"}"#);
    fx.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn advance_confirms_rejects_or_forgets_targets() {
    let fx = fixture(&[(
        "/internal/alarm/settings",
        200,
        r#"{"success":true,"data":{"target_minutes":[10,3,1]}}"#,
    )]);
    assert!(
        matches!(fx.client.advance(10, later()).await, Advance::Confirmed(targets) if targets == [10, 3, 1])
    );
    assert_eq!(fx.client.target_minutes(), [10, 3, 1]);
    assert_eq!(fx.seen()[0].body, r#"{"minutes":10}"#);
    fx.stop().await;
    let rejecting = fixture(&[(
        "/internal/alarm/settings",
        400,
        r#"{"success":false,"error":"invalid_request","message":"bad"}"#,
    )]);
    rejecting.client.remember(vec![5, 3, 1]);
    assert!(matches!(
        rejecting.client.advance(0, later()).await,
        Advance::Rejected(_)
    ));
    assert_eq!(rejecting.client.target_minutes(), [5, 3, 1]);
    rejecting.stop().await;
    let unknown = fixture(&[(
        "/internal/alarm/settings",
        503,
        r#"{"success":false,"error":"alarm_store_unavailable"}"#,
    )]);
    unknown.client.remember(vec![5, 3, 1]);
    assert!(matches!(
        unknown.client.advance(7, later()).await,
        Advance::Unknown(_)
    ));
    assert_eq!(unknown.client.target_minutes(), Vec::<u16>::new());
    unknown.stop().await;
}

fn grade() -> EventGradeRequest {
    EventGradeRequest {
        room_id: "1".to_owned(),
        user_id: "2".to_owned(),
        region: GradeRegion::Jp,
        score: 3,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn event_grade_validates_the_region_and_window() {
    let fx = fixture(&[(
        "/internal/alarm/event-grade",
        200,
        r#"{"success":true,"data":{"status":"registered","region":"jp","event_type":"relay","ends_at":"2026-01-02T00:00:00Z","reveals_at":"2026-01-02T00:00:00Z"}}"#,
    )]);
    let registered = fx.client.event_grade(&grade()).await.expect("grade");
    assert!(matches!(
        registered,
        EventGradeResponse::Registered {
            region: GradeRegion::Jp,
            ..
        }
    ));
    let other = EventGradeRequest {
        region: GradeRegion::Us,
        ..grade()
    };
    assert!(matches!(
        fx.client.event_grade(&other).await,
        Err(Error::InvalidGradeResponse)
    ));
    let invalid = EventGradeRequest {
        score: 0,
        ..grade()
    };
    assert!(matches!(
        fx.client.event_grade(&invalid).await,
        Err(Error::InvalidGradeRequest)
    ));
    assert_eq!(
        fx.seen()[0].body,
        r#"{"room_id":"1","user_id":"2","region":"jp","score":3}"#
    );
    fx.stop().await;
}

#[test]
fn grade_responses_reject_unknown_fields_and_bad_windows() {
    let decode = |text: &str| EventGradeResponse::decode(text.as_bytes(), GradeRegion::Jp);
    assert!(decode(r#"{"success":true,"data":{"status":"unavailable","region":"jp"}}"#).is_some());
    for text in [
        r#"{"success":true,"data":{"status":"unavailable","region":"jp"},"x":1}"#,
        r#"{"success":false,"data":{"status":"unavailable","region":"jp"}}"#,
        r#"{"success":true,"data":{"status":"unavailable","region":"jp","event_type":"normal"}}"#,
        r#"{"success":true,"data":{"status":"registered","region":"jp","event_type":"normal","ends_at":"2026-01-02T00:00:00Z","reveals_at":"2026-01-01T00:00:00Z"}}"#,
        r#"{"success":true,"data":{"status":"registered","region":"jp","event_type":"other","ends_at":"2026-01-02T00:00:00Z","reveals_at":"2026-01-03T00:00:00Z"}}"#,
    ] {
        assert!(decode(text).is_none(), "{text}");
    }
}

#[test]
fn origins_must_be_bare_http_or_https() {
    for base in [
        "",
        "ftp://alarm",
        "https://user@alarm",
        "https://alarm/path",
        "https://alarm?x",
        "https://alarm#f",
    ] {
        assert!(
            matches!(super::origin(base), Err(Error::Origin(_))),
            "{base:?}"
        );
    }
    assert_eq!(
        super::origin(" https://alarm:8443/ ").expect("origin"),
        "https://alarm:8443"
    );
    let trust = Trust {
        ca_cert_file: std::path::Path::new("/nonexistent"),
        server_name: "alarm",
    };
    assert!(matches!(
        Client::connect("http://alarm", "", trust),
        Err(Error::Origin(_))
    ));
}

#[tokio::test]
async fn debug_output_hides_the_api_key() {
    let fx = fixture(&[]);
    let rendered = format!("{:?}", fx.client);
    assert!(!rendered.contains(KEY), "{rendered}");
    fx.stop().await;
}
