use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::json;
use time::OffsetDateTime;
use tokio::time::{Instant, advance, pause, resume, sleep, timeout_at};

use super::{purge_cutoff, take_page};
use crate::admin::scheduleposter::config::Target;
use crate::admin::scheduleposter::source::decode_status_page;
use crate::admin::scheduleposter::tests::harness::{date, go_testdata};
use crate::admin::scheduleposter::tests::pipeline::{
    Pipeline, SOPHIA_CHANNEL, SOPHIA_USER, interrupted_timeline, now,
};
use crate::admin::scheduleposter::tests::server::Reply;
use crate::scheduleposter::{Candidate, ReviewStatus};

const POSTER_ID: i64 = 2_119_784_604_752_343_207;

fn page(cursor: &str) -> Reply {
    let name = match cursor {
        "" => "statuses_page1.json",
        "page2" => "statuses_page2.json",
        "page3" => "statuses_page3.json",
        _ => return Reply::json(404, ""),
    };
    Reply::json(200, std::fs::read(go_testdata(name)).expect("page"))
}

fn cursor(uri: &str) -> &str {
    uri.split_once("&cursor=").map_or("", |(_, cursor)| cursor)
}

#[tokio::test]
async fn collect_stores_only_recent_own_poster_originals() {
    let fx = Pipeline::new(false, |seen| {
        if seen.path() == format!("/api.fxtwitter.com/2/profile/id:{SOPHIA_USER}/statuses") {
            page(cursor(&seen.uri))
        } else {
            Reply::json(404, "")
        }
    })
    .await;
    fx.shared.collect().await.expect("collect");
    let cursors: Vec<String> = fx
        .server
        .requests("/statuses")
        .iter()
        .map(|seen| cursor(&seen.uri).to_owned())
        .collect();
    assert_eq!(cursors, ["", "page2", "page3"]);
    assert_eq!(
        fx.texts("SELECT id::text FROM schedule_posters ORDER BY id")
            .await,
        [POSTER_ID.to_string()]
    );
    let poster = fx.shared.store.get(POSTER_ID).await.expect("poster");
    assert_eq!(
        poster.candidate,
        Candidate {
            id: POSTER_ID,
            channel_id: SOPHIA_CHANNEL.to_owned(),
            x_user_id: SOPHIA_USER.to_owned(),
            post_url: format!("https://x.com/i/status/{POSTER_ID}"),
            image_url: "https://pbs.twimg.com/media/HWr8oRIa0AAlqaZ.jpg?name=orig".to_owned(),
            text_excerpt: "🌟週間スケジュール🌟\n　11/9(月) ～ 11/15(日)".to_owned(),
            posted_at: OffsetDateTime::from_unix_timestamp(1_794_231_008).expect("posted"),
        }
    );
    assert_eq!(poster.review_status, ReviewStatus::Pending);
    fx.shared.collect().await.expect("second collect");
    assert_eq!(
        fx.texts("SELECT id::text FROM schedule_posters")
            .await
            .len(),
        1
    );
}

#[tokio::test]
async fn next_poll_recovers_older_candidates_after_a_second_page_500() {
    let poster = |id: i64, posted: i64| {
        json!({
            "id": id.to_string(), "text": "Weekly schedule", "created_timestamp": posted,
            "author": {"id": SOPHIA_USER},
            "media": {"photos": [{"type": "photo", "url": "https://pbs.twimg.com/media/weekly.jpg"}]}
        })
    };
    let (fx, recovered) = interrupted_timeline(
        false,
        &poster(POSTER_ID, 1_794_231_008),
        &poster(POSTER_ID - 1, 1_794_221_008),
    )
    .await;
    let ids = "SELECT id::text FROM schedule_posters ORDER BY id";
    let error = fx
        .shared
        .collect()
        .await
        .expect_err("second page unavailable");
    assert!(hololive_shared::failure::render(&error).contains("unexpected status 500"));
    assert_eq!(fx.texts(ids).await, [POSTER_ID.to_string()]);
    assert_eq!(fx.server.requests("&cursor=next%2Bpage").len(), 3);
    recovered.store(true, Ordering::Relaxed);
    fx.shared.collect().await.expect("next poll");
    assert_eq!(
        fx.texts(ids).await,
        [(POSTER_ID - 1).to_string(), POSTER_ID.to_string()]
    );
}

