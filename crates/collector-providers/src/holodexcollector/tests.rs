use std::collections::BTreeSet;

use hololive_collector_core::collection::{JobKind, JobRunner};
use hololive_collector_core::testkit::{Fixed, http_client, observed, run_input};
use hololive_model::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, MAX_SCHEDULE_COLLABO_TALENT_NAMES, Provider, ScheduleItemV1,
    ScheduleSnapshotV1, normalize_https_url,
};
use hololive_shared::useragent::KAKAOTALK_ANDROID;

use super::mapper::{parse_live_rows, schedule_payload};
use super::{HolodexClient, HolodexRunner};

const BASE: &str = "https://holodex.net/api/v2";

const SAMPLE_LIVE: &str = r#"[
  {
    "id": "vidLive01",
    "title": "Live now",
    "topic_id": "minecraft",
    "thumbnail": "https://i.ytimg.com/vi/vidLive01/hqdefault.jpg",
    "status": "live",
    "start_scheduled": "2026-08-14T01:00:00.000Z",
    "start_actual": "2026-08-14T01:01:00.000Z",
    "live_viewers": 1200,
    "channel": {
      "id": "UC1",
      "name": "Channel One",
      "photo": "https://yt3.googleusercontent.com/uc1=s88"
    }
  },
  {
    "id": "vidUp02",
    "title": "Upcoming stream",
    "status": "upcoming",
    "start_scheduled": "2026-08-14T05:00:00.000Z",
    "channel": {
      "id": "UC2",
      "name": "Channel Two",
      "photo": "https://yt3.googleusercontent.com/uc2=s88"
    }
  }
]"#;

fn runner(job: &str, body: &str) -> HolodexRunner<Fixed> {
    let client = Fixed::new(body);
    match job {
        "holodex_live" => HolodexRunner::live(client),
        "holodex_metadata" => HolodexRunner::metadata(client),
        "holodex_schedule" => HolodexRunner::schedule(client),
        other => panic!("unknown job {other}"),
    }
}

async fn payloads(job: &str, body: &str) -> Vec<String> {
    let runner = runner(job, body);
    let result = runner
        .collect(&run_input(runner.job(), 2))
        .await
        .expect("collect");
    observed(&result)
        .into_iter()
        .map(|envelope| envelope.payload)
        .collect()
}

#[tokio::test]
async fn empty_and_malformed_responses_behave_consistently_across_jobs() {
    for body in ["[]", "  [ ]  "] {
        for job in ["holodex_live", "holodex_metadata", "holodex_schedule"] {
            let runner = runner(job, body);
            assert!(
                runner.collect(&run_input(runner.job(), 2)).await.is_ok(),
                "{job} {body:?}"
            );
        }
    }

    let malformed = [
        "{}",
        "null",
        "\"text\"",
        "[1, true, null]",
        r#"[{"id":"","channel":{"id":"UC1"}}]"#,
    ];
    for body in malformed {
        for job in ["holodex_live", "holodex_metadata", "holodex_schedule"] {
            let runner = runner(job, body);
            let error = runner
                .collect(&run_input(runner.job(), 2))
                .await
                .expect_err("malformed");
            assert_eq!(
                (error.code(), error.class()),
                (CollectionErrorCode::ParserDrift, FailureClass::DataContract),
                "{job} {body}"
            );
        }
    }
}

#[tokio::test]
async fn photo_conflicts_fail_metadata_only_for_rostered_channels() {
    let in_roster = r#"[
      {"id":"v1","title":"A","status":"live","start_scheduled":"2026-08-14T01:00:00Z","channel":{"id":"UC1","name":"One","photo":"https://yt3.googleusercontent.com/a"}},
      {"id":"v2","title":"B","status":"live","start_scheduled":"2026-08-14T02:00:00Z","channel":{"id":"UC1","name":"One","photo":"https://yt3.googleusercontent.com/b"}}
    ]"#;
    let error = runner("holodex_metadata", in_roster)
        .collect(&run_input(JobKind::HolodexMetadata, 2))
        .await
        .expect_err("rostered photo conflict");
    assert_eq!(error.code(), CollectionErrorCode::ParserDrift);
    assert_ne!(
        payloads("holodex_live", in_roster).await,
        Vec::<String>::new()
    );
    assert_ne!(
        payloads("holodex_schedule", in_roster).await,
        Vec::<String>::new()
    );

    let outside_roster = in_roster.replace("\"UC1\"", "\"UC_OUTSIDE\"");
    for job in ["holodex_live", "holodex_metadata", "holodex_schedule"] {
        let runner = runner(job, &outside_roster);
        assert!(
            runner.collect(&run_input(runner.job(), 2)).await.is_ok(),
            "{job}"
        );
    }
}

