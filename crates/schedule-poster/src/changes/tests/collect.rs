use hololive_api_shared::scheduleposter::MAX_POST_CHARS;
use serde_json::{Value, json};

use super::super::ChangesLoop;
use crate::service::CandidateHistory;
use crate::source::Route;
use crate::tests::pipeline::{Pipeline, SOPHIA_USER, interrupted_timeline};
use crate::tests::server::Reply;

const BODIES: &str = "SELECT body FROM schedule_poster_posts ORDER BY post_id";

fn status(id: u64, posted: i64, text: &str) -> Value {
    json!({"id": id.to_string(), "text": text, "created_timestamp": posted, "author": {"id": SOPHIA_USER, "name": "Sophia"}})
}

fn quoted(mut host: Value, author: &str, name: &str, posted: i64, text: &str) -> Value {
    host["quote"] = json!({"type": "status", "text": text, "created_timestamp": posted, "author": {"id": author, "name": name}});
    host
}

async fn collected(results: Vec<Value>) -> Pipeline {
    let page = json!({"results": results, "cursor": {"bottom": "p2"}}).to_string();
    let fx = Pipeline::new(true, move |seen| {
        if seen.path().starts_with("/api.fxtwitter.com/") {
            Reply::json(200, page.as_str())
        } else {
            Reply::json(503, "")
        }
    })
    .await;
    fx.publish_rows().await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("paused cycle");
    fx
}

#[tokio::test]
async fn collection_keeps_clean_own_posts_from_the_week() {
    let mut other = status(201, 1_794_279_600, "他人の告知");
    other["author"]["id"] = json!("2002");
    let fx = collected(vec![
        status(202, 1_794_279_600, "  配信\u{0}告知\n21時〜"),
        other,
        status(202, 1_794_279_600, "重複"),
        status(203, 1_794_283_200, " \t\n"),
        status(204, 1_794_286_800, &"長".repeat(MAX_POST_CHARS + 5)),
        status(205, 1_794_148_200, "主の週の前日に書いた予定"),
        status(206, 1_794_135_600, "ポスター前の告知"),
    ])
    .await;
    assert_eq!(
        fx.texts(BODIES).await,
        [
            "  配信 告知\n21時〜".to_owned(),
            "長".repeat(MAX_POST_CHARS)
        ]
    );
    assert_eq!(fx.server.requests("/api.fxtwitter.com/").len(), 1);
}

#[tokio::test]
async fn collection_appends_another_accounts_quoted_post_within_the_limit() {
    let noon = 1_794_279_600;
    let fx = collected(vec![
        quoted(
            status(211, 1_794_281_400, "明日のコラボはこちら！"),
            "3003",
            " 霧島なぎ\n🌙 ",
            noon,
            "📢明日20時から\t\n#クイズ王決定戦",
        ),
        quoted(
            status(212, 1_794_283_200, "配信開始！"),
            SOPHIA_USER,
            "本人",
            1_794_268_800,
            "このあと13時から雑談",
        ),
        {
            let mut gone = status(213, 1_794_286_800, "これ見て");
            gone["quote"] = json!({"type": "tombstone"});
            gone
        },
        quoted(
            status(214, 1_794_290_400, &"長".repeat(MAX_POST_CHARS - 10)),
            "3003",
            "霧島なぎ",
            noon,
            "入らない引用",
        ),
        quoted(
            status(215, 1_794_294_000, &"長".repeat(MAX_POST_CHARS - 50)),
            "3003",
            "N",
            noon,
            &"引".repeat(100),
        ),
    ])
    .await;
    let header = "\n\nQuoted post by N at 2026-11-10 12:00 JST:\n";
    assert_eq!(
        fx.texts(BODIES).await,
        [
            "明日のコラボはこちら！\n\nQuoted post by 霧島なぎ 🌙 at 2026-11-10 12:00 JST:\n📢明日20時から \n#クイズ王決定戦".to_owned(),
            "配信開始！".to_owned(),
            "これ見て".to_owned(),
            "長".repeat(MAX_POST_CHARS - 10),
            format!("{}{header}{}", "長".repeat(MAX_POST_CHARS - 50), "引".repeat(50 - header.chars().count())),
        ]
    );
}

