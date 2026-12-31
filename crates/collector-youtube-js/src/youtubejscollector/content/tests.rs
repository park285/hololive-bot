use std::collections::{BTreeMap, BTreeSet};
use std::future::{Future, pending, ready};
use std::sync::Mutex;
use std::time::Duration;

use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::{
    CollectResult, CursorReader, JobKind, JobRunner, RunInput,
};
use hololive_collector_core::testkit::{Failure, Observed, observed};
use hololive_model::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, ObservationKind as Kind, Provider,
};
use serde::Deserialize;
use serde_json::Value;
use tokio::time::Instant;

use super::ContentRunner;
use crate::protocol::decode_success;
use crate::youtubejscollector::testkit::{Fail, Generations, input_with, wire};
use crate::youtubejscollector::{ContentClient, VideoLiveCheckClient};
use crate::{ContentRequest, ContentResult, VideoLiveCheckRequest, VideoLiveCheckResult};

const CURSOR_GOLDEN: &str = include_str!("testdata/cursor.jsonl");
const SUBJECT: &str = "UC_TEST";

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Poll {
    videos: String,
    shorts: String,
    videos_error: Option<Fail>,
    shorts_error: Option<Fail>,
    checks: Option<BTreeMap<String, String>>,
    check_errors: Option<BTreeMap<String, Fail>>,
    cursor: String,
    disabled: Option<Vec<String>>,
    video_generation: i64,
}

#[derive(Deserialize)]
struct Recorded {
    requests: Option<Vec<Value>>,
    prior: Option<String>,
    error: Option<Failure>,
    envelopes: Option<Vec<Observed>>,
    cursors: Option<Vec<String>>,
    kind: Option<String>,
    failed_kinds: Option<Vec<String>>,
    cause: Option<Fail>,
}

#[derive(Deserialize)]
struct Scenario {
    name: String,
    input: Vec<Poll>,
    polls: Vec<Recorded>,
}

#[derive(Default)]
struct Fake {
    poll: Poll,
    blocked: BTreeSet<String>,
    requests: Mutex<Vec<Value>>,
}

fn failure(fail: &Fail) -> CollectError {
    let code = CollectionErrorCode::ALL
        .into_iter()
        .find(|code| code.as_str() == fail.code)
        .expect("code");
    let class = FailureClass::ALL
        .into_iter()
        .find(|class| class.into_str() == fail.class)
        .expect("class");
    CollectError::new(code, class, "fake helper failure")
}

fn unknown_check(video_id: &str) -> String {
    format!(
        r#"{{"protocol_version":1,"video_id":"{video_id}","channel_id":"","identity_confirmed":false,"availability":"UNKNOWN","method":"unknown","unknown_reason":"identity_missing"}}"#
    )
}

impl Fake {
    fn record(&self, request: Value) {
        self.requests.lock().expect("requests").push(request);
    }

    fn content(&self, request: &ContentRequest) -> Result<ContentResult, CollectError> {
        self.record(wire(request));
        let shorts = wire(request)["kind"] == "shorts";
        let (body, fail) = if shorts {
            (&self.poll.shorts, &self.poll.shorts_error)
        } else {
            (&self.poll.videos, &self.poll.videos_error)
        };
        fail.as_ref().map_or_else(
            || decode_success(body.as_bytes()),
            |fail| Err(failure(fail)),
        )
    }

    fn check(&self, video_id: &str) -> Result<VideoLiveCheckResult, CollectError> {
        if let Some(fail) = self
            .poll
            .check_errors
            .as_ref()
            .and_then(|errors| errors.get(video_id))
        {
            return Err(failure(fail));
        }
        let body = self
            .poll
            .checks
            .as_ref()
            .and_then(|checks| checks.get(video_id).cloned())
            .unwrap_or_else(|| unknown_check(video_id));
        decode_success(body.as_bytes())
    }

    fn calls(&self) -> Vec<String> {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .filter_map(|request| request["video_id"].as_str().map(str::to_owned))
            .collect()
    }

    fn tabs(&self) -> Vec<String> {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .filter_map(|request| request["kind"].as_str().map(str::to_owned))
            .collect()
    }
}

impl ContentClient for &Fake {
    fn fetch_content(
        &self,
        request: &ContentRequest,
    ) -> impl Future<Output = Result<ContentResult, CollectError>> + Send {
        ready(self.content(request))
    }
}

impl VideoLiveCheckClient for &Fake {
    fn fetch_video_live_check(
        &self,
        request: &VideoLiveCheckRequest,
    ) -> impl Future<Output = Result<VideoLiveCheckResult, CollectError>> + Send {
        self.record(wire(request));
        let blocked = self.blocked.contains(&request.video_id);
        let answer = self.check(&request.video_id);
        async move {
            if blocked {
                pending::<()>().await;
            }
            answer
        }
    }
}

