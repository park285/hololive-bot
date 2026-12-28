use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use hololive_api_shared::scheduleposter::apply_changes;
use serde_json::{Value, json};

use super::super::ChangesLoop;
use super::detect::{RELEVANT, routed};
use crate::tests::harness::date;
use crate::tests::pipeline::{Pipeline, SOPHIA_CHANNEL, SOPHIA_USER, model_reply};
use crate::tests::server::{Reply, Seen};

const STATUSES: &str =
    "SELECT post_id || ':' || status FROM schedule_poster_posts ORDER BY post_id";
const OTHER: &str = r#"{"answers":{"schedule_info":{"noul":0.1},"kind":{"choice":"other"}}}"#;

fn post(id: u64, posted: i64, text: &str) -> Value {
    json!({"id": id.to_string(), "text": text, "created_timestamp": posted, "author": {"id": SOPHIA_USER, "name": "Sophia"}})
}

fn photo(id: u64, posted: i64, text: &str) -> Value {
    let mut post = post(id, posted, text);
    post["media"] =
        json!({"photos": [{"type": "photo", "url": "https://pbs.twimg.com/media/a.jpg"}]});
    post
}

fn page(results: &[Value], bottom: &str) -> Reply {
    let page = json!({"results": results, "cursor": {"bottom": bottom}});
    Reply::json(200, page.to_string())
}