#[tokio::test]
async fn an_old_thread_head_does_not_end_collection_before_later_pages() {
    let mut reply = status(302, 1_794_369_600, "水曜の追記");
    reply["replying_to"] = json!({"status": "301"});
    let first = json!({
        "results": [status(303, 1_794_366_000, "水曜の告知"), status(301, 1_794_193_200, "週間スケジュール"), reply],
        "cursor": {"bottom": "p2"}
    })
    .to_string();
    let second = json!({
        "results": [status(304, 1_794_300_000, "火曜の変更")],
        "cursor": {"bottom": ""}
    })
    .to_string();
    let fx = Pipeline::new(true, move |seen| {
        if !seen.path().starts_with("/api.fxtwitter.com/") {
            Reply::json(503, "")
        } else if seen.uri.ends_with("&cursor=p2") {
            Reply::json(200, second.as_str())
        } else {
            Reply::json(200, first.as_str())
        }
    })
    .await;
    fx.publish_rows().await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("paused cycle");
    assert_eq!(fx.texts(BODIES).await, ["水曜の告知", "火曜の変更"]);
    assert_eq!(fx.server.requests("/api.fxtwitter.com/").len(), 2);
}

#[tokio::test]
async fn page_limit_preserves_posts_without_advancing_the_completed_range_or_judging_them() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let pages = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&pages);
    let fx = Pipeline::new(true, move |seen| {
        if !seen.path().ends_with("/statuses") { return Reply::json(503, ""); }
        let page = count.fetch_add(1, Ordering::SeqCst) + 1;
        Reply::json(200, json!({"results": [status(500 + u64::try_from(page).expect("page index"), 1_794_279_600, "変更")], "cursor": {"bottom": format!("page-{page}")}}).to_string())
    }).await;
    fx.publish_rows().await;
    let mut state = ChangesLoop::default();
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("partial cycle");
    assert_eq!(pages.load(Ordering::SeqCst), 20);
    assert_eq!(fx.texts(BODIES).await.len(), 20);
    assert!(state.collected.is_empty());
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 0);
    let metrics = fx.metrics();
    assert!(
        metrics.contains("hololive_schedule_poster_collection_total{result=\"max_pages\"} 1"),
        "{metrics}"
    );
    assert!(
        metrics.contains("hololive_schedule_poster_collection_last_completed_timestamp_seconds 0"),
        "{metrics}"
    );
}

#[tokio::test]
async fn a_terminal_twentieth_page_advances_the_collection_mark() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = AtomicUsize::new(0);
    let fx = Pipeline::new(true, move |seen| {
        if !seen.path().starts_with("/api.fxtwitter.com/") {
            return Reply::json(503, "");
        }
        let page = calls.fetch_add(1, Ordering::SeqCst) + 1;
        let cursor = if page == 20 {
            String::new()
        } else {
            format!("page-{page}")
        };
        let item = status(
            u64::try_from(page).expect("page number"),
            1_794_279_600,
            " ",
        );
        Reply::json(
            200,
            json!({"results": [item], "cursor": {"bottom": cursor}}).to_string(),
        )
    })
    .await;
    fx.publish_rows().await;
    let mut state = ChangesLoop::default();
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("completed cycle");
    assert_eq!(fx.server.requests("/statuses").len(), 20);
    assert_eq!(state.collected.len(), 1);
    let metrics = fx.metrics();
    assert!(metrics.contains("hololive_schedule_poster_collection_total{result=\"completed\"} 1"));
    let completed = metrics
        .lines()
        .find_map(|line| {
            line.strip_prefix(
                "hololive_schedule_poster_collection_last_completed_timestamp_seconds ",
            )
        })
        .expect("completion time")
        .parse::<f64>()
        .expect("numeric timestamp");
    assert_eq!(completed.to_bits(), 1_794_398_400_f64.to_bits());
}

#[tokio::test]
async fn recovery_reads_past_a_page_ending_at_the_last_completed_second() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let calls = AtomicUsize::new(0);
    let fx = Pipeline::new(false, move |seen| {
        if !seen.path().starts_with("/api.fxtwitter.com/") {
            return Reply::json(503, "");
        }
        let at = 1_794_366_000;
        let page = match calls.fetch_add(1, Ordering::SeqCst) {
            0 => json!({"results": [status(601, at, "first")]}),
            1 => json!({
                "results": [status(603, at + 1, "newer"), status(601, at, "first")],
                "cursor": {"bottom": "same-second"}
            }),
            _ if seen.uri.ends_with("&cursor=same-second") => {
                json!({"results": [status(602, at, "late")]})
            }
            _ => return Reply::json(404, ""),
        };
        Reply::json(200, page.to_string())
    })
    .await;
    fx.publish_rows().await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("initial");
    assert_eq!(fx.texts(BODIES).await, ["first"]);
    fx.next_poll();
    fx.shared.detect_changes(&mut state).await.expect("next");
    assert_eq!(fx.texts(BODIES).await, ["first", "late", "newer"]);
    assert!(state.incomplete.is_empty());
}