#[test]
fn normalize_https_url_validates_scheme_host_userinfo_and_length() {
    assert_eq!(
        normalize_https_url("https://i.ytimg.com/vi/a/hqdefault.jpg"),
        Some("https://i.ytimg.com/vi/a/hqdefault.jpg".to_owned())
    );
    assert_eq!(
        normalize_https_url("HTTPS://i.ytimg.com/vi/a/hqdefault.jpg"),
        Some("https://i.ytimg.com/vi/a/hqdefault.jpg".to_owned())
    );
    let oversized = format!("https://i.ytimg.com/{}", "a".repeat(2040));
    for rejected in [
        "",
        "http://i.ytimg.com/a.jpg",
        "ftp://i.ytimg.com/a.jpg",
        "https://user:pass@i.ytimg.com/a.jpg",
        "https:///missing-host",
        "https://:443/missing-host",
        "https://i.ytimg.com/a\tb",
        oversized.as_str(),
    ] {
        assert_eq!(normalize_https_url(rejected), None, "{rejected}");
    }
}

#[tokio::test]
async fn oversized_media_urls_are_dropped_instead_of_failing_the_batch() {
    let huge = format!("https://i.ytimg.com/{}", "a".repeat(2100));
    let body = format!(
        r#"[{{"id":"s2","title":"Stream","status":"live","start_scheduled":"2026-08-14T01:00:00Z","thumbnail":"{huge}","channel":{{"id":"UC1","name":"One","photo":"{huge}"}}}}]"#
    );
    let live = payloads("holodex_live", &body).await;
    assert_eq!(live.len(), 1);
    assert!(live[0].contains(r#""video_id":"s2""#), "{}", live[0]);
    assert!(!live[0].contains("thumbnail_url"), "{}", live[0]);
    assert_eq!(
        payloads("holodex_metadata", &body).await,
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn padded_video_ids_are_trimmed() {
    let body = r#"[{"id":"  p1  ","title":"Stream","status":"live","start_scheduled":"2026-08-14T01:00:00Z","channel":{"id":"UC1","name":"One"}}]"#;
    let live = payloads("holodex_live", body).await;
    assert_eq!(live.len(), 1);
    assert!(live[0].contains(r#""video_id":"p1""#), "{}", live[0]);
}

#[tokio::test]
async fn live_generation_is_checked_without_rows() {
    let runner = HolodexRunner::live(Fixed::new("[]"));
    let error = runner
        .collect(&run_input(JobKind::HolodexLive, 1))
        .await
        .expect_err("unsupported live generation");
    assert!(error.to_string().contains("generation 1"), "{error}");
    let metadata = HolodexRunner::metadata(Fixed::new("[]"));
    let result = metadata
        .collect(&run_input(JobKind::HolodexMetadata, 1))
        .await
        .expect("metadata does not emit live snapshots");
    assert!(result.output().is_empty());
}

#[test]
fn runners_report_their_jobs() {
    let fixed = || Fixed::new("[]");
    assert_eq!(HolodexRunner::live(fixed()).job(), JobKind::HolodexLive);
    assert_eq!(
        HolodexRunner::metadata(fixed()).job(),
        JobKind::HolodexMetadata
    );
    assert_eq!(
        HolodexRunner::schedule(fixed()).job(),
        JobKind::HolodexSchedule
    );
}

fn assert_live_headers(headers: &http::HeaderMap) {
    assert_eq!(headers["x-apikey"], "key");
    assert!(headers["x-apikey"].is_sensitive());
    assert_eq!(headers["accept"], "application/json");
    assert_eq!(headers["user-agent"], KAKAOTALK_ANDROID);
}

#[test]
fn client_builds_the_live_request() {
    let client =
        HolodexClient::new(http_client(Provider::Holodex), BASE, "  key  ", 64).expect("client");
    assert_eq!(
        client.endpoint(false).as_str(),
        "https://holodex.net/api/v2/live?org=Hololive&status=live%2Cupcoming&include=mentions"
    );
    let secrets = ["key"];
    let request = client.request(&secrets, true).expect("request");
    assert_eq!(request.action, "request holodex live");
    assert_eq!(
        request.url.as_str(),
        "https://holodex.net/api/v2/live?org=Hololive&status=live%2Cupcoming&include=mentions%2Cdescription"
    );
    assert_eq!(request.secrets, ["key"]);
    assert_eq!(request.max_body, 64);
    assert_live_headers(&request.headers);
}

#[test]
fn client_rejects_missing_configuration() {
    let missing =
        HolodexClient::new(http_client(Provider::Holodex), BASE, " ", 64).expect("client");
    let error = missing.headers().expect_err("missing key");
    assert_eq!(error.to_string(), "holodex api key is not configured");
    let zero = HolodexClient::new(http_client(Provider::Holodex), BASE, "key", 0)
        .err()
        .expect("zero body limit");
    assert_eq!(
        zero.to_string(),
        "holodex max response body must be positive"
    );
    assert!(
        HolodexClient::new(
            http_client(Provider::Holodex),
            "http://holodex.net/api/v2",
            "key",
            64
        )
        .is_err()
    );
}

#[tokio::test]
async fn reordered_rows_publish_identical_payloads() {
    let mut rows: Vec<serde_json::Value> = serde_json::from_str(SAMPLE_LIVE).expect("rows");
    rows.reverse();
    let reversed = serde_json::to_string(&rows).expect("reversed body");
    for job in ["holodex_live", "holodex_metadata", "holodex_schedule"] {
        let forward = payloads(job, SAMPLE_LIVE).await;
        assert!(!forward.is_empty(), "{job}");
        assert_eq!(forward, payloads(job, &reversed).await, "{job}");
    }
}

#[tokio::test]
async fn lenient_timestamps_drop_only_their_rows() {
    let body = r#"[
      {"id":"t1","title":"A","status":"live","start_scheduled":"2026-08-14 01:00:00Z","channel":{"id":"UC1","name":"One"}},
      {"id":"t2","title":"B","status":"live","start_scheduled":"2026-08-14T1:00:00Z","channel":{"id":"UC1","name":"One"}},
      {"id":"t3","title":"C","status":"live","start_scheduled":"2026-08-14t01:00:00Z","channel":{"id":"UC1","name":"One"}},
      {"id":"t4","title":"D","status":"live","start_scheduled":"2026-08-14T01:00:00+0900","channel":{"id":"UC1","name":"One"}},
      {"id":"t5","title":"E","status":"live","start_scheduled":"2026-08-14T01:00:00Z","channel":{"id":"UC1","name":"One"}}
    ]"#;
    for job in ["holodex_live", "holodex_schedule"] {
        let payloads = payloads(job, body).await;
        assert_eq!(payloads.len(), 1, "{job}");
        assert!(
            payloads[0].contains(r#""video_id":"t5""#),
            "{}",
            payloads[0]
        );
        for dropped in ["t1", "t2", "t3", "t4"] {
            let id = format!(r#""video_id":"{dropped}""#);
            assert!(!payloads[0].contains(&id), "{job} kept {dropped}");
        }
    }
}

const MENTIONED: &str = r#"[
  {"id":"m1","title":"Collab","status":"upcoming","start_scheduled":"2026-08-14T05:00:00Z","channel":{"id":"UC1","name":"One"},
   "mentions":[{"id":"UC_A","org":"Hololive"},{"id":"UC_OUTSIDE","org":"Nijisanji"},{"id":"UC1"},{"id":" UC2 ","english_name":null},{"id":"UC_A"},{"id":null},{"id":"  "},{"name":"no id"}]},
  {"id":"m2","title":"Solo","status":"upcoming","start_scheduled":"2026-08-14T06:00:00Z","channel":{"id":"UC2","name":"Two"},"mentions":null}
]"#;

fn schedule_guests(payload: &str) -> Vec<ScheduleItemV1> {
    serde_json::from_str::<ScheduleSnapshotV1>(payload)
        .expect("schedule payload")
        .items
}

#[tokio::test]
async fn schedule_items_name_rostered_mentions_as_guest_channels() {
    let schedule = payloads("holodex_schedule", MENTIONED).await;
    assert_eq!(schedule.len(), 1);
    assert_eq!(
        schedule_guests(&schedule[0])
            .into_iter()
            .map(|item| (item.video_id, item.collabo_talent_names))
            .collect::<Vec<_>>(),
        [
            ("m1".to_owned(), vec!["UC2".to_owned(), "UC_A".to_owned()]),
            ("m2".to_owned(), Vec::new()),
        ]
    );
    let live = payloads("holodex_live", MENTIONED).await;
    assert_eq!(live.len(), 2);
    assert!(
        live.iter().all(|payload| !payload.contains("UC_A")),
        "{live:?}"
    );
}

#[tokio::test]
async fn only_schedule_carries_the_description_even_without_mentions() {
    let body = SAMPLE_LIVE.replace(
        "\"title\": \"Upcoming stream\",",
        r#""title":"Upcoming stream","description":"同期枠\n本日おやすみ　@OtonoseKanade","#,
    );
    let payload = payloads("holodex_schedule", &body).await;
    let guests = schedule_guests(&payload[0]);
    assert_eq!(
        guests[1].description,
        "同期枠\n本日おやすみ　@OtonoseKanade"
    );
    assert_eq!(guests[0].description, "");
    assert!(
        payloads("holodex_live", &body)
            .await
            .iter()
            .all(|p| !p.contains("OtonoseKanade"))
    );
}

#[test]
fn schedule_guests_stop_at_the_contract_limit() {
    let mentions: Vec<String> = (0..40)
        .map(|index| format!(r#"{{"id":"UC_G{index:02}"}}"#))
        .collect();
    let body = format!(
        r#"[{{"id":"big","title":"Event","status":"upcoming","start_scheduled":"2026-08-14T05:00:00Z","channel":{{"id":"UC1"}},"mentions":[{}]}}]"#,
        mentions.join(",")
    );
    let document = super::JsonDocument::parse(body.into()).expect("document");
    let rows = parse_live_rows(&document).expect("rows");
    let guests: Vec<String> = (0..40).map(|index| format!("UC_G{index:02}")).collect();
    let allowed: BTreeSet<&str> = guests.iter().map(String::as_str).chain(["UC1"]).collect();
    let snapshot = schedule_payload(&rows, &allowed);
    assert_eq!(
        snapshot.items[0].collabo_talent_names,
        guests[..MAX_SCHEDULE_COLLABO_TALENT_NAMES]
    );
}

#[test]
fn a_document_rejects_duplicate_keys_before_ignoring_unusable_rows() {
    let bytes = bytes::Bytes::from_static(
        br#"[{"id":"a","status":"live","channel_id":"UC1"},{"id":"ignored","i\u0064":"also"}]"#,
    );
    assert!(super::JsonDocument::parse(bytes).is_none());
}

#[test]
fn mixed_live_rows_still_skip_invalid_shapes_and_default_nulls() {
    let bytes = bytes::Bytes::from_static(
        br#"[[],{"id":"a","status":"live","channel_id":"UC1","title":null,"channel":null}]"#,
    );
    let document = super::JsonDocument::parse(bytes).expect("valid syntax");
    let parsed = parse_live_rows(&document).expect("one valid row");
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].channel_id, "UC1");
}
