use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use super::super::ChangesLoop;
use crate::metrics::CollectionResult;
use crate::tests::harness::date;
use crate::tests::pipeline::{Pipeline, SOPHIA_CHANNEL, jpeg, model_reply, now};
use crate::tests::server::{Reply, Seen};

const POSTS_PAGE: &str = r#"{"results":[{"id":"3000000000000000001","text":"明日の配信は22時からに変更します！","created_timestamp":1794366000,"author":{"id":"2054825907916054528","name":"Sophia"}}],"cursor":{"bottom":""}}"#;
pub(super) const RELEVANT: &str = r#"{"answers":{"schedule_info":{"noul":0.9},"kind":{"choice":"change"}},"usage":{"total_input_tokens":12}}"#;
const BLOCKED: &str =
    r#"{"prompt_feedback":{"block_reason":"SAFETY"},"usage":{"total_input_tokens":10}}"#;
const MATCHED: &str = r#"{"items":[{"row":1,"date":"2026-11-12","start":"22:00","tz":"JST","status":"planned","text":"雑談","evidence":"22時から"}]}"#;
const TRANSLATED: &str = r#"{"rows":[{"index":1,"title_ko":"잡담","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#;
const UNTRANSLATED: &str = r#"{"rows":[]}"#;
const STATUS: &str = "SELECT status || ':' || reason FROM schedule_poster_posts";

pub(super) fn routed(seen: &Seen, decision: (u16, &'static str)) -> Reply {
    let path = seen.path();
    if path.starts_with("/api.fxtwitter.com/") {
        Reply::json(200, POSTS_PAGE)
    } else if path == "/v1beta/decisions" {
        Reply::json(decision.0, decision.1)
    } else if path.contains(":streamGenerateContent") {
        model_reply(if seen.text().contains("Current schedule rows:") {
            MATCHED
        } else {
            TRANSLATED
        })
    } else {
        Reply::json(404, "")
    }
}

async fn published(decision: (u16, &'static str)) -> Pipeline {
    let fx = Pipeline::new(true, move |seen| routed(seen, decision)).await;
    fx.publish_rows().await;
    fx
}

fn counted(metrics: &str, line: &str) -> bool {
    metrics.lines().any(|got| got == line)
}

#[tokio::test]
async fn a_relevant_post_is_matched_and_its_changes_recorded() {
    let fx = published((200, RELEVANT)).await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("cycle");
    assert_eq!(fx.texts(STATUS).await, ["matched:"]);
    assert_eq!(
        fx.texts("SELECT kind FROM schedule_poster_changes").await,
        ["time_changed"]
    );
    let metrics = fx.metrics();
    assert!(
        counted(
            &metrics,
            r#"hololive_schedule_poster_posts_total{outcome="relevant"} 1"#
        ),
        "{metrics}"
    );
    assert!(
        counted(
            &metrics,
            r#"hololive_schedule_poster_posts_total{outcome="matched"} 1"#
        ),
        "{metrics}"
    );
    assert!(
        counted(
            &metrics,
            r#"hololive_schedule_poster_change_cycles_total{result="completed"} 1"#
        ),
        "{metrics}"
    );
    assert!(
        !counted(
            &metrics,
            "hololive_schedule_poster_change_last_completed_timestamp_seconds 0"
        ),
        "{metrics}"
    );
    assert!(
        counted(
            &metrics,
            r#"hololive_schedule_poster_x_pages_total{channel_id="UCROQtXcp2loQEmvpe5rhJzQ",result="succeeded",route="statuses"} 1"#
        ),
        "{metrics}"
    );
}

#[tokio::test]
async fn repeated_announcements_keep_only_the_actual_change_in_the_schedule() {
    let fx = Pipeline::new(true, |seen| {
        if seen.path().starts_with("/api.fxtwitter.com/") {
            return Reply::json(200, r#"{"results":[
                {"id":"3000000000000000002","text":"明日22時から雑談です","created_timestamp":1794366060,"author":{"id":"2054825907916054528","name":"Sophia"}},
                {"id":"3000000000000000001","text":"明日22時からに変更します","created_timestamp":1794366000,"author":{"id":"2054825907916054528","name":"Sophia"}}
            ],"cursor":{"bottom":""}}"#);
        }
        routed(seen, (200, RELEVANT))
    })
    .await;
    fx.publish_rows().await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("cycle");
    assert_eq!(
        fx.texts("SELECT kind FROM schedule_poster_changes ORDER BY post_id")
            .await,
        ["time_changed", "same"]
    );
    assert_eq!(
        fx.texts("SELECT post_id::text FROM schedule_poster_notices WHERE kind = 'changed'")
            .await,
        ["3000000000000000001"]
    );
}

#[tokio::test]
async fn a_failing_timeline_page_keeps_collection_incomplete_while_finishing_the_cycle() {
    let fx = Pipeline::new(true, |seen| {
        if seen.path().starts_with("/api.fxtwitter.com/") {
            Reply::json(503, "")
        } else {
            Reply::json(404, "")
        }
    })
    .await;
    fx.publish_rows().await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("cycle");
    let metrics = fx.metrics();
    for line in [
        "hololive_schedule_poster_collection_last_completed_timestamp_seconds 0",
        r#"hololive_schedule_poster_change_cycles_total{result="completed"} 1"#,
        r#"hololive_schedule_poster_x_pages_total{channel_id="UCROQtXcp2loQEmvpe5rhJzQ",result="failed",route="statuses"} 1"#,
        r#"hololive_schedule_poster_x_pages_total{channel_id="UCROQtXcp2loQEmvpe5rhJzQ",result="failed",route="media"} 1"#,
        r#"hololive_schedule_poster_x_pages_total{channel_id="UCROQtXcp2loQEmvpe5rhJzQ",result="succeeded",route="statuses"} 0"#,
    ] {
        assert!(counted(&metrics, line), "missing {line}\n{metrics}");
    }
}

#[tokio::test]
async fn a_blocked_post_fails_at_once() {
    let fx = published((200, BLOCKED)).await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("cycle");
    assert_eq!(fx.texts(STATUS).await, ["judge_failed:blocked"]);
    assert!(counted(
        &fx.metrics(),
        r#"hololive_schedule_poster_posts_total{outcome="judge_failed"} 1"#
    ));
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 0);
}