#[tokio::test]
async fn timeline_retries_one_500_with_the_same_cursor_and_counts_both_attempts() {
    let failed = AtomicBool::new(false);
    let fx = Pipeline::new(false, move |seen| match cursor(&seen.uri) {
        "page2" if !failed.swap(true, Ordering::Relaxed) => Reply::json(500, ""),
        c => page(c),
    })
    .await;
    fx.shared.collect().await.expect("recovered timeline");
    let requests = fx.server.requests("/statuses");
    let cursors: Vec<_> = requests.iter().map(|r| cursor(&r.uri)).collect();
    assert_eq!(cursors, ["", "page2", "page2", "page3"]);
    assert_eq!(requests[1].uri, requests[2].uri);
    assert!(
        requests
            .iter()
            .all(|r| r.method == "GET" && r.uri.contains("?with_replies=1"))
    );
    assert_eq!(
        fx.texts("SELECT id::text FROM schedule_posters").await,
        [POSTER_ID.to_string()]
    );
    let metrics = fx.metrics();
    for (result, count) in [("failed", 1), ("succeeded", 3)] {
        let want = format!(
            r#"hololive_schedule_poster_x_pages_total{{channel_id="{SOPHIA_CHANNEL}",result="{result}"}} {count}"#
        );
        assert!(metrics.lines().any(|line| line == want), "{metrics}");
    }
}

#[tokio::test]
async fn timeline_does_not_start_a_request_after_the_page_deadline() {
    let fx = Pipeline::new(false, |_| {
        Reply::json(200, "{}").delayed(Duration::from_secs(5))
    })
    .await;
    let target = &fx.shared.config.targets[0];
    let expired = fx
        .shared
        .statuses(target, "", Instant::now())
        .await
        .expect_err("expired deadline");
    assert!(!expired.retryable);
    assert!(fx.server.requests("/statuses").is_empty());

    pause();
    let deadline = Instant::now() + Duration::from_secs(1);
    let slow = fx
        .shared
        .statuses(target, "", deadline)
        .await
        .expect_err("time limit");
    std::assert_matches!(
        slow.source,
        super::SourceError::Incomplete("page deadline elapsed")
    );
    assert!(!slow.retryable);
    resume();
}