#[tokio::test]
async fn accounts_sharing_a_channel_do_not_advance_each_others_floor() {
    let mut fx = Pipeline::new(false, |seen| {
        let (id, at, author, text, bottom) = if seen.uri.contains("id:1234/") {
            if seen.uri.ends_with("&cursor=older") {
                (703, 1_794_270_000, "1234", "second tail", "")
            } else {
                (702, 1_794_280_000, "1234", "second head", "older")
            }
        } else {
            (701, 1_794_366_000, SOPHIA_USER, "first account", "")
        };
        let mut item = status(id, at, text);
        item["author"]["id"] = json!(author);
        Reply::json(
            200,
            json!({"results": [item], "cursor": {"bottom": bottom}}).to_string(),
        )
    })
    .await;
    let mut other = fx.shared.config.targets[0].clone();
    other.x_user_id = "1234".to_owned();
    fx.shared.config.targets.push(other);
    fx.publish_rows().await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("both accounts");
    assert_eq!(fx.server.requests("&cursor=older").len(), 1);
    assert_eq!(
        fx.texts(BODIES).await,
        ["first account", "second head", "second tail"]
    );
}

#[tokio::test]
async fn a_shared_media_page_keeps_independent_cutoffs() {
    use std::sync::Arc;

    let observed = Arc::new(tokio::sync::Notify::new());
    let signal = Arc::clone(&observed);
    let mut poster = status(599, 1_794_100_000, "Weekly schedule");
    poster["media"] = json!({"photos": [{
        "type": "photo", "url": "https://pbs.twimg.com/media/weekly.jpg"
    }]});
    let first = json!({
        "results": [status(601, 1_794_279_600, "initial"), poster],
        "cursor": {"bottom": "older"}
    })
    .to_string();
    let fx = Pipeline::new(false, move |seen| {
        if !seen.uri.ends_with("/media") {
            return Reply::json(503, "");
        }
        signal.notify_one();
        Reply::json(200, first.as_str())
    })
    .await;
    fx.publish_rows().await;
    let mut state = ChangesLoop::default();
    let mut history = CandidateHistory::default();
    {
        let changes = fx.shared.detect_changes(&mut state);
        tokio::pin!(changes);
        tokio::select! {
            biased;
            () = observed.notified() => {}
            result = &mut changes => panic!("changes ended before shared page: {result:?}"),
        }
        let (collect, changes) = tokio::join!(biased; fx.shared.collect(&mut history), changes);
        changes.expect("change poll");
        let error = collect.expect_err("candidate continuation failed");
        assert!(hololive_shared::failure::render(&error).contains("unexpected status 503"));
    }
    assert_eq!(fx.server.requests("/media").len(), 2);
    assert_eq!(fx.server.requests("cursor=older").len(), 1);
    assert_eq!(fx.texts(BODIES).await, ["initial"]);
    assert_eq!(
        fx.texts("SELECT id::text FROM schedule_posters ORDER BY schedule_posters.id")
            .await,
        ["7", "599"]
    );
    assert!(!state.incomplete.is_empty());
    assert!(state.collected.is_empty());
    let metrics = fx.metrics();
    assert!(metrics.contains(r#"x_events_total{event="joined",task="collect"} 1"#));
    assert!(metrics.contains(r#"x_scans_total{result="completed",task="changes_media"} 1"#));
    assert!(metrics.contains(r#"x_scans_total{result="source_error",task="collect"} 1"#));
    assert!(metrics.contains(r#"x_events_total{event="partial",task="collect"} 1"#));
    assert!(metrics.contains(r#"x_attempts_total{result="failed",task="collect"} 1"#));
}

#[tokio::test]
async fn a_cut_off_walk_recovers_down_to_the_last_completed_mark() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let poll = AtomicUsize::new(0);
    let fx = Pipeline::new(false, move |seen| {
        let (results, bottom) = if seen.uri.ends_with("&cursor=recover") {
            let missed = status(602, 1_794_300_000, "missed");
            let before = status(600, 1_794_279_599, "before mark");
            (vec![missed, before], "beyond")
        } else if seen.uri.ends_with("/statuses?with_replies=1") {
            match poll.fetch_add(1, Ordering::Relaxed) {
                0 => {
                    let poster = status(599, 1_794_100_000, "Weekly schedule");
                    (vec![status(601, 1_794_279_600, "initial"), poster], "older")
                }
                1 => (vec![status(604, 1_794_366_000, "recent")], "partial"),
                _ => (vec![status(603, 1_794_350_000, "middle")], "recover"),
            }
        } else {
            return Reply::json(503, "");
        };
        let page = json!({"results": results, "cursor": {"bottom": bottom}});
        Reply::json(200, page.to_string())
    })
    .await;
    fx.publish_rows().await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("initial");
    assert!(state.incomplete.is_empty());
    assert_eq!(fx.texts(BODIES).await, ["initial"]);
    fx.next_poll();
    fx.shared.detect_changes(&mut state).await.expect("cut off");
    assert!(!state.incomplete.is_empty());
    assert_eq!(fx.texts(BODIES).await, ["initial", "recent"]);
    assert_eq!(fx.server.requests("&cursor=partial").len(), 1);
    fx.next_poll();
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("recovery");
    assert!(state.incomplete.is_empty());
    assert_eq!(fx.server.requests("&cursor=recover").len(), 1);
    assert!(fx.server.requests("&cursor=beyond").is_empty());
    assert_eq!(
        fx.texts(BODIES).await,
        ["before mark", "initial", "missed", "middle", "recent"]
    );
}

#[tokio::test]
async fn next_poll_recovers_older_changes_after_a_second_page_500() {
    use std::sync::atomic::Ordering;
    let (fx, recovered) = interrupted_timeline(
        Route::Statuses,
        &status(602, 1_794_366_000, "recent"),
        &status(601, 1_794_300_000, "earlier"),
    )
    .await;
    fx.publish_rows().await;
    let mut state = ChangesLoop::default();
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("partial poll");
    assert_saved_prefix(&fx, "recent").await;
    assert_eq!(fx.server.requests("&cursor=next%2Bpage").len(), 3);
    require_incomplete_metrics(&fx, &state, "source_error");
    let metrics = fx.metrics();
    assert!(metrics.contains(r#"x_scans_total{result="source_error",task="changes"} 1"#));
    assert!(metrics.contains(r#"x_events_total{event="partial",task="changes"} 1"#));
    assert!(metrics.contains(r#"x_scans_total{result="source_error",task="collect"} 0"#));
    assert!(fx.server.requests("/v1beta/decisions").is_empty());
    recovered.store(true, Ordering::Relaxed);
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("next poll");
    assert_eq!(fx.texts(BODIES).await, ["earlier", "recent"]);
    assert!(state.incomplete.is_empty());
    assert_eq!(state.collected.len(), 1);
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 2);
    assert_eq!(
        fx.texts("SELECT status FROM schedule_poster_posts").await,
        ["not_relevant"; 2]
    );
}

#[tokio::test]
async fn cursor_loops_and_midstream_source_errors_preserve_the_validated_prefix() {
    Box::pin(incomplete_prefix(false, 2, "cursor_loop")).await;
    Box::pin(incomplete_prefix(true, 1, "source_error")).await;
}

async fn incomplete_prefix(fail: bool, expected_count: usize, expected_result: &str) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let pages = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&pages);
    let fx = Pipeline::new(true, move |seen| incomplete_page(seen, &count, fail)).await;
    fx.publish_rows().await;
    let mut state = ChangesLoop::default();
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("partial cycle");
    assert_eq!(pages.load(Ordering::SeqCst), 2);
    assert_eq!(fx.texts(BODIES).await.len(), expected_count);
    require_incomplete_metrics(&fx, &state, expected_result);
}

fn incomplete_page(
    seen: &crate::tests::server::Seen,
    count: &std::sync::atomic::AtomicUsize,
    fail: bool,
) -> Reply {
    use std::sync::atomic::Ordering;
    if !seen.path().ends_with("/statuses") {
        return Reply::json(503, "");
    }
    let page = count.fetch_add(1, Ordering::SeqCst) + 1;
    if fail && page == 2 {
        return Reply::json(503, "");
    }
    Reply::json(200, json!({"results": [status(600 + u64::try_from(page).expect("page index"), 1_794_279_600, "変更")], "cursor": {"bottom": "same-cursor"}}).to_string())
}

#[tokio::test]
async fn validated_x_prefix_survives_official_and_enrichment_query_failures() {
    Box::pin(prefix_after_dependency_failure(false)).await;
    Box::pin(prefix_after_dependency_failure(true)).await;
}

async fn prefix_after_dependency_failure(linked: bool) {
    use std::sync::atomic::Ordering;
    let text = if linked {
        "配信 https://youtu.be/abcdefghijk"
    } else {
        "配信"
    };
    let (fx, pages) = dependency_failure_fixture(text).await;
    let mut state = ChangesLoop::default();
    assert!(fx.shared.detect_changes(&mut state).await.is_err());
    assert_saved_prefix(&fx, text).await;
    assert_eq!(pages.load(Ordering::SeqCst), 2);
    require_incomplete_metrics(&fx, &state, "source_error");
}

fn require_incomplete_metrics(fx: &Pipeline, state: &ChangesLoop, result: &str) {
    assert!(state.collected.is_empty());
    assert!(fx.metrics().contains(&format!(
        "hololive_schedule_poster_collection_total{{result=\"{result}\"}} 1"
    )));
    assert!(
        fx.metrics()
            .contains("hololive_schedule_poster_collection_last_completed_timestamp_seconds 0")
    );
}

async fn assert_saved_prefix(fx: &Pipeline, text: &str) {
    assert_eq!(fx.texts(BODIES).await, [text]);
    assert_eq!(
        fx.texts("SELECT status FROM schedule_poster_posts").await,
        ["unjudged"]
    );
}

async fn dependency_failure_fixture(
    text: &str,
) -> (Pipeline, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use hololive_db::postgres::{Querier, Statement};

    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let first =
        json!({"results": [status(801, 1_794_279_600, text)], "cursor": {"bottom": "next-page"}})
            .to_string();
    let pages = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&pages);
    let fx = Pipeline::new(true, move |seen| {
        if seen.path().ends_with("/statuses") && count.fetch_add(1, Ordering::SeqCst) == 0 {
            Reply::json(200, first.as_str())
        } else {
            Reply::json(503, "")
        }
    })
    .await;
    fx.publish_rows().await;
    fx.db
        .pool()
        .acquire()
        .await
        .expect("admin")
        .execute(
            &Statement::asset("REVOKE SELECT ON youtube_schedule_items FROM hololive_runtime"),
            &[],
        )
        .await
        .expect("fail independent official dependency");
    (fx, pages)
}

#[tokio::test]
async fn reply_timestamps_keep_the_twenty_page_walk_open_until_the_floor() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let calls = AtomicUsize::new(0);
    let fx = Pipeline::new(false, move |seen| {
        if !seen.path().starts_with("/api.fxtwitter.com/") {
            return Reply::json(503, "");
        }
        assert!(seen.uri.contains("?with_replies=1"));
        let page = calls.fetch_add(1, Ordering::SeqCst) + 1;
        let mut reply = status(302, 1_794_369_600, "水曜の追記");
        reply["replying_to"] = json!({"status": "301"});
        let head = status(301, 1_794_193_200, "週間スケジュール");
        let results = if page == 20 {
            reply["created_timestamp"] = json!(1_794_000_000);
            vec![status(304, 1_794_300_000, "火曜の変更"), reply]
        } else if page == 1 {
            vec![status(303, 1_794_366_000, "水曜の告知"), head, reply]
        } else {
            vec![head, reply]
        };
        Reply::json(
            200,
            json!({"results": results, "cursor": {"bottom": format!("page-{page}")}}).to_string(),
        )
    })
    .await;
    fx.publish_rows().await;
    let mut state = ChangesLoop::default();
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("complete range");
    assert_eq!(fx.server.requests("/statuses").len(), 20);
    assert_eq!(fx.texts(BODIES).await, ["水曜の告知", "火曜の変更"]);
    assert_eq!(state.collected.len(), 1);
    assert!(
        fx.metrics()
            .contains("hololive_schedule_poster_collection_total{result=\"completed\"} 1")
    );
    assert!(
        !fx.metrics()
            .contains("hololive_schedule_poster_collection_last_completed_timestamp_seconds 0")
    );
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 0);
}