#[tokio::test]
async fn an_unknown_outcome_closes_the_post_after_six_hours() {
    let mut fx = published((500, r#"{"error":{"code":500,"status":"INTERNAL"}}"#)).await;
    let offset = Arc::new(AtomicI64::new(0));
    let shifted = Arc::clone(&offset);
    fx.shared.clock =
        Arc::new(move || now() + time::Duration::seconds(shifted.load(Ordering::Relaxed)));
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    assert_eq!(fx.texts(STATUS).await, ["unjudged:"]);
    fx.exec("UPDATE schedule_poster_posts SET created_at = $1", now())
        .await;
    offset.store(6 * 3600 - 60, Ordering::Relaxed);
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    assert_eq!(fx.texts(STATUS).await, ["unjudged:"]);
    offset.store(6 * 3600 + 60, Ordering::Relaxed);
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    assert_eq!(fx.texts(STATUS).await, ["judge_failed:unavailable"]);
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 3);
}

#[tokio::test]
async fn an_unavailable_decision_service_pauses_the_cycle_and_keeps_posts_unjudged() {
    let fx = published((503, "")).await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("paused cycle is not an error");
    assert_eq!(fx.texts(STATUS).await, ["unjudged:"]);
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 1);
    let metrics = fx.metrics();
    assert!(
        counted(
            &metrics,
            r#"hololive_schedule_poster_change_cycles_total{result="paused"} 1"#
        ),
        "{metrics}"
    );
}

