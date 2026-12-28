use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::time::{Instant, advance, pause, resume};

use super::{assert_matches_deadline, assert_page_episodes, cursor, page};
use crate::config::Target;
use crate::metrics::TimelineTask::{self, ChangesMedia, Collect};
use crate::service::PageEnd;
use crate::source::{REQUEST_TIMEOUT, SourceError, StatusPage};
use crate::tests::pipeline::Pipeline;
use crate::tests::server::Reply;

async fn read(
    fx: &Pipeline,
    task: TimelineTask,
    target: &Target,
    cursor: &str,
) -> Result<Arc<StatusPage>, Arc<SourceError>> {
    let mut exhausted = 0;
    fx.shared
        .timeline_page(
            task,
            target,
            &Arc::from(cursor),
            1,
            Instant::now() + REQUEST_TIMEOUT,
            &mut exhausted,
        )
        .await
}

#[tokio::test]
async fn completed_pages_are_shared_until_expiry_without_extending_it_or_counting_gets() {
    let fx = Pipeline::new(false, |seen| page(cursor(&seen.uri))).await;
    let target = &fx.shared.config.targets[0];
    let mut ids = Vec::new();
    let mut walk = |page: &StatusPage| {
        ids.push(page.results[0].id.clone());
        ids.len() == 2
    };
    let end = fx.shared.collect_pages(Collect, target, 2, &mut walk).await;
    assert!(matches!(end, PageEnd::Completed));
    pause();
    advance(Duration::from_secs(29)).await;
    let mut second = Vec::new();
    let end = fx
        .shared
        .collect_pages(ChangesMedia, target, 2, |page| {
            second.push(page.results[0].id.clone());
            second.len() == 2
        })
        .await;
    assert!(matches!(end, PageEnd::Completed));
    assert_eq!(second, ids);
    assert_ne!(second[0], second[1]);
    assert_eq!(fx.server.requests("/api.fxtwitter.com/").len(), 2);
    let metrics = fx.metrics();
    assert_page_episodes(&metrics, 2, 0);
    assert!(metrics.contains(r#"x_events_total{event="cached",task="changes_media"} 2"#));
    assert!(metrics.contains(r#"x_attempts_total{result="succeeded",task="changes_media"} 0"#));
    advance(Duration::from_secs(1)).await;
    resume();
    read(&fx, ChangesMedia, target, "")
        .await
        .expect("fresh after 30s");
    assert_eq!(fx.server.requests("/api.fxtwitter.com/").len(), 3);
    assert_page_episodes(&fx.metrics(), 3, 0);
}

#[tokio::test]
async fn an_updated_head_cannot_reuse_the_previous_walks_younger_tail() {
    let calls = AtomicUsize::new(0);
    let fx = Pipeline::new(false, move |seen| {
        if cursor(&seen.uri).is_empty() {
            return page("");
        }
        let id = calls.fetch_add(1, Ordering::Relaxed);
        Reply::json(200, format!(r#"{{"results":[{{"id":"{id}"}}]}}"#))
    })
    .await;
    let target = &fx.shared.config.targets[0];
    read(&fx, Collect, target, "").await.expect("first head");
    for i in 0..2 {
        pause();
        advance(Duration::from_secs(16)).await;
        resume();
        if i == 1 {
            read(&fx, ChangesMedia, target, "").await.expect("new head");
        }
        let tail = read(&fx, Collect, target, "page2").await.expect("tail");
        assert_eq!(tail.results[0].id, i.to_string());
    }
}

#[tokio::test]
async fn http_and_payload_errors_are_not_reused_as_empty_successes() {
    let calls = AtomicUsize::new(0);
    let fx = Pipeline::new(false, move |_| {
        match calls.fetch_add(1, Ordering::Relaxed) {
            0 => Reply::json(500, ""),
            1 => Reply::json(200, "{"),
            2 => Reply::json(200, r#"{"code":500,"results":[]}"#),
            _ => page(""),
        }
    })
    .await;
    let target = &fx.shared.config.targets[0];
    let error = read(&fx, Collect, target, "").await.expect_err("status");
    std::assert_matches!(*error, SourceError::Status(500));
    for _ in 0..2 {
        let error = read(&fx, ChangesMedia, target, "")
            .await
            .expect_err("bad payload");
        std::assert_matches!(*error, SourceError::Decode(_));
    }
    for task in [ChangesMedia, Collect] {
        let result = read(&fx, task, target, "").await.expect("recovered");
        assert_eq!(result.cursor.bottom, "page2");
    }
    assert_eq!(fx.server.requests("/api.fxtwitter.com/").len(), 4);
    assert_page_episodes(&fx.metrics(), 1, 3);
}

#[tokio::test]
async fn oversized_pages_are_read_but_not_retained_and_capacity_evicts_old_keys() {
    let fx = Pipeline::new(false, |seen| {
        if cursor(&seen.uri) == "large" {
            let text = "z".repeat(256 << 10);
            Reply::json(200, format!(r#"{{"results":[{{"text":"{text}"}}]}}"#))
        } else {
            page("")
        }
    })
    .await;
    let target = &fx.shared.config.targets[0];
    for task in [Collect, ChangesMedia] {
        let response = read(&fx, task, target, "large")
            .await
            .expect("valid large page");
        assert_eq!(response.results[0].text.len(), 256 << 10);
    }
    assert_eq!(fx.server.requests("cursor=large").len(), 2);
    for i in 0..33 {
        read(&fx, Collect, target, &i.to_string())
            .await
            .expect("new cursor");
    }
    read(&fx, ChangesMedia, target, "32")
        .await
        .expect("most recent");
    read(&fx, ChangesMedia, target, "0").await.expect("oldest");
    assert_eq!(fx.server.requests("cursor=32").len(), 1);
    assert_eq!(fx.server.requests("cursor=0").len(), 2);
}

#[tokio::test]
async fn only_distinct_accounts_with_http_500_slow_other_requests_until_recovery() {
    let fx = Pipeline::new(false, |seen| match cursor(&seen.uri) {
        "cached" | "later" => page(""),
        "unavailable" => Reply::json(503, ""),
        _ => Reply::json(500, ""),
    })
    .await;
    let first = &fx.shared.config.targets[0];
    let mut second = first.clone();
    second.x_user_id = "1234".to_owned();
    read(&fx, Collect, first, "cached")
        .await
        .expect("cache seed");
    for (target, key, code) in [
        (first, "a", 500),
        (first, "b", 500),
        (&second, "unavailable", 503),
    ] {
        let error = read(&fx, Collect, target, key).await.expect_err("failure");
        std::assert_matches!(*error, SourceError::Status(status) if status == code);
    }
    assert!(
        fx.metrics()
            .contains(r#"x_events_total{event="slowdown",task="collect"} 0"#)
    );
    let error = read(&fx, ChangesMedia, &second, "c")
        .await
        .expect_err("another 500");
    std::assert_matches!(*error, SourceError::Status(500));
    pause();
    let mut budget = 5;
    let deadline = Instant::now() + Duration::from_secs(1);
    read(&fx, ChangesMedia, first, "cached")
        .await
        .expect("cached even during slowdown");
    let blocked = fx
        .shared
        .timeline_page(
            Collect,
            first,
            &Arc::from("later"),
            2,
            deadline,
            &mut budget,
        )
        .await;
    assert_matches_deadline(&blocked.expect_err("short deadline"));
    assert_eq!(budget, 5);
    let metrics = fx.metrics();
    assert!(metrics.contains(r#"x_events_total{event="slowdown",task="changes_media"} 1"#));
    assert!(metrics.contains(r#"x_events_total{event="throttled",task="collect"} 1"#));
    assert_page_episodes(&metrics, 1, 4);
    assert!(fx.server.requests("cursor=later").is_empty());
    advance(Duration::from_secs(30)).await;
    resume();
    read(&fx, Collect, first, "later")
        .await
        .expect("normal admission");
    assert_eq!(fx.server.requests("cursor=later").len(), 1);
    assert_page_episodes(&fx.metrics(), 2, 4);
}
