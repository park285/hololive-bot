mod cancel;
mod store;

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use hololive_api_shared::gemini;
use hololive_api_shared::gemini::fixture::{Reply, serve};
use hololive_api_shared::netguard;
use hololive_bot_commands::broadcasttype::{Decision, Type};
use hololive_bot_commands::handlers::ThumbnailDownloader;
use hololive_bot_commands::thumbnails::{Thumbnail, ThumbnailError};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::worker::{
    END_GRACE, FULL_SCAN_INTERVAL, HISTORY_WINDOW, MAX_DECISIONS_PER_PASS, PAGE_SIZE,
    PASS_INTERVAL, RECENT_WINDOW,
};
use super::{
    BadAnswerError, Candidate, CandidateQuery, Judge, Outcome, QUESTION_KEY, Store, StoreError,
    StoredDecision, TYPE_CRITERIA, Worker, WorkerError, parse_answer,
};

const UNKNOWN_0001: &str = "unknown0001";
const UNKNOWN_0002: &str = "unknown0002";
const UNKNOWN_0003: &str = "unknown0003";
const UNKNOWN_0004: &str = "unknown0004";
const UNKNOWN_0005: &str = "unknown0005";
const UNKNOWN_0006: &str = "unknown0006";

type DownloadCounts = Arc<Mutex<HashMap<String, usize>>>;

fn test_now() -> SystemTime {
    UNIX_EPOCH + Duration::from_hours(498_516)
}

#[derive(Default)]
struct StoreState {
    rows: Vec<Candidate>,
    saved: HashMap<String, StoredDecision>,
    sinces: Vec<SystemTime>,
    ended: Vec<SystemTime>,
}

#[derive(Clone, Default)]
struct FakeStore {
    state: Arc<Mutex<StoreState>>,
}