#[tokio::test]
async fn a_failed_translation_keeps_the_post_for_the_next_cycle() {
    let translates = Arc::new(AtomicBool::new(false));
    let answer = Arc::clone(&translates);
    let fx = Pipeline::new(true, move |seen| {
        let translating = seen.path().contains(":streamGenerateContent")
            && !seen.text().contains("Current schedule rows:");
        match (translating, answer.load(Ordering::Relaxed)) {
            (true, true) => model_reply(TRANSLATED),
            (true, false) => model_reply(UNTRANSLATED),
            (false, _) => routed(seen, (200, RELEVANT)),
        }
    })
    .await;
    fx.publish_rows().await;
    let mut state = ChangesLoop::default();
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("a paused member is not an error");
    assert_eq!(fx.texts(STATUS).await, ["relevant:"]);
    assert_eq!(
        fx.texts("SELECT kind FROM schedule_poster_changes").await,
        Vec::<String>::new()
    );
    translates.store(true, Ordering::Relaxed);
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    assert_eq!(fx.texts(STATUS).await, ["matched:"]);
    assert_eq!(
        fx.texts("SELECT title_ko FROM schedule_poster_changes")
            .await,
        ["잡담"]
    );
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 1);
}

#[tokio::test]
async fn an_incomplete_timeline_does_not_restart_the_give_up_clock() {
    let interrupted = Arc::new(AtomicBool::new(false));
    let down = Arc::clone(&interrupted);
    let mut fx = Pipeline::new(true, move |seen| {
        if seen.path().starts_with("/api.fxtwitter.com/") && down.load(Ordering::Relaxed) {
            return Reply::json(503, "");
        }
        routed(seen, (500, r#"{"error":{"code":500,"status":"INTERNAL"}}"#))
    })
    .await;
    fx.publish_rows().await;
    let offset = Arc::new(AtomicI64::new(0));
    let shifted = Arc::clone(&offset);
    fx.shared.clock =
        Arc::new(move || now() + time::Duration::seconds(shifted.load(Ordering::Relaxed)));
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    fx.exec("UPDATE schedule_poster_posts SET created_at = $1", now())
        .await;
    interrupted.store(true, Ordering::Relaxed);
    offset.store(3600, Ordering::Relaxed);
    fx.next_poll();
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("incomplete cycle");
    assert!(!state.incomplete.is_empty());
    assert_eq!(fx.texts(STATUS).await, ["unjudged:"]);
    interrupted.store(false, Ordering::Relaxed);
    offset.store(6 * 3600 + 60, Ordering::Relaxed);
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    assert_eq!(fx.texts(STATUS).await, ["judge_failed:unavailable"]);
}

#[derive(Default)]
struct Faults {
    timeline: AtomicBool,
    translation: AtomicBool,
}

impl Faults {
    fn reply(&self, seen: &Seen) -> Reply {
        let path = seen.path();
        let translating = path.contains(":streamGenerateContent")
            && !seen.text().contains("Current schedule rows:");
        if path.starts_with("/api.fxtwitter.com/") && self.timeline.load(Ordering::Relaxed) {
            Reply::json(503, "")
        } else if path == "/v1beta/decisions" && seen.text().contains("おはよう") {
            Reply::json(
                200,
                r#"{"answers":{"schedule_info":{"noul":0.1},"kind":{"choice":"other"}}}"#,
            )
        } else if translating && self.translation.load(Ordering::Relaxed) {
            model_reply(UNTRANSLATED)
        } else {
            routed(seen, (200, RELEVANT))
        }
    }
}

async fn untranslated_match() -> (Pipeline, Arc<Faults>, ChangesLoop) {
    let faults = Arc::new(Faults::default());
    faults.translation.store(true, Ordering::Relaxed);
    let answers = Arc::clone(&faults);
    let fx = Pipeline::new(true, move |seen| answers.reply(seen)).await;
    fx.publish_rows().await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    assert_eq!(fx.texts(STATUS).await, ["relevant:"]);
    assert_eq!(match_calls(&fx), 1);
    (fx, faults, state)
}

fn model_calls(fx: &Pipeline, part: &str) -> usize {
    fx.server
        .requests(":streamGenerateContent")
        .iter()
        .filter(|seen| seen.text().contains(part))
        .count()
}

fn match_calls(fx: &Pipeline) -> usize {
    model_calls(fx, "Current schedule rows:")
}

#[tokio::test]
async fn an_incomplete_timeline_keeps_a_finished_match_for_the_next_cycle() {
    let (fx, faults, mut state) = untranslated_match().await;
    faults.timeline.store(true, Ordering::Relaxed);
    fx.next_poll();
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("incomplete cycle");
    assert!(!state.incomplete.is_empty());
    faults.timeline.store(false, Ordering::Relaxed);
    faults.translation.store(false, Ordering::Relaxed);
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    assert_eq!(fx.texts(STATUS).await, ["matched:"]);
    assert_eq!(match_calls(&fx), 1);
}

#[tokio::test]
async fn a_match_behind_a_full_batch_is_kept_until_its_turn() {
    let (fx, faults, mut state) = untranslated_match().await;
    let earlier: Vec<_> = (1..=super::super::CHANGE_BATCH)
        .map(|id| {
            let posted_at = now() - time::Duration::hours(12) + time::Duration::seconds(id);
            super::post(id, posted_at, "おはよう")
        })
        .collect();
    fx.shared
        .store
        .insert_posts(7, &earlier)
        .await
        .expect("earlier posts");
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("full batch");
    assert_eq!(
        fx.server.requests("/v1beta/decisions").len(),
        1 + earlier.len()
    );
    faults.translation.store(false, Ordering::Relaxed);
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    assert_eq!(
        fx.texts("SELECT status FROM schedule_poster_posts WHERE status <> 'not_relevant'")
            .await,
        ["matched"]
    );
    assert_eq!(match_calls(&fx), 1);
}

#[tokio::test]
async fn a_superseded_row_set_drops_its_match_even_while_the_timeline_is_incomplete() {
    let (fx, faults, mut state) = untranslated_match().await;
    assert_eq!(state.matches.len(), 1);
    fx.exec(
        "UPDATE schedule_posters SET rows_extracted_at = $1 WHERE id = 7",
        now(),
    )
    .await;
    faults.timeline.store(true, Ordering::Relaxed);
    fx.next_poll();
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("incomplete cycle");
    let current = fx
        .shared
        .store
        .published_rows(SOPHIA_CHANNEL, date("2026-11-11"))
        .await
        .expect("schedule")
        .expect("published");
    assert_eq!(state.matches.len(), 1);
    assert!(state.matches.keys().all(|key| key.covers_rows(&current)));
    assert_eq!(match_calls(&fx), 2);
}

const POSTER_PAGE: &str = r#"{"results":[{"id":"3000000000000000001","text":"今週のスケジュール更新！明日の配信は22時からに変更します","created_timestamp":1794366000,"author":{"id":"2054825907916054528","name":"Sophia"},"media":{"photos":[{"url":"https://pbs.twimg.com/media/weekly.jpg"}]}}],"cursor":{"bottom":""}}"#;
const POSTER_AND_EARLIER_PAGE: &str = r#"{"results":[{"id":"3000000000000000001","text":"今週のスケジュール更新！明日の配信は22時からに変更します","created_timestamp":1794366000,"author":{"id":"2054825907916054528","name":"Sophia"},"media":{"photos":[{"url":"https://pbs.twimg.com/media/weekly.jpg"}]}},{"id":"3000000000000000000","text":"明日の配信は22時からに変更します！","created_timestamp":1794365000,"author":{"id":"2054825907916054528","name":"Sophia"}}],"cursor":{"bottom":""}}"#;
const POSTER_SCORES: &str = r#"{"answers":{"is_schedule":{"noul":0.99},"one_week":{"noul":0.99},"one_streamer":{"noul":0.99},"year_mismatch":{"noul":0.01}}}"#;
const POSTER_ROWS: &str = r#"{"rows":[{"date":"2026-11-12","start":"22:00","end":null,"tz":"JST","status":"planned","text":"雑談","badges":[]}]}"#;
const THIS_WEEK: &str = r#"{"first_month":11,"first_day":9,"first_weekday":1,"last_month":11,"last_day":15,"last_weekday":7}"#;
const NEXT_WEEK: &str = r#"{"first_month":11,"first_day":16,"first_weekday":1,"last_month":11,"last_day":22,"last_weekday":7}"#;
const PERIOD_FIELD: &str = "first_weekday";

struct PosterModels {
    page: Mutex<&'static str>,
    period: &'static str,
    down: Mutex<Option<&'static str>>,
}

impl PosterModels {
    fn set_down(&self, prompt_part: Option<&'static str>) {
        *self.down.lock().expect("down") = prompt_part;
    }

    fn reply(&self, seen: &Seen) -> Reply {
        let text = seen.text();
        if self
            .down
            .lock()
            .expect("down")
            .is_some_and(|part| text.contains(part))
        {
            return Reply::json(503, "");
        }
        match seen.path() {
            path if path.starts_with("/api.fxtwitter.com/") => {
                Reply::json(200, *self.page.lock().expect("page"))
            }
            "/pbs.twimg.com/media/weekly.jpg" => Reply::bytes(jpeg("weekly")),
            "/v1beta/decisions" if text.contains("is_schedule") => Reply::json(200, POSTER_SCORES),
            path if path.contains(":streamGenerateContent") && text.contains(PERIOD_FIELD) => {
                model_reply(self.period)
            }
            path if path.contains(":streamGenerateContent") && text.contains("inlineData") => {
                model_reply(POSTER_ROWS)
            }
            _ => routed(seen, (200, RELEVANT)),
        }
    }
}

async fn weekly_photo(period: &'static str) -> (Pipeline, Arc<PosterModels>) {
    let models = Arc::new(PosterModels {
        page: Mutex::new(POSTER_PAGE),
        period,
        down: Mutex::new(None),
    });
    let answers = Arc::clone(&models);
    let fx = Pipeline::new(true, move |seen| answers.reply(seen)).await;
    fx.publish_rows().await;
    (fx, models)
}

fn reading_calls(fx: &Pipeline) -> (usize, usize, usize) {
    let judged = fx
        .server
        .requests("/v1beta/decisions")
        .iter()
        .filter(|seen| seen.text().contains("is_schedule"))
        .count();
    let periods = model_calls(fx, PERIOD_FIELD);
    (judged, periods, model_calls(fx, "inlineData") - periods)
}

async fn readings_after_a_cycle(
    fx: &Pipeline,
    models: &PosterModels,
    down: Option<&'static str>,
    state: &mut ChangesLoop,
) -> (usize, usize, usize) {
    models.set_down(down);
    fx.shared.detect_changes(state).await.expect("cycle");
    reading_calls(fx)
}

async fn readings_across_outages(
    fx: &Pipeline,
    models: &PosterModels,
    outages: [Option<&'static str>; 3],
) -> Vec<(usize, usize, usize)> {
    let mut state = ChangesLoop::default();
    let mut readings = Vec::new();
    for down in outages {
        readings.push(readings_after_a_cycle(fx, models, down, &mut state).await);
    }
    readings
}

async fn match_outage_reuses_the_reading(period: &'static str, extractions: usize) {
    let (fx, models) = weekly_photo(period).await;
    let outages = [Some(PERIOD_FIELD), Some("Current schedule rows:"), None];
    assert_eq!(
        readings_across_outages(&fx, &models, outages).await,
        [(1, 1, 0), (2, 2, extractions), (2, 2, extractions)]
    );
    assert_eq!(fx.texts(STATUS).await, ["matched:"]);
    assert_eq!(
        fx.texts("SELECT kind || ' ' || start_time FROM schedule_poster_changes")
            .await,
        ["time_changed 22:00"]
    );
}

#[tokio::test]
async fn a_match_outage_does_not_read_the_weekly_poster_again() {
    Box::pin(match_outage_reuses_the_reading(THIS_WEEK, 3)).await;
}

#[tokio::test]
async fn a_match_outage_does_not_judge_a_photo_of_another_week_again() {
    Box::pin(match_outage_reuses_the_reading(NEXT_WEEK, 0)).await;
}

#[tokio::test]
async fn an_earlier_change_rematches_the_weekly_poster_without_reading_it_again() {
    let (fx, models) = weekly_photo(THIS_WEEK).await;
    let mut state = ChangesLoop::default();
    let first = readings_after_a_cycle(&fx, &models, Some("title_ko"), &mut state).await;
    assert_eq!((match_calls(&fx), first), (1, (1, 1, 3)));
    *models.page.lock().expect("page") = POSTER_AND_EARLIER_PAGE;
    fx.next_poll();
    let second = readings_after_a_cycle(&fx, &models, None, &mut state).await;
    assert_eq!((match_calls(&fx), second), (3, (1, 1, 3)));
    assert_eq!(
        fx.texts("SELECT kind FROM schedule_poster_changes ORDER BY post_id")
            .await,
        ["time_changed", "same"]
    );
}

#[tokio::test]
async fn no_published_scope_does_not_advance_the_full_collection_timestamp() {
    let fx = Pipeline::new(true, |_| Reply::json(503, "")).await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("empty cycle");
    assert!(
        fx.metrics()
            .contains("hololive_schedule_poster_collection_last_completed_timestamp_seconds 0")
    );
    assert_eq!(fx.server.requests("/api.fxtwitter.com/").len(), 0);
}

fn timeline_page(result: CollectionResult, page: usize) -> Reply {
    let cursor = match result {
        CollectionResult::CursorLoop => "repeat".to_owned(),
        CollectionResult::MaxPages => format!("page-{page}"),
        CollectionResult::SourceError if page > 1 => return Reply::json(503, ""),
        CollectionResult::SourceError => "more".to_owned(),
        CollectionResult::Completed => String::new(),
    };
    let mut timeline: serde_json::Value = serde_json::from_str(POSTS_PAGE).expect("timeline");
    timeline["results"][0]["created_timestamp"] =
        (now() + time::Duration::minutes(1)).unix_timestamp().into();
    timeline["cursor"]["bottom"] = cursor.into();
    Reply::json(200, timeline.to_string())
}

async fn deferred_official_post(result: CollectionResult, available: Arc<AtomicBool>) -> Pipeline {
    use std::sync::atomic::AtomicUsize;

    let resumed = Arc::new(AtomicBool::new(false));
    let after = Arc::clone(&resumed);
    let pages = AtomicUsize::new(0);
    let mut fx = Pipeline::new(true, move |seen| {
        let resumed = after.load(Ordering::Relaxed);
        if seen.path().starts_with("/api.fxtwitter.com/") {
            if !resumed {
                return Reply::json(200, r#"{"results":[],"cursor":{"bottom":""}}"#);
            }
            let result = if available.load(Ordering::Relaxed) {
                CollectionResult::Completed
            } else {
                result
            };
            let page = pages.fetch_add(1, Ordering::Relaxed) + 1;
            return timeline_page(result, page);
        }
        if seen.path() == "/v1beta/decisions" && !resumed {
            return Reply::json(500, r#"{"error":{"code":500,"status":"INTERNAL"}}"#);
        }
        if seen.text().contains("らでんの部屋") && !seen.text().contains("明日の配信") {
            return super::official::routed(seen);
        }
        routed(seen, (200, RELEVANT))
    })
    .await;
    super::official::install_sources(&fx).await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("initial official post is deferred");
    assert_eq!(fx.texts(STATUS).await, ["unjudged:"]);
    resumed.store(true, Ordering::Relaxed);
    fx.shared.clock = Arc::new(|| now() + time::Duration::minutes(2));
    fx
}

async fn assert_change_scope(fx: &Pipeline, decisions: usize, complete: bool) {
    let statuses = fx
        .texts("SELECT status FROM schedule_poster_posts ORDER BY posted_at, post_id")
        .await;
    let changes = fx
        .texts("SELECT kind FROM schedule_poster_changes ORDER BY post_id")
        .await;
    let notices = fx
        .texts("SELECT count(*)::text FROM schedule_poster_notices WHERE kind = 'changed'")
        .await;
    let calls = fx.server.requests("/v1beta/decisions").len() - decisions;
    let (x, kinds, expected) = if complete {
        ("matched", vec!["added", "time_changed"], 2)
    } else {
        ("unjudged", vec!["added"], 1)
    };
    assert_eq!(statuses, ["matched", x]);
    assert_eq!(changes, kinds);
    assert_eq!((notices, calls), (vec![expected.to_string()], expected));
}

fn assert_collection_result(fx: &Pipeline, state: &ChangesLoop, result: CollectionResult) {
    let complete = result == CollectionResult::Completed;
    assert_eq!(state.incomplete.is_empty(), complete);
    let count = if complete { 2 } else { 1 };
    let line = format!(
        "hololive_schedule_poster_collection_total{{result=\"{}\"}} {count}",
        result.into_str(),
    );
    assert!(counted(&fx.metrics(), &line));
}

async fn official_reload_preserves_collection_scope(result: CollectionResult) {
    let recovered = Arc::new(AtomicBool::new(false));
    let fx = Box::pin(deferred_official_post(result, Arc::clone(&recovered))).await;
    let decisions = fx.server.requests("/v1beta/decisions").len();
    let mut state = ChangesLoop::default();
    fx.next_poll();
    fx.shared.detect_changes(&mut state).await.expect("resume");
    assert_collection_result(&fx, &state, result);
    assert_change_scope(&fx, decisions, result == CollectionResult::Completed).await;

    recovered.store(true, Ordering::Relaxed);
    fx.next_poll();
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("full collection");
    assert!(state.incomplete.is_empty());
    assert_change_scope(&fx, decisions, true).await;
}

#[tokio::test]
async fn official_reload_keeps_x_posts_pending_after_a_cursor_loop() {
    official_reload_preserves_collection_scope(CollectionResult::CursorLoop).await;
}

#[tokio::test]
async fn official_reload_keeps_x_posts_pending_after_the_page_limit() {
    official_reload_preserves_collection_scope(CollectionResult::MaxPages).await;
}

#[tokio::test]
async fn official_reload_keeps_x_posts_pending_after_a_source_error() {
    official_reload_preserves_collection_scope(CollectionResult::SourceError).await;
}

#[tokio::test]
async fn official_reload_processes_x_posts_after_complete_collection() {
    official_reload_preserves_collection_scope(CollectionResult::Completed).await;
}

#[tokio::test]
async fn an_answer_cut_off_at_the_token_limit_closes_the_post_as_a_bad_answer() {
    let cut_off = serde_json::json!({
        "candidates": [{"content": {"parts": [{"text": "{\"items\":[{"}]}, "finishReason": "MAX_TOKENS"}],
    })
    .to_string();
    let fx = Pipeline::new(false, move |_| Reply::events(&[cut_off.as_str()])).await;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    let error = fx
        .shared
        .match_items(7, "prompt", deadline)
        .await
        .expect_err("cut off");
    std::assert_matches!(
        error,
        super::super::ChangeError::Fault {
            reason: super::super::REASON_BAD_ANSWER,
            ..
        }
    );
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 3);
}