struct Prior(Option<String>);

impl CursorReader for Prior {
    fn latest_checkpoint_cursor(
        &self,
        provider: Provider,
        kind: Kind,
        subject: &str,
    ) -> impl Future<Output = Result<Option<String>, CollectError>> + Send {
        assert_eq!(
            (provider, kind, subject),
            (Provider::YouTubeJs, Kind::VideoList, SUBJECT)
        );
        ready(Ok(self.0.clone()))
    }
}

fn run_input(poll: &Poll) -> RunInput {
    let generations = Generations {
        live: 0,
        video_list: poll.video_generation,
    };
    let disabled = poll.disabled.clone().unwrap_or_default();
    input_with(JobKind::YoutubejsContent, SUBJECT, generations, &disabled)
}

fn time_key(text: &str) -> Option<(usize, &'static str)> {
    ["\"checked_at\":\"", "\"attempted_at\":\""]
        .into_iter()
        .filter_map(|key| text.find(key).map(|index| (index, key)))
        .min_by_key(|(index, _)| *index)
}

fn mask(text: &str, prior: &str) -> String {
    let mut masked = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((index, key)) = time_key(rest) {
        let start = index + key.len();
        masked.push_str(&rest[..start]);
        let tail = &rest[start..];
        let end = tail.find('"').expect("closing quote");
        let value = &tail[..end];
        let kept = prior.contains(&format!("\"{value}\""));
        masked.push_str(if kept { value } else { "NOW" });
        rest = &tail[end..];
    }
    masked.push_str(rest);
    masked
}

fn check_result(name: &str, prior: &str, want: &Recorded, result: &CollectResult) {
    let mut envelopes = observed(result);
    for envelope in &mut envelopes {
        envelope.payload = mask(&envelope.payload, prior);
    }
    assert_eq!(Some(&envelopes), want.envelopes.as_ref(), "{name}");
    let cursors: Vec<String> = (0..result.output().len())
        .map(|index| mask(result.output().cursor(index).unwrap_or_default(), prior))
        .collect();
    assert_eq!(Some(&cursors), want.cursors.as_ref(), "{name}");
    assert_eq!(
        Some(result.kind().into_str()),
        want.kind.as_deref(),
        "{name}"
    );
    let partial = result.partial_failure();
    let failed = partial.map(|failure| {
        failure
            .failed_kinds()
            .iter()
            .map(|kind| kind.as_str().to_owned())
            .collect::<Vec<_>>()
    });
    assert_eq!(failed, want.failed_kinds, "{name}");
    let cause = partial.map(|failure| {
        let cause = failure.cause();
        (
            cause.code().as_str().to_owned(),
            cause.class().into_str().to_owned(),
        )
    });
    let want_cause = want
        .cause
        .as_ref()
        .map(|cause| (cause.code.clone(), cause.class.clone()));
    assert_eq!(cause, want_cause, "{name}");
}

fn check_error(name: &str, want: Option<&Failure>, error: &CollectError) {
    let want = want.unwrap_or_else(|| panic!("{name}: unexpected error {error}"));
    assert_eq!(error.code().as_str(), want.code, "{name}");
    assert_eq!(error.class().into_str(), want.class, "{name}");
    let text = error.to_string();
    let head = text.split(": ").next().unwrap_or_default();
    assert!(
        want.message.contains(head),
        "{name}: {text} / {}",
        want.message
    );
}

fn prior_of(poll: &Poll, recorded: &Recorded) -> Option<String> {
    recorded.prior.clone().or_else(|| {
        let literal = !matches!(poll.cursor.as_str(), "" | "none" | "carry" | "same");
        literal.then(|| poll.cursor.clone())
    })
}

async fn replay(scenario: Scenario) {
    for (index, (poll, want)) in scenario.input.iter().zip(&scenario.polls).enumerate() {
        let name = format!("{} poll {index}", scenario.name);
        let prior = prior_of(poll, want);
        let fake = Fake {
            poll: poll.clone(),
            ..Fake::default()
        };
        let runner = ContentRunner::new(&fake, Prior(prior.clone()), Duration::ZERO);
        let got = runner.collect(&run_input(poll)).await;
        let requests = fake.requests.into_inner().expect("requests");
        assert_eq!(
            requests,
            want.requests.clone().unwrap_or_default(),
            "{name}"
        );
        match got {
            Ok(result) => {
                assert!(want.error.is_none(), "{name}: missing error");
                check_result(&name, prior.as_deref().unwrap_or_default(), want, &result);
            }
            Err(error) => check_error(&name, want.error.as_ref(), &error),
        }
    }
}