#[tokio::test]
async fn a_complete_media_list_is_judged_while_a_cut_off_text_list_is_held() {
    let recovered = Arc::new(AtomicBool::new(false));
    let available = Arc::clone(&recovered);
    let fx = Pipeline::new(true, move |seen| {
        if seen.uri.ends_with("/statuses?with_replies=1") {
            page(&[post(903, 1_794_366_060, "雑談の感想")], "older")
        } else if seen.uri.ends_with("&cursor=older") && available.load(Ordering::Relaxed) {
            page(
                &[
                    photo(902, 1_794_366_000, "写真"),
                    post(901, 1_794_300_000, "告知"),
                ],
                "",
            )
        } else if seen.uri.ends_with("/media") {
            page(&[photo(902, 1_794_366_000, "写真")], "")
        } else if seen.path() == "/v1beta/decisions" {
            Reply::json(200, OTHER)
        } else {
            Reply::json(503, "")
        }
    })
    .await;
    fx.publish_rows().await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("cut off");
    assert_eq!(
        fx.texts(STATUSES).await,
        ["902:not_relevant", "903:unjudged"]
    );
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 1);
    assert!(state.collected.is_empty());
    assert!(!state.awaits_recollection());
    let metrics = fx.metrics();
    assert!(metrics.contains(r#"collection_total{result="source_error"} 1"#));
    assert!(metrics.contains(r#"x_scans_total{result="completed",task="changes_media"} 1"#));

    recovered.store(true, Ordering::Relaxed);
    fx.next_poll();
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("recovery");
    assert_eq!(
        fx.texts(STATUSES).await,
        ["901:not_relevant", "902:not_relevant", "903:not_relevant"]
    );
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 3);
    assert_eq!(fx.server.requests("/media").len(), 1);
}

#[tokio::test]
async fn a_cut_off_media_list_holds_every_x_post() {
    let fx = Pipeline::new(true, |seen| {
        if seen.uri.ends_with("/media") {
            page(&[photo(902, 1_794_366_000, "写真")], "older")
        } else if seen.path() == "/v1beta/decisions" {
            Reply::json(200, OTHER)
        } else {
            Reply::json(503, "")
        }
    })
    .await;
    fx.publish_rows().await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("cut off");
    assert_eq!(fx.texts(STATUSES).await, ["902:unjudged"]);
    assert!(fx.server.requests("/v1beta/decisions").is_empty());
}

async fn start(fx: &Pipeline) -> String {
    let schedule = fx
        .shared
        .store
        .published_rows(SOPHIA_CHANNEL, date("2026-11-11"))
        .await
        .expect("schedule")
        .expect("published");
    apply_changes(&schedule.rows, &schedule.changes)
        .swap_remove(0)
        .row
        .start
}

fn model(seen: &Seen) -> Reply {
    if seen.text().contains("Current schedule rows:") && seen.text().contains("23時") {
        return model_reply(
            r#"{"items":[{"row":1,"date":"2026-11-12","start":"23:00","tz":"JST","status":"planned","text":"雑談","evidence":"23時から"}]}"#,
        );
    }
    routed(seen, (200, RELEVANT))
}

#[tokio::test]
async fn a_late_text_change_does_not_override_the_newer_photo_change() {
    let recovered = Arc::new(AtomicBool::new(false));
    let available = Arc::clone(&recovered);
    let fx = Pipeline::new(true, move |seen| {
        let newer = photo(902, 1_794_366_000, "明日の配信は22時からに変更します！");
        if seen.path().ends_with("/media") {
            page(&[newer], "")
        } else if seen.path().ends_with("/statuses") {
            if !available.load(Ordering::Relaxed) {
                return Reply::json(503, "");
            }
            let older = post(901, 1_794_300_000, "明日の配信は23時からに変更します！");
            page(&[newer, older], "")
        } else {
            model(seen)
        }
    })
    .await;
    fx.publish_rows().await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("media");
    assert_eq!(start(&fx).await, "22:00");
    recovered.store(true, Ordering::Relaxed);
    fx.next_poll();
    fx.shared.detect_changes(&mut state).await.expect("text");
    assert_eq!(fx.texts(STATUSES).await, ["901:matched", "902:matched"]);
    assert_eq!(start(&fx).await, "22:00");
}

#[tokio::test]
async fn recollection_reads_only_the_failed_account_once_and_judges_only_a_complete_list() {
    let calls = AtomicUsize::new(0);
    let mut fx = Pipeline::new(true, move |seen| {
        let newer = photo(902, 1_794_366_000, "写真");
        if seen.path().ends_with("id:1234/statuses") {
            page(&[], "")
        } else if seen.path().ends_with("/statuses") {
            if calls.fetch_add(1, Ordering::Relaxed) < 4 {
                return Reply::json(500, "");
            }
            page(&[newer, post(901, 1_794_300_000, "告知")], "")
        } else if seen.path().ends_with("/media") {
            page(&[newer], "")
        } else if seen.path() == "/v1beta/decisions" {
            Reply::json(200, OTHER)
        } else {
            Reply::json(503, "")
        }
    })
    .await;
    let mut healthy = fx.shared.config.targets[0].clone();
    healthy.x_user_id = "1234".to_owned();
    fx.shared.config.targets.push(healthy);
    fx.publish_rows().await;
    let mut state = ChangesLoop::default();
    let requests = || {
        let count = |list: &str| fx.server.requests(&format!("{SOPHIA_USER}/{list}")).len();
        (count("statuses"), count("media"))
    };
    let decisions = || fx.server.requests("/v1beta/decisions").len();
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    assert_eq!((requests(), decisions()), ((3, 1), 1));
    assert_eq!(fx.texts(STATUSES).await, ["902:not_relevant"]);
    assert!(state.awaits_recollection());

    fx.shared
        .recollect_changes(&mut state)
        .await
        .expect("still failing");
    assert_eq!((requests(), decisions()), ((4, 1), 1));
    assert!(state.awaits_recollection());
    let never = "collection_last_completed_timestamp_seconds 0\n";
    assert!(fx.metrics().contains(never));

    fx.shared
        .recollect_changes(&mut state)
        .await
        .expect("recovered");
    assert_eq!((requests(), decisions()), ((5, 1), 2));
    assert_eq!(
        fx.texts(STATUSES).await,
        ["901:not_relevant", "902:not_relevant"]
    );
    assert!(!state.awaits_recollection());
    assert!(state.incomplete.is_empty());
    assert_eq!(state.collected.len(), 2);
    assert_eq!(fx.server.requests("id:1234/statuses").len(), 1);
    let metrics = fx.metrics();
    assert!(!metrics.contains(never));
    assert!(metrics.contains(r#"change_cycles_total{result="completed"} 1"#));
    assert!(metrics.contains(r#"x_scans_total{result="source_error",task="recollect"} 1"#));
    assert!(metrics.contains(r#"x_scans_total{result="completed",task="recollect"} 1"#));
}

#[tokio::test]
async fn an_older_photo_change_does_not_withdraw_a_judged_text_change() {
    let failed = Arc::new(AtomicBool::new(false));
    let unavailable = Arc::clone(&failed);
    let fx = Pipeline::new(true, move |seen| {
        let earlier = "明日の配信は23時からに変更します！";
        if seen.path().ends_with("/media") {
            page(&[photo(902, 1_794_300_000, &format!("{earlier} 追記"))], "")
        } else if seen.path().ends_with("/statuses") {
            if unavailable.load(Ordering::Relaxed) {
                return Reply::json(503, "");
            }
            let later = post(903, 1_794_366_000, "明日の配信は22時からに変更します！");
            page(&[later, photo(902, 1_794_300_000, earlier)], "")
        } else {
            model(seen)
        }
    })
    .await;
    fx.publish_rows().await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("both");
    assert_eq!(start(&fx).await, "22:00");
    failed.store(true, Ordering::Relaxed);
    fx.next_poll();
    fx.shared.detect_changes(&mut state).await.expect("media");
    assert_eq!(fx.texts(STATUSES).await, ["902:matched", "903:matched"]);
    assert_eq!(start(&fx).await, "22:00");
}

#[tokio::test]
async fn a_cut_off_recollection_keeps_the_published_change() {
    let calls = AtomicUsize::new(0);
    let fx = Pipeline::new(true, move |seen| {
        let text = "明日の配信は22時からに変更します！";
        if seen.path().ends_with("/media") {
            page(&[photo(902, 1_794_366_000, text)], "")
        } else if seen.uri.ends_with("cursor=older") {
            Reply::json(503, "")
        } else if seen.path().ends_with("/statuses") {
            if calls.fetch_add(1, Ordering::Relaxed) < 3 {
                return Reply::json(500, "");
            }
            page(
                &[photo(902, 1_794_366_000, &format!("{text} 追記"))],
                "older",
            )
        } else {
            model(seen)
        }
    })
    .await;
    fx.publish_rows().await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("media");
    assert_eq!(start(&fx).await, "22:00");
    assert!(state.awaits_recollection());
    fx.shared
        .recollect_changes(&mut state)
        .await
        .expect("cut off");
    assert_eq!(fx.server.requests("cursor=older").len(), 1);
    assert_eq!(fx.texts(STATUSES).await, ["902:matched"]);
    assert_eq!(start(&fx).await, "22:00");
}

#[tokio::test]
async fn a_service_failure_leaves_failed_accounts_to_the_next_poll() {
    let fx = Pipeline::new(true, |seen| {
        if seen.path().ends_with("/media") {
            page(&[photo(902, 1_794_366_000, "写真")], "")
        } else if seen.path().ends_with("/statuses") {
            Reply::json(500, "")
        } else {
            Reply::json(503, "")
        }
    })
    .await;
    fx.publish_rows().await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("paused");
    let metrics = fx.metrics();
    assert!(metrics.contains(r#"change_cycles_total{result="paused"} 1"#));
    assert!(!state.awaits_recollection());
}
