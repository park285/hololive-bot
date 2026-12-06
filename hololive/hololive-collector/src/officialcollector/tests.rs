use hololive_shared::contracts::sourceobservation::Provider;
use hololive_shared::useragent::KAKAOTALK_ANDROID;
use serde::Deserialize;

use super::mapper::video_id;
use super::{OfficialClient, OfficialRunner};
use crate::collection::{JobKind, JobRunner};
use crate::testkit::{Collect, Fixed, check_collect, http_client, run_input};

const GOLDEN: &str = include_str!("testdata/go.jsonl");
const BASE: &str = "https://schedule.hololive.tv";

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Row {
    Collect(Collect),
    WatchUrl(WatchUrl),
}

#[derive(Deserialize)]
struct WatchUrl {
    input: String,
    id: String,
}

fn rows() -> impl Iterator<Item = Row> {
    GOLDEN
        .lines()
        .map(|line| serde_json::from_str(line).expect("golden row"))
}

#[tokio::test]
async fn collect_results_match_go() {
    let mut checked = 0;
    for row in rows() {
        let Row::Collect(row) = row else { continue };
        let runner = OfficialRunner::new(Fixed::new(&row.body));
        check_collect(&row, runner.collect(&run_input(runner.job(), 2)).await);
        checked += 1;
    }
    assert_eq!(checked, 19);
}

#[test]
fn watch_urls_match_go() {
    let mut checked = 0;
    for row in rows() {
        let Row::WatchUrl(url) = row else { continue };
        let want = (!url.id.is_empty()).then_some(url.id);
        assert_eq!(video_id(&url.input), want, "{}", url.input);
        checked += 1;
    }
    assert_eq!(checked, 33);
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
    let body = rows()
        .find_map(|row| match row {
            Row::Collect(row) if row.case == "testdata success" => Some(row.body),
            _ => None,
        })
        .expect("golden case");
    let mut document: serde_json::Value = serde_json::from_str(&body).expect("document");
    document["dateGroupList"][0]["videoList"]
        .as_array_mut()
        .expect("video list")
        .reverse();
    let reversed = document.to_string();
    let mut payloads = Vec::new();
    for text in [body.as_str(), reversed.as_str()] {
        let runner = OfficialRunner::new(Fixed::new(text));
        let result = runner
            .collect(&run_input(runner.job(), 2))
            .await
            .expect("collect");
        payloads.push(result.output().observations()[0].payload.clone());
    }
    assert_eq!(payloads[0], payloads[1]);
}
