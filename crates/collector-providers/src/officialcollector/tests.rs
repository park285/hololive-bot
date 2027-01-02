use hololive_collector_core::collection::{JobKind, JobRunner};
use hololive_collector_core::testkit::{Fixed, http_client, run_input};
use hololive_model::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, MAX_SCHEDULE_COLLABO_TALENT_NAMES, Provider,
};
use hololive_shared::useragent::KAKAOTALK_ANDROID;

use super::mapper::parse_schedule_snapshot;
use super::{OfficialClient, OfficialRunner};

const BASE: &str = "https://schedule.hololive.tv";

const SAMPLE_SCHEDULE: &str = r#"{
  "dateGroupList": [
    {
      "videoList": [
        {
          "datetime": "2026/08/14 20:00:00",
          "isLive": false,
          "url": "https://www.youtube.com/watch?v=vidSched001",
          "title": "Evening stream",
          "name": "Host One",
          "collaboTalents": [{"name": "Guest A"}]
        },
        {
          "datetime": "2026/08/14 22:00:00",
          "isLive": true,
          "url": "https://www.youtube.com/watch?v=vidSched002",
          "title": "Late stream",
          "name": "Host Two",
          "collaboTalents": []
        }
      ]
    }
  ]
}"#;

#[tokio::test]
async fn valid_and_empty_official_schedules_collect_successfully() {
    for body in [
        SAMPLE_SCHEDULE,
        r#"{"dateGroupList":[]}"#,
        r#"{"dateGroupList":[{"videoList":[]}]}"#,
    ] {
        let runner = OfficialRunner::new(Fixed::new(body));
        let result = runner
            .collect(&run_input(runner.job(), 2))
            .await
            .unwrap_or_else(|error| panic!("{body}: {error}"));
        assert_eq!(result.output().observations().len(), 1);
    }
}

#[tokio::test]
async fn malformed_official_schedule_shapes_fail_with_parser_drift() {
    let malformed = [
        "[]",
        "null",
        "{}",
        r#"{"dateGroupList":null}"#,
        r#"{"dateGroupList":{}}"#,
        r#"{"dateGroupList":[1]}"#,
        r#"{"dateGroupList":[{}]}"#,
        r#"{"dateGroupList":[{"videoList":null}]}"#,
        r#"{"dateGroupList":[{"videoList":{}}]}"#,
        r#"{"dateGroupList":[{"videoList":[{"datetime":"bad","url":"https://www.youtube.com/watch?v=a1","title":"T","name":"Host"}]}]}"#,
        r#"{"dateGroupList":[{"videoList":[]},1]}"#,
    ];
    for body in malformed {
        let runner = OfficialRunner::new(Fixed::new(body));
        let error = runner
            .collect(&run_input(runner.job(), 2))
            .await
            .expect_err("malformed schedule");
        assert_eq!(
            (error.code(), error.class()),
            (CollectionErrorCode::ParserDrift, FailureClass::DataContract),
            "{body}"
        );
    }
}

#[test]
fn runner_reports_its_job() {
    let runner = OfficialRunner::new(Fixed::new("{}"));
    assert_eq!(runner.job(), JobKind::OfficialSchedule);
}

#[test]
fn client_builds_the_schedule_request() {
    let client =
        OfficialClient::new(http_client(Provider::HololiveOfficial), BASE, 64).expect("client");
    let request = client.request();
    assert_eq!(
        request.url.as_str(),
        "https://schedule.hololive.tv/api/list/2"
    );
    assert_eq!(request.action, "request official schedule");
    assert_eq!(request.headers["accept"], "application/json");
    assert_eq!(request.headers["user-agent"], KAKAOTALK_ANDROID);
    assert_eq!(request.secrets, [] as [&str; 0]);
    assert_eq!(request.max_body, 64);
}

