use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use super::super::ChangesLoop;
use crate::admin::scheduleposter::tests::pipeline::{Pipeline, model_reply, now};
use crate::admin::scheduleposter::tests::server::{Reply, Seen};

const POSTS_PAGE: &str = r#"{"results":[{"id":"3000000000000000001","text":"明日の配信は22時からに変更します！","created_timestamp":1794366000,"author":{"id":"2054825907916054528","name":"Sophia"}}],"cursor":{"bottom":""}}"#;
const RELEVANT: &str = r#"{"answers":{"schedule_info":{"noul":0.9},"kind":{"choice":"change"}},"usage":{"total_input_tokens":12}}"#;
const BLOCKED: &str =
    r#"{"prompt_feedback":{"block_reason":"SAFETY"},"usage":{"total_input_tokens":10}}"#;
const MATCHED: &str = r#"{"items":[{"row":1,"date":"2026-11-12","start":"22:00","tz":"JST","status":"planned","text":"雑談","evidence":"22時から"}]}"#;
const TRANSLATED: &str = r#"{"rows":[{"index":1,"title_ko":"잡담","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#;
const UNTRANSLATED: &str = r#"{"rows":[]}"#;
const STATUS: &str = "SELECT status || ':' || reason FROM schedule_poster_posts";

fn routed(seen: &Seen, decision: (u16, &'static str)) -> Reply {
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
            r#"hololive_schedule_poster_x_pages_total{channel_id="UCROQtXcp2loQEmvpe5rhJzQ",result="succeeded"} 1"#
        ),
        "{metrics}"
    );
}

#[tokio::test]
async fn a_failing_timeline_page_still_completes_the_cycle_and_is_counted() {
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
        r#"hololive_schedule_poster_change_cycles_total{result="completed"} 1"#,
        r#"hololive_schedule_poster_x_pages_total{channel_id="UCROQtXcp2loQEmvpe5rhJzQ",result="failed"} 1"#,
        r#"hololive_schedule_poster_x_pages_total{channel_id="UCROQtXcp2loQEmvpe5rhJzQ",result="succeeded"} 0"#,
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