impl FakeStore {
    fn with_rows(rows: Vec<Candidate>) -> Self {
        Self {
            state: Arc::new(Mutex::new(StoreState {
                rows,
                ..StoreState::default()
            })),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, StoreState> {
        self.state.lock().expect("store state")
    }
}

impl Store for FakeStore {
    fn candidates(
        &self,
        query: CandidateQuery<'_>,
    ) -> impl Future<Output = Result<Vec<Candidate>, StoreError>> {
        let mut guard = self.state.lock().expect("store state");
        guard.sinces.push(query.since);
        guard.ended.push(query.ended_before);
        let cap = usize::try_from(query.limit).unwrap_or(0);
        let mut page = Vec::with_capacity(cap);
        for row in &guard.rows {
            if row.sort_at < query.since {
                continue;
            }
            if let Some(at) = query.cursor_at
                && row
                    .sort_at
                    .cmp(&at)
                    .then_with(|| row.video_id.as_str().cmp(query.cursor_video_id))
                    != Ordering::Less
            {
                continue;
            }
            if guard
                .saved
                .get(&row.video_id)
                .is_some_and(|saved| saved.title == row.title)
            {
                continue;
            }
            page.push(row.clone());
            if page.len() == cap {
                break;
            }
        }
        std::future::ready(Ok(page))
    }

    fn save(&self, decision: &StoredDecision) -> impl Future<Output = Result<(), StoreError>> {
        let mut guard = self.state.lock().expect("store state");
        guard
            .saved
            .insert(decision.video_id.clone(), decision.clone());
        std::future::ready(Ok(()))
    }
}

#[derive(Clone)]
enum MockJudgeError {
    Blocked,
    Rejected,
    Unavailable,
    Status(u16),
}

impl MockJudgeError {
    fn to_gemini_error(&self) -> gemini::Error {
        match self {
            Self::Blocked => gemini::Error::Blocked(None),
            Self::Rejected => gemini::Error::Rejected(gemini::StatusError::new(400)),
            Self::Unavailable => {
                gemini::Error::Unavailable(gemini::Cause::Status(gemini::StatusError::new(429)))
            }
            Self::Status(status) => gemini::Error::Status(gemini::StatusError::new(*status)),
        }
    }
}

#[derive(Default)]
struct JudgeState {
    answers: HashMap<String, String>,
    errs: HashMap<String, MockJudgeError>,
    asked: Vec<String>,
    texts: Vec<String>,
}

#[derive(Clone, Default)]
struct FakeJudge {
    state: Arc<Mutex<JudgeState>>,
}

impl FakeJudge {
    fn state(&self) -> std::sync::MutexGuard<'_, JudgeState> {
        self.state.lock().expect("judge state")
    }
}

impl Judge for FakeJudge {
    fn decide(
        &self,
        request: &gemini::Request,
    ) -> impl Future<Output = Result<gemini::Response, gemini::Error>> {
        let Ok(value) = serde_json::to_value(request) else {
            return std::future::ready(Err(gemini::Error::Encode));
        };
        let text = value["input"][0]["text"]
            .as_str()
            .expect("input text")
            .to_owned();
        let data = value["input"][1]["data"].as_str().expect("image data");
        let raw_id = STANDARD.decode(data).expect("base64");
        let video_id = String::from_utf8(raw_id).expect("utf8 video id");

        let mut guard = self.state.lock().expect("judge state");
        guard.asked.push(video_id.clone());
        guard.texts.push(text);
        if let Some(error) = guard.errs.get(&video_id) {
            return std::future::ready(Err(error.to_gemini_error()));
        }
        let choice = guard
            .answers
            .get(&video_id)
            .cloned()
            .unwrap_or_else(|| Type::Talk.into_str().to_owned());
        std::future::ready(Ok(gemini::Response {
            answers: BTreeMap::from([(
                QUESTION_KEY.to_owned(),
                gemini::Answer {
                    kind: "choice".to_owned(),
                    choice: Some(choice),
                    confidence: Some(0.77),
                    ..gemini::Answer::default()
                },
            )]),
            ..gemini::Response::default()
        }))
    }
}

#[derive(Clone, Default)]
struct FakeThumbnails {
    failing: HashSet<String>,
    missing: HashSet<String>,
    downloads: DownloadCounts,
}

impl ThumbnailDownloader for FakeThumbnails {
    fn download(
        &self,
        video_id: &str,
        _thumbnail_url: &str,
    ) -> impl Future<Output = Result<Thumbnail, ThumbnailError>> {
        *self
            .downloads
            .lock()
            .expect("downloads")
            .entry(video_id.to_owned())
            .or_insert(0) += 1;
        if self.failing.contains(video_id) {
            return std::future::ready(Err(ThumbnailError::Status(503)));
        }
        if self.missing.contains(video_id) {
            return std::future::ready(Err(ThumbnailError::NotFound));
        }
        std::future::ready(Ok(Thumbnail {
            data: Bytes::from(video_id.as_bytes().to_vec()),
            content_type: "image/jpeg",
        }))
    }
}

fn candidate(video_id: &str, title: &str, topic_id: &str, sort_at: SystemTime) -> Candidate {
    Candidate {
        video_id: video_id.to_owned(),
        channel_id: "UCtestChannel".to_owned(),
        title: title.to_owned(),
        topic_id: topic_id.to_owned(),
        thumbnail_url: String::new(),
        sort_at,
    }
}

fn unknown_rows(count: usize) -> Vec<Candidate> {
    (0..count)
        .map(|i| {
            candidate(
                &format!("unknown{:04}", count - i),
                "にょ",
                "",
                test_now() - Duration::from_mins(u64::try_from(i).expect("index")),
            )
        })
        .collect()
}

fn test_worker<J: Judge>(
    store: FakeStore,
    judge: J,
    thumbs: FakeThumbnails,
) -> Worker<FakeStore, J, FakeThumbnails> {
    let mut worker = Worker::with_parts(store, judge, thumbs);
    worker.set_clock(test_now);
    worker.set_gap(Duration::ZERO);
    worker
}

#[tokio::test]
async fn worker_sends_broadcast_decision_request() {
    let body =
        r#"{"answers":{"broadcast_type":{"type":"choice","choice":"singing","confidence":0.9}}}"#;
    let server = serve(vec![Reply::json(200, body)]).await;
    let key = "AIzaSyTestKey_0123456789abcdef".parse().expect("key");
    let client = gemini::Client::with_endpoint(
        key,
        &gemini::Endpoint {
            base_url: server.url.clone(),
            timeout: Duration::from_secs(5),
        },
        netguard::Policy::loopback(),
    )
    .expect("client");
    let store = FakeStore::default();
    let mut worker = test_worker(store, client, FakeThumbnails::default());
    let cancel = CancellationToken::new();
    let item = candidate("talk0000001", "星の歌 <live> & 雑談", "Music", test_now());
    worker.decide(&cancel, &item).await.expect("decide");

    let seen = server.seen();
    assert_eq!(seen.len(), 1);
    let got: Value = serde_json::from_slice(&seen[0].body).expect("got json");
    let want: Value =
        serde_json::from_str(include_str!("decision_request.json")).expect("want json");
    assert_eq!(got, want);
}

#[tokio::test]
async fn pass_decides_only_broadcasts_the_rules_leave_unknown() {
    let now = test_now();
    let store = FakeStore::with_rows(vec![
        candidate("game0000001", "【Minecraft】建築", "", now),
        candidate("talk0000001", "a", "Rubinite", now - Duration::from_mins(1)),
        candidate("sing0000001", "【歌枠】", "", now - Duration::from_mins(2)),
        candidate("other000001", "休憩", "", now - Duration::from_mins(3)),
    ]);
    let judge = FakeJudge::default();
    judge
        .state()
        .answers
        .insert("other000001".to_owned(), Type::Other.into_str().to_owned());
    let mut worker = test_worker(store.clone(), judge.clone(), FakeThumbnails::default());

    worker.pass(&CancellationToken::new()).await.expect("pass");

    let judge_state = judge.state();
    assert_eq!(judge_state.asked, vec!["talk0000001", "other000001"]);
    assert_eq!(
        judge_state.texts,
        vec![
            r#"{"title":"a","topic":"Rubinite"}"#.to_owned() + "\n",
            r#"{"title":"休憩"}"#.to_owned() + "\n",
        ]
    );

    let store_state = store.state();
    let talk = &store_state.saved["talk0000001"];
    assert_eq!(talk.outcome, Outcome::Decided);
    assert_eq!(talk.title, "a");
    assert_eq!(talk.kind, Some(Type::Talk));
    assert!((talk.confidence.expect("confidence") - 0.77).abs() < 1e-9);
    assert_eq!(talk.model, gemini::MODEL);
    assert_eq!(store_state.saved["other000001"].kind, Some(Type::Other));
}

#[tokio::test]
async fn pass_records_blocked_input_and_skips_failures_without_saving() {
    let store = FakeStore::with_rows(unknown_rows(6));
    let judge = FakeJudge::default();
    {
        let mut state = judge.state();
        state
            .answers
            .insert(UNKNOWN_0004.to_owned(), "none_of_the_above".to_owned());
        state
            .errs
            .insert(UNKNOWN_0005.to_owned(), MockJudgeError::Blocked);
        state
            .errs
            .insert(UNKNOWN_0002.to_owned(), MockJudgeError::Rejected);
    }
    let thumbs = FakeThumbnails {
        failing: HashSet::from([UNKNOWN_0006.to_owned()]),
        ..FakeThumbnails::default()
    };
    let mut worker = test_worker(store.clone(), judge.clone(), thumbs);

    worker.pass(&CancellationToken::new()).await.expect("pass");

    assert_eq!(
        judge.state().asked,
        vec![
            UNKNOWN_0005,
            UNKNOWN_0004,
            UNKNOWN_0003,
            UNKNOWN_0002,
            UNKNOWN_0001,
        ]
    );
    let store_state = store.state();
    assert_eq!(
        store_state.saved[UNKNOWN_0005],
        StoredDecision {
            video_id: UNKNOWN_0005.to_owned(),
            title: "にょ".to_owned(),
            outcome: Outcome::Blocked,
            kind: None,
            confidence: None,
            model: gemini::MODEL.to_owned(),
        }
    );
    let mut saved_keys: Vec<_> = store_state.saved.keys().map(String::as_str).collect();
    saved_keys.sort_unstable();
    assert_eq!(saved_keys, vec![UNKNOWN_0001, UNKNOWN_0003, UNKNOWN_0005]);
}

#[tokio::test]
async fn pass_stops_when_the_service_is_unavailable_or_failures_repeat() {
    let unavailable = FakeJudge::default();
    unavailable
        .state()
        .errs
        .insert(UNKNOWN_0004.to_owned(), MockJudgeError::Unavailable);
    let store = FakeStore::with_rows(unknown_rows(4));
    let mut worker = test_worker(
        store.clone(),
        unavailable.clone(),
        FakeThumbnails::default(),
    );

    let err = worker
        .pass(&CancellationToken::new())
        .await
        .expect_err("unavailable");
    assert!(matches!(err, WorkerError::Unavailable(_)));
    assert_eq!(unavailable.state().asked, vec![UNKNOWN_0004]);
    assert!(store.state().saved.is_empty());

    let thumbs = FakeThumbnails {
        failing: HashSet::from([
            UNKNOWN_0005.to_owned(),
            UNKNOWN_0004.to_owned(),
            UNKNOWN_0003.to_owned(),
        ]),
        ..FakeThumbnails::default()
    };
    let judge = FakeJudge::default();
    let store = FakeStore::with_rows(unknown_rows(5));
    let mut worker = test_worker(store, judge.clone(), thumbs);

    let err = worker
        .pass(&CancellationToken::new())
        .await
        .expect_err("consecutive failures");
    assert!(matches!(
        err,
        WorkerError::ConsecutiveFailures { count: 3, .. }
    ));
    assert_eq!(judge.state().asked, Vec::<String>::new());
}

#[tokio::test]
async fn pass_skips_missing_thumbnails_without_stopping() {
    let store = FakeStore::with_rows(unknown_rows(6));
    let judge = FakeJudge::default();
    let thumbs = FakeThumbnails {
        missing: HashSet::from([
            UNKNOWN_0006.to_owned(),
            UNKNOWN_0005.to_owned(),
            UNKNOWN_0004.to_owned(),
            UNKNOWN_0003.to_owned(),
        ]),
        ..FakeThumbnails::default()
    };
    let mut worker = test_worker(store, judge.clone(), thumbs);

    worker.pass(&CancellationToken::new()).await.expect("pass");

    assert_eq!(judge.state().asked, vec![UNKNOWN_0002, UNKNOWN_0001]);
    let mut failed: Vec<_> = worker.failed.iter().map(String::as_str).collect();
    failed.sort_unstable();
    assert_eq!(
        failed,
        vec![UNKNOWN_0003, UNKNOWN_0004, UNKNOWN_0005, UNKNOWN_0006]
    );
    assert_eq!(worker.last_full_scan, Some(test_now()));
}

#[tokio::test]
async fn missing_thumbnails_do_not_reset_consecutive_failures() {
    let store = FakeStore::with_rows(unknown_rows(6));
    let judge = FakeJudge::default();
    let thumbs = FakeThumbnails {
        failing: HashSet::from([
            UNKNOWN_0006.to_owned(),
            UNKNOWN_0004.to_owned(),
            UNKNOWN_0002.to_owned(),
        ]),
        missing: HashSet::from([UNKNOWN_0005.to_owned(), UNKNOWN_0003.to_owned()]),
        ..FakeThumbnails::default()
    };
    let mut worker = test_worker(store, judge.clone(), thumbs);

    let err = worker
        .pass(&CancellationToken::new())
        .await
        .expect_err("consecutive failures");
    assert!(
        err.to_string()
            .contains("stop after 3 consecutive failures")
    );
    assert_eq!(judge.state().asked, Vec::<String>::new());
}

#[tokio::test]
async fn pass_scans_full_history_until_finished_then_recent_window() {
    let total = MAX_DECISIONS_PER_PASS + usize::try_from(PAGE_SIZE).expect("page size") + 5;
    let store = FakeStore::with_rows(unknown_rows(total));
    let judge = FakeJudge::default();
    let mut worker = test_worker(store.clone(), judge.clone(), FakeThumbnails::default());
    let cancel = CancellationToken::new();

    worker.pass(&cancel).await.expect("first pass");
    assert_eq!(judge.state().asked.len(), MAX_DECISIONS_PER_PASS);
    assert!(worker.last_full_scan.is_none());

    for _ in 0..3 {
        worker.pass(&cancel).await.expect("follow-up pass");
    }

    assert_eq!(store.state().saved.len(), total);
    assert_eq!(worker.last_full_scan, Some(test_now()));

    let full = test_now() - HISTORY_WINDOW;
    {
        let state = store.state();
        assert_eq!(state.sinces[0], full);
        assert_eq!(state.ended[0], test_now() - END_GRACE);
        assert_eq!(*state.sinces.last().expect("since"), full);
    }

    worker.pass(&cancel).await.expect("recent pass");
    assert_eq!(
        *store.state().sinces.last().expect("recent since"),
        test_now() - RECENT_WINDOW
    );
}

#[test]
fn parse_answer_rejects_missing_or_out_of_range_answers() {
    let make = |choice: &str, confidence: f64| gemini::Response {
        answers: BTreeMap::from([(
            QUESTION_KEY.to_owned(),
            gemini::Answer {
                choice: Some(choice.to_owned()),
                confidence: Some(confidence),
                ..gemini::Answer::default()
            },
        )]),
        ..gemini::Response::default()
    };

    let got = parse_answer(&make("horse_racing", 0.61)).expect("valid");
    assert_eq!(
        got,
        Decision {
            kind: Type::HorseRacing,
            confidence: 0.61,
        }
    );

    let cases = [
        gemini::Response::default(),
        make(Type::Unknown.into_str(), 0.9),
        make("cooking", 0.9),
        make("api_key:synthetic-broadcast-test-key", 0.9),
        make("talk", 1.2),
        gemini::Response {
            answers: BTreeMap::from([(
                QUESTION_KEY.to_owned(),
                gemini::Answer {
                    confidence: Some(0.9),
                    ..gemini::Answer::default()
                },
            )]),
            ..gemini::Response::default()
        },
    ];
    for response in cases {
        let err = parse_answer(&response).expect_err("reject");
        assert_eq!(err, BadAnswerError);
        assert!(!err.to_string().contains("synthetic-broadcast-test-key"));
    }
}

#[test]
fn question_offers_every_classified_type() {
    let encoded: Value = serde_json::from_str(include_str!("decision_request.json")).expect("json");
    let question = &encoded["questions"][QUESTION_KEY];
    assert_eq!(question["type"], "choice");
    let mut keys: Vec<_> = TYPE_CRITERIA
        .iter()
        .map(|(kind, _)| kind.into_str())
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "asmr",
            "event",
            "game",
            "horse_racing",
            "membership",
            "news",
            "other",
            "singing",
            "talk",
            "watchalong",
        ]
    );
    assert!(
        TYPE_CRITERIA
            .iter()
            .all(|(_, description)| !description.is_empty())
    );
}