async fn wait_for_failed_page(fx: &Pipeline) {
    let marker = format!(
        r#"hololive_schedule_poster_x_pages_total{{channel_id="{SOPHIA_CHANNEL}",result="failed"}} 1"#
    );
    while !fx.metrics().lines().any(|line| line == marker) {
        sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn timeline_backoff_is_cancelled_with_the_scan() {
    let fx = Pipeline::new(false, |_| Reply::json(500, "")).await;
    let target = &fx.shared.config.targets[0];
    tokio::select! {
        _ = fx.shared.collect_pages(target, 1, |_| false) => panic!("scan ended before cancellation"),
        () = wait_for_failed_page(&fx) => {}
    }
    pause();
    advance(Duration::from_secs(35)).await;
    tokio::task::yield_now().await;
    resume();
    assert_eq!(fx.server.requests("/statuses").len(), 1);
}

#[tokio::test]
async fn timeline_retry_uses_the_original_page_deadline() {
    let first = AtomicBool::new(true);
    let fx = Pipeline::new(false, move |_| {
        if first.swap(false, Ordering::Relaxed) {
            Reply::json(500, "")
        } else {
            Reply::json(200, "{}").delayed(Duration::from_secs(60))
        }
    })
    .await;
    let start = Instant::now();
    let target = &fx.shared.config.targets[0];
    let scan = fx.shared.collect_pages(target, 1, |_| false);
    tokio::pin!(scan);
    tokio::select! {
        _ = &mut scan => panic!("scan ended before retry"),
        () = wait_for_failed_page(&fx) => {}
    }
    pause();
    let end = timeout_at(
        start + super::REQUEST_TIMEOUT + Duration::from_millis(500),
        scan,
    )
    .await
    .expect("retry must not get a new time budget");
    resume();
    assert!(matches!(
        end,
        super::PageEnd::SourceError(super::SourceError::Incomplete("page deadline elapsed"))
    ));
    assert!(fx.metrics().contains(r#"result="failed"} 2"#));
}

#[tokio::test]
async fn timeline_shares_five_retries_across_pages_and_resets_on_the_next_poll() {
    let calls = AtomicUsize::new(0);
    let fx = Pipeline::new(false, move |seen| {
        match calls.fetch_add(1, Ordering::Relaxed) {
            2 | 5 | 9.. => page(cursor(&seen.uri)),
            _ => Reply::json(500, ""),
        }
    })
    .await;
    fx.shared
        .collect()
        .await
        .expect_err("retry limit on page 3");
    let requests = fx.server.requests("/statuses");
    let cursors: Vec<_> = requests.iter().map(|r| cursor(&r.uri)).collect();
    assert_eq!(
        cursors,
        ["", "", "", "page2", "page2", "page2", "page3", "page3"]
    );
    fx.shared.collect().await.expect("fresh retry budget");
    let requests = fx.server.requests("/statuses");
    let cursors: Vec<_> = requests[8..].iter().map(|r| cursor(&r.uri)).collect();
    assert_eq!(cursors, ["", "", "page2", "page3"]);
}

#[tokio::test]
async fn lookback_spanning_twelve_pages_completes_and_keeps_every_recent_poster() {
    let fx = Pipeline::new(false, |seen| {
        let index = cursor(&seen.uri).parse::<i64>().unwrap_or_default();
        let page = json!({
            "results": [{
                "id": (POSTER_ID + index).to_string(), "text": "Weekly schedule",
                "created_timestamp": now().unix_timestamp() - (index * 18 + 1) * 3600,
                "author": {"id": SOPHIA_USER},
                "media": {"photos": [{"type": "photo", "url": "https://pbs.twimg.com/media/weekly.jpg"}]}
            }],
            "cursor": {"bottom": (index + 1).to_string()}
        });
        Reply::json(200, page.to_string())
    })
    .await;
    fx.shared
        .collect()
        .await
        .expect("lookback reached on page 12");
    assert_eq!(fx.server.requests("/statuses").len(), 12);
    assert_eq!(
        fx.texts("SELECT id::text FROM schedule_posters")
            .await
            .len(),
        11
    );
}

#[tokio::test]
async fn target_collection_keeps_candidates_and_distinguishes_the_last_page_from_a_cutoff() {
    let numbered = |pages: usize| (1..=pages).map(|page| page.to_string());
    let last_page = numbered(19).chain([String::new()]).collect();
    Box::pin(assert_pages(last_page, 20, None)).await;
    Box::pin(assert_pages(numbered(20).collect(), 20, Some("max_pages"))).await;
    let repeated = vec!["1".to_owned(), "1".to_owned()];
    Box::pin(assert_pages(repeated, 2, Some("cursor_loop"))).await;
    Box::pin(assert_pages(vec!["1".to_owned()], 2, Some(SOPHIA_USER))).await;
}

async fn assert_pages(cursors: Vec<String>, requests: usize, expected_error: Option<&str>) {
    let pages = cursors.len();
    let fx = Pipeline::new(false, move |seen| {
        let index = cursor(&seen.uri).parse::<usize>().unwrap_or_default();
        let Some(bottom) = cursors.get(index) else {
            return Reply::json(503, "");
        };
        let id = POSTER_ID + i64::try_from(index).expect("small index");
        let page = serde_json::json!({
            "results": [{
                "id": id.to_string(), "text": "Weekly schedule", "created_timestamp": 1_794_231_008,
                "author": {"id": SOPHIA_USER},
                "media": {"photos": [{"type": "photo", "url": "https://pbs.twimg.com/media/weekly.jpg"}]}
            }],
            "cursor": {"bottom": bottom}
        });
        Reply::json(200, page.to_string())
    }).await;
    let result = fx.shared.collect().await;
    if let Some(reason) = expected_error {
        let error = hololive_shared::failure::render(&result.expect_err("incomplete pages"));
        assert!(error.contains(reason), "{error}");
    } else {
        result.expect("complete at the limit");
    }
    assert_eq!(fx.server.requests("/statuses").len(), requests);
    assert_eq!(
        fx.texts("SELECT id::text FROM schedule_posters")
            .await
            .len(),
        pages
    );
}

#[tokio::test]
async fn collect_reports_a_failing_page_and_keeps_going() {
    let fx = Pipeline::new(false, |_| Reply::json(503, "")).await;
    let error = fx.shared.collect().await.expect_err("page fails");
    assert!(hololive_shared::failure::render(&error).contains(SOPHIA_USER));
    assert_eq!(
        fx.texts("SELECT id::text FROM schedule_posters").await,
        [] as [String; 0]
    );
    let metrics = fx.metrics();
    assert!(
        metrics
            .lines()
            .any(|got| got == r#"hololive_schedule_poster_x_pages_total{channel_id="UCROQtXcp2loQEmvpe5rhJzQ",result="failed"} 1"#),
        "{metrics}"
    );
}

#[test]
fn purge_cutoff_takes_the_seoul_calendar_day_sixty_days_back() {
    let at = |unix: i64| OffsetDateTime::from_unix_timestamp(unix).expect("instant");
    let cases = [
        (1_794_409_199, "2026-09-12"),
        (1_794_409_200, "2026-09-13"),
        (1_794_412_800, "2026-09-13"),
        (1_794_441_599, "2026-09-13"),
        (1_794_441_600, "2026-09-13"),
    ];
    for (unix, want) in cases {
        assert_eq!(purge_cutoff(at(unix)), date(want), "{unix}");
    }
}

#[test]
fn an_old_thread_head_above_a_recent_reply_does_not_end_the_page_walk() {
    let target = Target {
        x_user_id: SOPHIA_USER.to_owned(),
        channel_id: SOPHIA_CHANNEL.to_owned(),
        ..Target::default()
    };
    let cutoff = OffsetDateTime::from_unix_timestamp(1_794_000_000).expect("cutoff");
    let page = |results: serde_json::Value| {
        decode_status_page(
            json!({"results": results, "cursor": {"bottom": "next"}})
                .to_string()
                .as_bytes(),
        )
        .expect("page")
    };
    let author = json!({"id": SOPHIA_USER});
    let threaded = page(json!([
        {"id": "401", "text": "週間スケジュール", "created_timestamp": 1_793_900_000, "author": author},
        {"id": "402", "text": "追記", "created_timestamp": 1_794_100_000, "author": author, "replying_to": {"status": "401"}},
    ]));
    let mut candidates = Vec::new();
    assert!(!take_page(&threaded, &target, cutoff, &mut candidates));
    let old = page(json!([
        {"id": "403", "text": "前の週", "created_timestamp": 1_793_800_000, "author": author},
        {"id": "404", "text": "前の返信", "created_timestamp": 1_793_850_000, "author": author, "replying_to": {"status": "403"}},
    ]));
    assert!(take_page(&old, &target, cutoff, &mut candidates));
    assert_eq!(candidates, Vec::<Candidate>::new());
}
