use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use hololive_api_shared::scheduleposter::{Candidate, ReviewStatus};
use serde_json::json;
use time::OffsetDateTime;
use tokio::time::{Instant, advance, interval, pause, resume, sleep, timeout_at};

use super::{CandidateHistory, next_round, purge_cutoff, take_page};
use crate::config::Target;
use crate::metrics::TimelineTask::{Changes, ChangesMedia, Collect, Recollect};
use crate::source::{REQUEST_TIMEOUT, Route, SourceError, decode_status_page};
use crate::tests::harness::{date, go_testdata};
use crate::tests::pipeline::{Pipeline, SOPHIA_CHANNEL, SOPHIA_USER, interrupted_timeline, now};
use crate::tests::server::Reply;

mod incremental;
mod reuse;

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
    uri.split_once("cursor=").map_or("", |(_, cursor)| cursor)
}

#[tokio::test]
async fn collect_stores_only_recent_own_poster_originals() {
    let fx = Pipeline::new(false, |seen| {
        if seen.path() == format!("/api.fxtwitter.com/2/profile/id:{SOPHIA_USER}/media") {
            page(cursor(&seen.uri))
        } else {
            Reply::json(404, "")
        }
    })
    .await;
    let mut history = CandidateHistory::default();
    fx.shared.collect(&mut history).await.expect("collect");
    let cursors: Vec<String> = fx
        .server
        .requests("/api.fxtwitter.com/")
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
    fx.shared
        .collect(&mut history)
        .await
        .expect("second collect");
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
        Route::Media,
        &poster(POSTER_ID, 1_794_231_008),
        &poster(POSTER_ID - 1, 1_794_221_008),
    )
    .await;
    let ids = "SELECT id::text FROM schedule_posters ORDER BY id";
    let mut history = CandidateHistory::default();
    let error = fx
        .shared
        .collect(&mut history)
        .await
        .expect_err("second page unavailable");
    assert!(hololive_shared::failure::render(&error).contains("unexpected status 500"));
    assert_eq!(fx.texts(ids).await, [POSTER_ID.to_string()]);
    assert_eq!(fx.server.requests("cursor=next%2Bpage").len(), 3);
    let metrics = fx.metrics();
    assert_page_episodes(&metrics, 1, 1);
    assert!(metrics.contains(&format!(
        r#"x_pages_total{{channel_id="{SOPHIA_CHANNEL}",result="failed",route="media"}} 3"#
    )));
    assert!(metrics.contains(r#"x_scans_total{result="source_error",task="collect"} 1"#));
    assert!(metrics.contains(r#"x_events_total{event="partial",task="collect"} 1"#));
    assert!(metrics.contains(r#"x_scans_total{result="source_error",task="changes_media"} 0"#));
    recovered.store(true, Ordering::Relaxed);
    fx.shared.collect(&mut history).await.expect("next poll");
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
    fx.shared
        .collect(&mut CandidateHistory::default())
        .await
        .expect("recovered timeline");
    let requests = fx.server.requests("/api.fxtwitter.com/");
    let cursors: Vec<_> = requests.iter().map(|r| cursor(&r.uri)).collect();
    assert_eq!(cursors, ["", "page2", "page2", "page3"]);
    assert_eq!(requests[1].uri, requests[2].uri);
    assert!(
        requests
            .iter()
            .all(|r| r.method == "GET" && r.path().ends_with("/media"))
    );
    assert_eq!(
        fx.texts("SELECT id::text FROM schedule_posters").await,
        [POSTER_ID.to_string()]
    );
    let metrics = fx.metrics();
    for (result, count) in [("failed", 1), ("succeeded", 3)] {
        let want = format!(
            r#"hololive_schedule_poster_x_pages_total{{channel_id="{SOPHIA_CHANNEL}",result="{result}",route="media"}} {count}"#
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
    let cursor = Arc::<str>::default();
    let mut budget = 5;
    let expired = fx
        .shared
        .timeline_page(Collect, target, &cursor, 1, Instant::now(), &mut budget)
        .await
        .expect_err("expired deadline");
    assert_matches_deadline(&expired);
    assert!(fx.server.requests("/api.fxtwitter.com/").is_empty());

    pause();
    let deadline = Instant::now() + Duration::from_secs(1);
    let slow = fx
        .shared
        .timeline_page(Collect, target, &cursor, 1, deadline, &mut budget)
        .await
        .expect_err("time limit");
    assert_matches_deadline(&slow);
    resume();
    assert_page_episodes(&fx.metrics(), 0, 1);
}

fn assert_page_episodes(metrics: &str, succeeded: u64, failed: u64) {
    for (result, count) in [("succeeded", succeeded), ("failed", failed)] {
        let want = format!(
            r#"hololive_schedule_poster_x_page_episodes_total{{channel_id="{SOPHIA_CHANNEL}",result="{result}",route="media"}} {count}"#
        );
        assert!(metrics.lines().any(|line| line == want), "{metrics}");
    }
}

fn assert_matches_deadline(error: &SourceError) {
    std::assert_matches!(error, SourceError::Incomplete("page deadline elapsed"));
}

async fn wait_for_failed_page(fx: &Pipeline) {
    let marker = format!(
        r#"hololive_schedule_poster_x_pages_total{{channel_id="{SOPHIA_CHANNEL}",result="failed",route="media"}} 1"#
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
        _ = fx.shared.collect_pages(Collect, target, 1, |_| false) => panic!("scan ended before cancellation"),
        () = wait_for_failed_page(&fx) => {}
    }
    pause();
    advance(Duration::from_secs(35)).await;
    tokio::task::yield_now().await;
    resume();
    assert_eq!(fx.server.requests("/api.fxtwitter.com/").len(), 1);
    let metrics = fx.metrics();
    assert!(metrics.contains(r#"x_events_total{event="cancelled",task="collect"} 1"#));
    assert!(metrics.contains(r#"x_attempts_total{result="cancelled",task="collect"} 0"#));
    assert_page_episodes(&metrics, 0, 0);
    assert!(metrics.contains(r#"x_attempts_total{result="failed",task="collect"} 1"#));
}

#[tokio::test(start_paused = true)]
async fn timeline_response_ready_at_thirty_seconds_is_too_late() {
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let error = super::timeline::before_deadline(deadline, async {
        sleep(Duration::from_secs(30)).await;
        decode_status_page(b"{}").expect("page")
    })
    .await
    .expect_err("response at deadline");
    assert_matches_deadline(&error);
    assert_eq!(Instant::now(), deadline);
}

#[tokio::test]
async fn timeline_waiter_cannot_consume_a_buffered_success_at_its_deadline() {
    let fx = Pipeline::new(false, |_| Reply::json(200, "{}")).await;
    let target = &fx.shared.config.targets[0];
    let cursor = Arc::<str>::default();
    let mut owner_budget = 5;
    let mut waiter_budget = 5;
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let owner = fx
        .shared
        .timeline_page(Collect, target, &cursor, 1, deadline, &mut owner_budget);
    let waiter = fx.shared.timeline_page(
        ChangesMedia,
        target,
        &cursor,
        1,
        deadline,
        &mut waiter_budget,
    );
    tokio::pin!(owner, waiter);
    tokio::select! {
        biased;
        _ = &mut owner => panic!("owner finished before the waiter joined"),
        _ = &mut waiter => panic!("waiter finished before the owner"),
        () = std::future::ready(()) => {}
    }
    owner.await.expect("owner received page");
    pause();
    advance(deadline - Instant::now()).await;
    let error = waiter.await.expect_err("late waiter");
    resume();
    assert_matches_deadline(&error);
    assert_eq!(fx.server.requests("/api.fxtwitter.com/").len(), 1);
    assert_page_episodes(&fx.metrics(), 1, 0);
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
    let scan = fx.shared.collect_pages(Collect, target, 1, |_| false);
    tokio::pin!(scan);
    tokio::select! {
        _ = &mut scan => panic!("scan ended before retry"),
        () = wait_for_failed_page(&fx) => {}
    }
    pause();
    let end = timeout_at(start + REQUEST_TIMEOUT + Duration::from_millis(500), scan)
        .await
        .expect("retry must not get a new time budget");
    resume();
    assert!(matches!(
        end,
        super::PageEnd::SourceError(error) if matches!(*error, SourceError::Incomplete("page deadline elapsed"))
    ));
    assert!(fx.metrics().contains(r#"result="failed",route="media"} 2"#));
}

#[tokio::test]
async fn timeline_late_wake_skips_the_retry_without_counting_a_request() {
    let fx = Pipeline::new(false, |_| Reply::json(500, "")).await;
    let target = &fx.shared.config.targets[0];
    let scan = fx.shared.collect_pages(Collect, target, 1, |_| false);
    tokio::pin!(scan);
    tokio::select! {
        _ = &mut scan => panic!("scan ended before retry"),
        () = wait_for_failed_page(&fx) => {}
    }
    pause();
    advance(Duration::from_secs(30)).await;
    let end = scan.await;
    resume();
    assert!(matches!(end, super::PageEnd::SourceError(_)));
    assert_eq!(fx.server.requests("/api.fxtwitter.com/").len(), 1);
    let metrics = fx.metrics();
    assert_page_episodes(&metrics, 0, 1);
    for (event, count) in [("eligible", 1), ("retried", 0), ("deadline_skipped", 1)] {
        assert!(metrics.contains(&format!(
            r#"x_events_total{{event="{event}",task="collect"}} {count}"#
        )));
    }
}

#[tokio::test]
async fn timeline_overlap_shares_one_retry_but_not_the_scans_or_next_poll() {
    let first = AtomicBool::new(true);
    let fx = Pipeline::new(false, move |_| {
        if first.swap(false, Ordering::Relaxed) {
            Reply::json(500, "")
        } else {
            Reply::json(200, "{}")
        }
    })
    .await;
    let target = &fx.shared.config.targets[0];
    let (collect, changes) = tokio::join!(
        biased;
        fx.shared.collect_pages(Collect, target, 1, |_| false),
        fx.shared.collect_pages(ChangesMedia, target, 1, |_| false),
    );
    assert!(matches!(collect, super::PageEnd::Completed));
    assert!(matches!(changes, super::PageEnd::Completed));
    assert_eq!(fx.server.requests("/api.fxtwitter.com/").len(), 2);
    let metrics = fx.metrics();
    for task in ["collect", "changes_media"] {
        assert!(metrics.contains(&format!(
            r#"x_scans_total{{result="completed",task="{task}"}} 1"#
        )));
    }
    for result in ["succeeded", "failed"] {
        assert!(metrics.contains(&format!(
            r#"x_pages_total{{channel_id="{SOPHIA_CHANNEL}",result="{result}",route="media"}} 1"#
        )));
        assert!(metrics.contains(&format!(
            r#"x_attempts_total{{result="{result}",task="collect"}} 1"#
        )));
        assert!(metrics.contains(&format!(
            r#"x_attempts_total{{result="{result}",task="changes_media"}} 0"#
        )));
    }
    assert!(metrics.contains(r#"x_events_total{event="retried",task="collect"} 1"#));
    assert!(metrics.contains(r#"x_events_total{event="recovered",task="collect"} 1"#));
    assert_page_episodes(&metrics, 1, 0);
    assert!(metrics.contains(r#"x_events_total{event="joined",task="changes_media"} 1"#));
    fx.next_poll();
    let next = fx
        .shared
        .collect_pages(ChangesMedia, target, 1, |_| false)
        .await;
    assert!(matches!(next, super::PageEnd::Completed));
    assert_eq!(fx.server.requests("/api.fxtwitter.com/").len(), 3);
}

#[tokio::test]
async fn timeline_shared_500_does_not_borrow_the_waiters_retry_budget() {
    let fx = Pipeline::new(false, |_| Reply::json(500, "")).await;
    let target = &fx.shared.config.targets[0];
    let cursor = Arc::<str>::default();
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let mut exhausted = 0;
    let mut available = 5;
    let pages: [_; 2] = tokio::join!(
        biased;
        fx.shared.timeline_page(Collect, target, &cursor, 1, deadline, &mut exhausted),
        fx.shared.timeline_page(ChangesMedia, target, &cursor, 1, deadline, &mut available),
    )
    .into();
    for page in pages {
        std::assert_matches!(*page.expect_err("terminal 500"), SourceError::Status(500));
    }
    assert_eq!(fx.server.requests("/api.fxtwitter.com/").len(), 1);
    assert_eq!(available, 5);
    let metrics = fx.metrics();
    assert!(metrics.contains(r#"x_events_total{event="joined",task="changes_media"} 1"#));
    assert!(metrics.contains(r#"x_events_total{event="retried",task="changes_media"} 0"#));
    assert_page_episodes(&metrics, 0, 1);
}

#[tokio::test]
async fn timeline_distinct_cursors_and_accounts_do_not_join() {
    let fx = Pipeline::new(false, |_| Reply::json(200, "{}")).await;
    let target = &fx.shared.config.targets[0];
    let other = Target {
        x_user_id: "1234".to_owned(),
        ..Target::default()
    };
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let a = Arc::<str>::from("a");
    let b = Arc::<str>::from("b");
    let (mut one, mut two, mut three) = (5, 5, 5);
    let (first, second, third) = tokio::join!(
        fx.shared
            .timeline_page(Collect, target, &a, 1, deadline, &mut one),
        fx.shared
            .timeline_page(ChangesMedia, target, &b, 1, deadline, &mut two),
        fx.shared
            .timeline_page(ChangesMedia, &other, &a, 1, deadline, &mut three),
    );
    first.expect("first cursor");
    second.expect("second cursor");
    third.expect("other account");
    assert_eq!(fx.server.requests("cursor=a").len(), 2);
    assert_eq!(fx.server.requests("cursor=b").len(), 1);
    assert_eq!(fx.server.requests("id:1234/media").len(), 1);
}

#[tokio::test]
async fn timeline_cancelled_owner_releases_waiters_and_the_next_read_is_fresh() {
    let observed = Arc::new(tokio::sync::Notify::new());
    let signal = Arc::clone(&observed);
    let first = AtomicBool::new(true);
    let fx = Pipeline::new(false, move |_| {
        if first.swap(false, Ordering::Relaxed) {
            signal.notify_one();
            Reply::json(200, "{}").delayed(REQUEST_TIMEOUT)
        } else {
            Reply::json(200, "{}")
        }
    })
    .await;
    let target = &fx.shared.config.targets[0];
    let mut owner = Box::pin(fx.shared.collect_pages(Collect, target, 1, |_| false));
    let waiter = fx.shared.collect_pages(ChangesMedia, target, 1, |_| false);
    tokio::pin!(waiter);
    tokio::select! {
       biased;
        _ = &mut owner => panic!("owner completed before cancellation"),
        _ = &mut waiter => panic!("waiter completed before cancellation"),
        _ = fx.shared.collect_pages(ChangesMedia, target, 1, |_| false) => panic!("extra waiter ended"),
        () = observed.notified() => {}
    }
    let requests = fx.server.requests("/api.fxtwitter.com/");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    let metrics = fx.metrics();
    assert!(metrics.contains(r#"x_events_total{event="joined",task="changes_media"} 2"#));
    assert!(metrics.contains(r#"x_events_total{event="cancelled",task="changes_media"} 0"#));
    drop(owner);
    let end = waiter.await;
    assert!(matches!(
        end,
        super::PageEnd::SourceError(error) if matches!(*error, SourceError::Incomplete("page owner cancelled"))
    ));
    let metrics = fx.metrics();
    assert_page_episodes(&metrics, 0, 0);
    for (result, count) in [("cancelled", 1), ("succeeded", 0), ("failed", 0)] {
        assert!(metrics.contains(&format!(
            r#"x_pages_total{{channel_id="{SOPHIA_CHANNEL}",result="{result}",route="media"}} {count}"#
        )));
        assert!(metrics.contains(&format!(
            r#"x_attempts_total{{result="{result}",task="collect"}} {count}"#
        )));
        assert!(metrics.contains(&format!(
            r#"x_attempts_total{{result="{result}",task="changes_media"}} 0"#
        )));
    }
    let next = fx
        .shared
        .collect_pages(ChangesMedia, target, 1, |_| false)
        .await;
    assert!(matches!(next, super::PageEnd::Completed));
    assert_eq!(fx.server.requests("/api.fxtwitter.com/").len(), 2);
    let metrics = fx.metrics();
    assert!(metrics.contains(r#"x_events_total{event="cancelled",task="collect"} 1"#));
    assert!(metrics.contains(r#"x_scans_total{result="source_error",task="changes_media"} 1"#));
    assert!(metrics.contains(r#"x_attempts_total{result="succeeded",task="changes_media"} 1"#));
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
    let mut history = CandidateHistory::default();
    fx.shared
        .collect(&mut history)
        .await
        .expect_err("retry limit on page 3");
    let requests = fx.server.requests("/api.fxtwitter.com/");
    let cursors: Vec<_> = requests.iter().map(|r| cursor(&r.uri)).collect();
    assert_eq!(
        cursors,
        ["", "", "", "page2", "page2", "page2", "page3", "page3"]
    );
    fx.next_poll();
    fx.shared
        .collect(&mut history)
        .await
        .expect("fresh retry budget");
    let requests = fx.server.requests("/api.fxtwitter.com/");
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
    let mut history = CandidateHistory::default();
    fx.shared
        .collect(&mut history)
        .await
        .expect("lookback reached on page 12");
    assert_eq!(fx.server.requests("/api.fxtwitter.com/").len(), 12);
    assert_eq!(
        fx.texts("SELECT id::text FROM schedule_posters")
            .await
            .len(),
        11
    );
    fx.next_poll();
    fx.shared.collect(&mut history).await.expect("unchanged");
    let requests = fx.server.requests("/api.fxtwitter.com/");
    assert_eq!(requests.len(), 13);
    assert_eq!(cursor(&requests[12].uri), "");
    assert!(
        fx.metrics()
            .contains(r#"x_events_total{event="unchanged",task="collect"} 1"#)
    );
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
    let result = fx.shared.collect(&mut CandidateHistory::default()).await;
    if let Some(reason) = expected_error {
        let error = hololive_shared::failure::render(&result.expect_err("incomplete pages"));
        assert!(error.contains(reason), "{error}");
    } else {
        result.expect("complete at the limit");
    }
    assert_eq!(fx.server.requests("/api.fxtwitter.com/").len(), requests);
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
    let error = fx
        .shared
        .collect(&mut CandidateHistory::default())
        .await
        .expect_err("page fails");
    assert!(hololive_shared::failure::render(&error).contains(SOPHIA_USER));
    assert_eq!(
        fx.texts("SELECT id::text FROM schedule_posters").await,
        [] as [String; 0]
    );
    let metrics = fx.metrics();
    assert!(
        metrics
            .lines()
            .any(|got| got == r#"hololive_schedule_poster_x_pages_total{channel_id="UCROQtXcp2loQEmvpe5rhJzQ",result="failed",route="media"} 1"#),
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

#[tokio::test(start_paused = true)]
async fn failed_accounts_are_read_again_at_most_five_times_before_the_next_poll() {
    let start = Instant::now();
    let mut ticker = interval(Duration::from_mins(10));
    let mut rounds = 0;
    let mut seen = Vec::new();
    for waiting in [false, true, true, true, true, true, true, false, true] {
        let task = next_round(&mut ticker, &mut rounds, waiting).await;
        seen.push((start.elapsed().as_secs(), task));
    }
    assert_eq!(
        seen,
        [
            (0, Changes),
            (90, Recollect),
            (180, Recollect),
            (270, Recollect),
            (360, Recollect),
            (450, Recollect),
            (600, Changes),
            (1200, Changes),
            (1290, Recollect),
        ]
    );
}