#[tokio::test]
async fn failed_broadcasts_wait_for_the_next_full_scan() {
    let clock = Arc::new(Mutex::new(test_now()));
    let store = FakeStore::with_rows(unknown_rows(2));
    let judge = FakeJudge::default();
    judge
        .state()
        .errs
        .insert(UNKNOWN_0002.to_owned(), MockJudgeError::Status(500));
    let mut worker = test_worker(store.clone(), judge.clone(), FakeThumbnails::default());
    worker.set_clock({
        let clock = Arc::clone(&clock);
        move || *clock.lock().expect("clock")
    });
    let cancel = CancellationToken::new();

    worker.pass(&cancel).await.expect("first pass");
    assert_eq!(judge.state().asked, vec![UNKNOWN_0002, UNKNOWN_0001]);

    *clock.lock().expect("clock") += PASS_INTERVAL;
    worker.pass(&cancel).await.expect("recent pass");
    assert_eq!(judge.state().asked.len(), 2);

    *clock.lock().expect("clock") += FULL_SCAN_INTERVAL;
    judge.state().errs.clear();
    worker.pass(&cancel).await.expect("next full scan");
    assert_eq!(
        judge.state().asked,
        vec![UNKNOWN_0002, UNKNOWN_0001, UNKNOWN_0002]
    );
    assert!(store.state().saved.contains_key(UNKNOWN_0002));
}