fn scenarios(golden: &str) -> impl Iterator<Item = Scenario> {
    golden
        .lines()
        .map(|line| serde_json::from_str(line).expect("scenario"))
}

#[tokio::test]
async fn cursor_scenarios_preserve_fairness_and_bounds() {
    let mut count = 0;
    for scenario in scenarios(CURSOR_GOLDEN) {
        replay(scenario).await;
        count += 1;
    }
    assert_eq!(count, 4);
}

fn list(ids: &[&str]) -> String {
    let items: Vec<Value> = ids
        .iter()
        .map(|id| serde_json::json!({"video_id": id, "channel_id": SUBJECT, "title": id}))
        .collect();
    serde_json::json!({
        "protocol_version": 1, "items": items, "page_count": 1, "exhausted": true,
        "continuity": "CONTIGUOUS", "termination_reason": "exhausted"
    })
    .to_string()
}

fn published(id: &str) -> String {
    serde_json::json!({
        "protocol_version": 1, "video_id": id, "channel_id": SUBJECT, "identity_confirmed": true,
        "is_live": false, "is_upcoming": false, "is_live_content": false, "is_private": false,
        "published_at": "2026-08-14T00:30:00Z", "availability": "PUBLIC", "method": "player_public"
    })
    .to_string()
}

#[tokio::test]
async fn content_runner_degrades_transient_enrichment_errors_and_fails_configuration_errors() {
    let poll = Poll {
        videos: list(&["v1", "v2"]),
        shorts: list(&["s1"]),
        checks: Some(BTreeMap::from([("v1".to_owned(), published("v1"))])),
        check_errors: Some(BTreeMap::from([(
            "v2".to_owned(),
            Fail {
                code: "collection_timeout".to_owned(),
                class: "TIMEOUT".to_owned(),
            },
        )])),
        ..Poll::default()
    };
    let fake = Fake {
        poll: poll.clone(),
        ..Fake::default()
    };
    let result = ContentRunner::new(&fake, Prior(None), Duration::ZERO)
        .collect(&run_input(&poll))
        .await
        .expect("enrichment timeout degrades");
    assert_eq!(result.output().observations().len(), 2);
    assert_eq!(fake.tabs(), ["videos", "shorts"]);
    assert_eq!(fake.calls(), ["v1", "v2"]);
    assert!(
        result.output().observations()[0]
            .payload
            .contains("\"PUBLISHED\"")
    );
}

#[tokio::test]
async fn content_runner_propagates_non_degradable_enrichment_errors() {
    let non_degradable = Poll {
        videos: list(&["v1"]),
        shorts: list(&["s1"]),
        check_errors: Some(BTreeMap::from([(
            "v1".to_owned(),
            Fail {
                code: "configuration_error".to_owned(),
                class: "CONFIGURATION".to_owned(),
            },
        )])),
        ..Poll::default()
    };
    let err = ContentRunner::new(
        &Fake {
            poll: non_degradable.clone(),
            ..Fake::default()
        },
        Prior(None),
        Duration::ZERO,
    )
    .collect(&run_input(&non_degradable))
    .await
    .expect_err("non-degradable enrichment failure");
    assert_eq!(err.code(), CollectionErrorCode::Configuration);
}

#[tokio::test]
async fn content_runner_reports_partial_tab_failures_and_skips_disabled_tabs() {
    let shorts_timeout = Poll {
        videos: list(&["v1"]),
        shorts_error: Some(Fail {
            code: "collection_timeout".to_owned(),
            class: "TIMEOUT".to_owned(),
        }),
        checks: Some(BTreeMap::from([("v1".to_owned(), published("v1"))])),
        ..Poll::default()
    };
    let partial = ContentRunner::new(
        &Fake {
            poll: shorts_timeout.clone(),
            ..Fake::default()
        },
        Prior(None),
        Duration::ZERO,
    )
    .collect(&run_input(&shorts_timeout))
    .await
    .expect("shorts timeout is partial");
    assert_eq!(partial.output().observations().len(), 1);
    assert_eq!(
        partial
            .partial_failure()
            .expect("partial failure")
            .failed_kinds(),
        &[Kind::ShortsList]
    );

    let both_disabled = Poll {
        disabled: Some(vec!["video_list".to_owned(), "shorts_list".to_owned()]),
        ..Poll::default()
    };
    let idle_fake = Fake {
        poll: both_disabled.clone(),
        ..Fake::default()
    };
    let empty = ContentRunner::new(&idle_fake, Prior(None), Duration::ZERO)
        .collect(&run_input(&both_disabled))
        .await
        .expect("nothing enabled");
    assert!(empty.output().is_empty());
    assert_eq!(idle_fake.tabs(), Vec::<String>::new());
}