#[test]
fn client_rejects_missing_configuration() {
    let zero = OfficialClient::new(http_client(Provider::HololiveOfficial), BASE, 0)
        .err()
        .expect("zero body limit");
    assert_eq!(
        zero.to_string(),
        "official schedule max response body must be positive"
    );
    assert!(
        OfficialClient::new(
            http_client(Provider::HololiveOfficial),
            "https://schedule.hololive.tv/api",
            64
        )
        .is_err()
    );
}

#[tokio::test]
async fn reordered_rows_publish_identical_payloads() {
    let mut document: serde_json::Value = serde_json::from_str(SAMPLE_SCHEDULE).expect("document");
    document["dateGroupList"][0]["videoList"]
        .as_array_mut()
        .expect("video list")
        .reverse();
    let reversed = document.to_string();
    let mut payloads = Vec::new();
    for text in [SAMPLE_SCHEDULE, reversed.as_str()] {
        let runner = OfficialRunner::new(Fixed::new(text));
        let result = runner
            .collect(&run_input(runner.job(), 2))
            .await
            .expect("collect");
        payloads.push(result.output().observations()[0].payload.clone());
    }
    assert_eq!(payloads[0], payloads[1]);
}

#[test]
fn rows_hosted_elsewhere_are_skipped_without_counting_as_dropped() {
    let body = br#"{"dateGroupList":[{"videoList":[
        {"datetime":"2026/08/14 20:00:00","url":"https://www.youtube.com/watch?v=a1","title":"T","name":"Host"},
        {"datetime":"2026/08/14 21:00:00","url":"https://www.twitch.tv/host","title":"T","name":"Host"},
        {"datetime":"2026/08/14 22:00:00","url":"","title":"T","name":"Host"},
        {"datetime":"bad","url":"https://www.youtube.com/watch?v=a2","title":"T","name":"Host"},
        {"datetime":"2026/08/14 23:00:00","url":"https://youtu.be/a3","title":"T","name":"Host"}
    ]}]}"#;
    let document = super::JsonDocument::parse(bytes::Bytes::from_static(body)).expect("document");
    let parsed = parse_schedule_snapshot(&document).expect("snapshot");
    assert_eq!(
        (parsed.snapshot.items.len(), parsed.rows, parsed.dropped),
        (1, 5, 2)
    );
}

#[test]
fn borrowed_official_rows_keep_object_shape_and_null_defaults() {
    let body = br#"{"dateGroupList":[{"videoList":[
        [],
        {"datetime":"2026/08/14 22:00:00","url":"https://www.youtube.com/watch?v=ok","title":"T","isLive":null,"name":"Host","collaboTalents":null}
    ]}]}"#;
    let document =
        super::JsonDocument::parse(bytes::Bytes::from_static(body)).expect("valid syntax");
    let parsed = parse_schedule_snapshot(&document).expect("one valid row");
    assert!(!parsed.snapshot.items[0].is_live);
    assert_eq!(
        parsed.snapshot.items[0].collabo_talent_names,
        Vec::<String>::new()
    );
    assert_eq!(
        (parsed.snapshot.items.len(), parsed.rows, parsed.dropped),
        (1, 2, 1)
    );
}

#[test]
fn a_row_with_guests_beyond_the_contract_limit_is_kept() {
    let guests: Vec<String> = (0..=MAX_SCHEDULE_COLLABO_TALENT_NAMES)
        .map(|index| format!("Guest {index}"))
        .collect();
    let talents: Vec<_> = guests
        .iter()
        .map(|name| serde_json::json!({ "name": name }))
        .collect();
    let body = serde_json::json!({"dateGroupList": [{"videoList": [{
        "datetime": "2026/08/14 20:00:00",
        "url": "https://www.youtube.com/watch?v=big",
        "title": "Event",
        "name": "Host",
        "collaboTalents": talents
    }]}]});
    let document = super::JsonDocument::parse(body.to_string().into()).expect("document");
    let parsed = parse_schedule_snapshot(&document).expect("snapshot");
    assert_eq!(
        parsed.snapshot.items[0].collabo_talent_names,
        guests[..MAX_SCHEDULE_COLLABO_TALENT_NAMES]
    );
    assert_eq!(parsed.dropped, 0);
}