#[tokio::test]
async fn unfinished_full_scan_keeps_failures_and_moves_on() {
    let clock = Arc::new(Mutex::new(test_now()));
    let failing = HashSet::from([
        UNKNOWN_0006.to_owned(),
        UNKNOWN_0004.to_owned(),
        UNKNOWN_0002.to_owned(),
    ]);
    let downloads = Arc::new(Mutex::new(HashMap::new()));
    let store = FakeStore::with_rows(unknown_rows(6));
    let mut worker = test_worker(
        store.clone(),
        FakeJudge::default(),
        FakeThumbnails {
            failing,
            missing: HashSet::new(),
            downloads: Arc::clone(&downloads),
        },
    );
    worker.set_clock({
        let clock = Arc::clone(&clock);
        move || *clock.lock().expect("clock")
    });
    let cancel = CancellationToken::new();

    worker.pass(&cancel).await.expect("first pass");
    assert_eq!(worker.last_full_scan, Some(*clock.lock().expect("clock")));

    store.state().rows[5].title = "new title".to_owned();
    *clock.lock().expect("clock") += FULL_SCAN_INTERVAL;
    worker
        .pass(&cancel)
        .await
        .expect_err("three consecutive failures abort full scan");

    *clock.lock().expect("clock") += PASS_INTERVAL;
    worker
        .pass(&cancel)
        .await
        .expect("resume unfinished full scan");
    assert_eq!(worker.last_full_scan, Some(*clock.lock().expect("clock")));
    assert_eq!(store.state().saved[UNKNOWN_0001].title, "new title");
    assert_eq!(
        *downloads.lock().expect("downloads"),
        HashMap::from([
            (UNKNOWN_0006.to_owned(), 2),
            (UNKNOWN_0005.to_owned(), 1),
            (UNKNOWN_0004.to_owned(), 2),
            (UNKNOWN_0003.to_owned(), 1),
            (UNKNOWN_0002.to_owned(), 2),
            (UNKNOWN_0001.to_owned(), 2),
        ])
    );
}