#[tokio::test]
async fn content_runner_rejects_unsupported_generation_and_unreadable_cursor() {
    let bad_gen = Poll {
        videos: list(&["v1"]),
        shorts: list(&["s1"]),
        video_generation: 1,
        ..Poll::default()
    };
    let err = ContentRunner::new(
        &Fake {
            poll: bad_gen.clone(),
            ..Fake::default()
        },
        Prior(None),
        Duration::ZERO,
    )
    .collect(&run_input(&bad_gen))
    .await
    .expect_err("generation 1 rejected");
    assert_eq!(err.code(), CollectionErrorCode::Configuration);

    let bad_cursor = Poll {
        videos: list(&["v1"]),
        shorts: list(&["s1"]),
        checks: Some(BTreeMap::from([("v1".to_owned(), published("v1"))])),
        ..Poll::default()
    };
    let err = ContentRunner::new(
        &Fake {
            poll: bad_cursor.clone(),
            ..Fake::default()
        },
        Prior(Some("not-json".to_owned())),
        Duration::ZERO,
    )
    .collect(&run_input(&bad_cursor))
    .await
    .expect_err("unreadable cursor fails closed");
    assert_eq!(err.code(), CollectionErrorCode::ParserDrift);
}

fn deadline_fake() -> Fake {
    Fake {
        poll: Poll {
            videos: list(&["slow", "next"]),
            shorts: list(&["short"]),
            ..Poll::default()
        },
        blocked: BTreeSet::from(["slow".to_owned()]),
        ..Fake::default()
    }
}

#[tokio::test(start_paused = true)]
async fn publication_deadline_keeps_lists_and_cursor_progress() {
    let fake = deadline_fake();
    let input = run_input(&fake.poll).with_deadline(Instant::now() + Duration::from_hours(1));
    let reserve = Duration::from_hours(1) - Duration::from_secs(2);
    let result = ContentRunner::new(&fake, Prior(None), reserve)
        .collect(&input)
        .await
        .expect("collect");
    assert_eq!(result.output().len(), 2);
    assert_eq!(fake.tabs(), ["videos", "shorts"]);
    assert_eq!(fake.calls(), ["slow"]);
    let cursor: Value =
        serde_json::from_str(result.output().cursor(0).expect("cursor")).expect("json");
    let entries = cursor["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["video_id"], "slow");
    assert!(entries[0].get("publication").is_none());
    assert_eq!(cursor["next_position"], 1);
}

#[tokio::test(start_paused = true)]
async fn spent_reserve_skips_enrichment() {
    let fake = deadline_fake();
    let input = run_input(&fake.poll).with_deadline(Instant::now() + Duration::from_hours(1));
    let result = ContentRunner::new(&fake, Prior(None), Duration::from_hours(2))
        .collect(&input)
        .await
        .expect("collect");
    assert_eq!(result.output().len(), 2);
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

fn shift_slot(raw: &str, poll: usize) -> String {
    let slot = format!("\"scheduled_for\":\"2026-08-13T{:02}:00:00Z\"", poll % 24);
    raw.replacen("\"scheduled_for\":\"2026-08-14T01:00:00Z\"", &slot, 1)
}

#[tokio::test]
async fn cursor_bound_does_not_starve_later_videos() {
    let ids: Vec<String> = (0..60).map(|index| format!("{index:0128}")).collect();
    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    let checks = ids.iter().map(|id| (id.clone(), published(id))).collect();
    let poll = Poll {
        videos: list(&refs),
        checks: Some(checks),
        disabled: Some(vec!["shorts_list".to_owned()]),
        ..Poll::default()
    };
    let mut prior = None;
    let mut seen = BTreeSet::new();
    for round in 0..30 {
        let fake = Fake {
            poll: poll.clone(),
            ..Fake::default()
        };
        let result = ContentRunner::new(&fake, Prior(prior), Duration::ZERO)
            .collect(&run_input(&poll))
            .await
            .expect("collect");
        let calls = fake.calls();
        assert!(calls.len() <= 2, "round {round}: {calls:?}");
        seen.extend(calls);
        let raw = result.output().cursor(0).expect("cursor");
        assert!(raw.len() <= 16384, "round {round}: {}", raw.len());
        prior = Some(shift_slot(raw, round));
    }
    assert_eq!(seen.len(), ids.len());
}
