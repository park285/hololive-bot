use hololive_shared::contracts::sourceobservation::{Provider, normalize_https_url};
use hololive_shared::useragent::KAKAOTALK_ANDROID;
use serde::Deserialize;

use super::{HolodexClient, HolodexRunner};
use crate::collection::{JobKind, JobRunner};
use crate::testkit::{Collect, Fixed, check_collect, http_client, observed, run_input};

const GOLDEN: &str = include_str!("testdata/go.jsonl");
const MAX_URL_BYTES: usize = 2048;
const BASE: &str = "https://holodex.net/api/v2";
const INTENDED: [(&str, &str); 5] = [
    ("holodex_live", "array shapes"),
    ("holodex_metadata", "array shapes"),
    ("holodex_live", "padded id"),
    ("holodex_live", "lenient times"),
    ("holodex_schedule", "lenient times"),
];

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Row {
    Collect(Collect),
    MediaUrl(MediaUrl),
}

#[derive(Deserialize)]
struct MediaUrl {
    input: String,
    output: String,
    ok: bool,
}

fn rows() -> impl Iterator<Item = Row> {
    GOLDEN
        .lines()
        .map(|line| serde_json::from_str(line).expect("golden row"))
}

fn runner(job: &str, body: &str) -> HolodexRunner<Fixed> {
    let client = Fixed::new(body);
    match job {
        "holodex_live" => HolodexRunner::live(client),
        "holodex_metadata" => HolodexRunner::metadata(client),
        "holodex_schedule" => HolodexRunner::schedule(client),
        other => panic!("unknown job {other}"),
    }
}

fn golden_body(job: &str, case: &str) -> String {
    rows()
        .find_map(|row| match row {
            Row::Collect(row) if row.job == job && row.case == case => Some(row.body),
            _ => None,
        })
        .expect("golden case")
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
async fn collect_results_match_go() {
    let mut checked = 0;
    for row in rows() {
        let Row::Collect(row) = row else { continue };
        if INTENDED.contains(&(row.job.as_str(), row.case.as_str())) {
            continue;
        }
        let runner = runner(&row.job, &row.body);
        check_collect(&row, runner.collect(&run_input(runner.job(), 2)).await);
        checked += 1;
    }
    assert_eq!(checked, 43);
}

#[test]
fn media_urls_match_go_within_the_contract_length() {
    let mut checked = 0;
    for row in rows() {
        let Row::MediaUrl(url) = row else { continue };
        let want = (url.ok && url.output.len() <= MAX_URL_BYTES).then_some(url.output);
        assert_eq!(normalize_https_url(&url.input), want, "{}", url.input);
        checked += 1;
    }
    assert_eq!(checked, 56);
}

#[tokio::test]
async fn oversized_media_urls_are_dropped_instead_of_failing_the_batch() {
    let body = golden_body("holodex_live", "array shapes");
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
    let body = golden_body("holodex_live", "padded id");
    let live = payloads("holodex_live", &body).await;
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
        client.endpoint().as_str(),
        "https://holodex.net/api/v2/live?org=Hololive&status=live%2Cupcoming"
    );
    let secrets = ["key"];
    let request = client.request(&secrets).expect("request");
    assert_eq!(request.action, "request holodex live");
    assert_eq!(request.url, client.endpoint());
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
    let body = golden_body("holodex_live", "testdata live");
    let mut rows: Vec<serde_json::Value> = serde_json::from_str(&body).expect("rows");
    rows.reverse();
    let reversed = serde_json::to_string(&rows).expect("reversed body");
    for job in ["holodex_live", "holodex_metadata", "holodex_schedule"] {
        assert_eq!(
            payloads(job, &body).await,
            payloads(job, &reversed).await,
            "{job}"
        );
    }
}

#[tokio::test]
async fn lenient_go_timestamps_drop_only_their_rows() {
    let body = golden_body("holodex_live", "lenient times");
    for job in ["holodex_live", "holodex_schedule"] {
        let payloads = payloads(job, &body).await;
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
