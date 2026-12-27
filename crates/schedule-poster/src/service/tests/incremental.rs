use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use hololive_db::postgres::{Querier, Statement};
use serde_json::json;
use time::Duration;

use super::{CandidateHistory, POSTER_ID, cursor, page};
use crate::tests::pipeline::{Pipeline, SOPHIA_USER, now};
use crate::tests::server::Reply;

const IDS: &str = "SELECT id::text FROM schedule_posters ORDER BY schedule_posters.id";

fn head(id: i64, bottom: &str) -> Reply {
    let page = json!({
        "results": [{"id": id.to_string(), "text": "news", "created_timestamp": 1_794_366_000, "author": {"id": SOPHIA_USER}}],
        "cursor": {"bottom": bottom}
    });
    Reply::json(200, page.to_string())
}

#[tokio::test]
async fn equal_timestamps_do_not_hide_changes_and_a_failed_walk_invalidates_its_baseline() {
    let rounds = AtomicUsize::new(0);
    let fx = Pipeline::new(false, move |seen| match cursor(&seen.uri) {
        "" => match rounds.fetch_add(1, Ordering::Relaxed) {
            1 => head(902, "page2"),
            _ => head(901, "page2"),
        },
        "page2" => match rounds.load(Ordering::Relaxed) {
            1 => Reply::json(200, r#"{"results":[]}"#),
            2 => Reply::json(503, ""),
            _ => page("page2"),
        },
        other => page(other),
    })
    .await;
    let mut history = CandidateHistory::default();
    fx.shared.collect(&mut history).await.expect("first range");
    assert_eq!(fx.texts(IDS).await, [] as [String; 0]);
    fx.next_poll();
    let error = fx
        .shared
        .collect(&mut history)
        .await
        .expect_err("broken tail");
    assert!(hololive_shared::failure::render(&error).contains("unexpected status 503"));
    fx.next_poll();
    fx.shared
        .collect(&mut history)
        .await
        .expect("rescan after partial");
    assert_eq!(fx.server.requests("&cursor=page2").len(), 3);
    assert_eq!(fx.texts(IDS).await, [POSTER_ID.to_string()]);
}

#[tokio::test]
async fn periodic_full_scan_discovers_a_late_poster_even_after_unchanged_polls() {
    let tails = AtomicUsize::new(0);
    let mut fx = Pipeline::new(false, move |seen| match cursor(&seen.uri) {
        "page2" if tails.fetch_add(1, Ordering::Relaxed) == 0 => {
            Reply::json(200, r#"{"results":[]}"#)
        }
        other => page(other),
    })
    .await;
    let mut history = CandidateHistory::default();
    fx.shared.collect(&mut history).await.expect("initial");
    for hour in [1, 5, 6] {
        fx.next_poll();
        fx.shared.clock = Arc::new(move || now() + Duration::hours(hour));
        fx.shared.collect(&mut history).await.expect("repeat");
        if hour < 6 {
            assert_eq!(fx.texts(IDS).await, [] as [String; 0]);
            assert_eq!(fx.server.requests("&cursor=page2").len(), 1);
        }
    }
    assert_eq!(fx.server.requests("&cursor=page2").len(), 2);
    assert_eq!(fx.texts(IDS).await, [POSTER_ID.to_string()]);
}

#[tokio::test]
async fn a_skipped_tail_still_rechecks_candidates_after_the_confirmed_week_is_rejected() {
    let fx = Pipeline::new(false, |seen| page(cursor(&seen.uri))).await;
    fx.confirm_poster(7).await;
    let mut history = CandidateHistory::default();
    fx.shared.collect(&mut history).await.expect("covered week");
    assert_eq!(fx.texts(IDS).await, ["7"]);
    let store = &fx.shared.store;
    let revision = store.get(7).await.expect("confirmed").revision;
    store.reject(7, revision).await.expect("reopen week");
    fx.next_poll();
    fx.shared
        .collect(&mut history)
        .await
        .expect("reconsider old candidates");
    assert_eq!(fx.server.requests("&cursor=page2").len(), 1);
    assert_eq!(fx.texts(IDS).await, ["7".to_owned(), POSTER_ID.to_string()]);
}

#[tokio::test]
async fn a_new_cursor_requires_a_walk_even_if_the_first_post_did_not_change() {
    let rounds = AtomicUsize::new(0);
    let fx = Pipeline::new(false, move |seen| match cursor(&seen.uri) {
        "" if rounds.fetch_add(1, Ordering::Relaxed) == 0 => head(901, "original"),
        "" => head(901, "page2"),
        "original" => Reply::json(200, r#"{"results":[]}"#),
        other => page(other),
    })
    .await;
    let mut history = CandidateHistory::default();
    fx.shared.collect(&mut history).await.expect("initial");
    fx.next_poll();
    fx.shared
        .collect(&mut history)
        .await
        .expect("new continuation");
    assert_eq!(fx.server.requests("&cursor=page2").len(), 1);
    assert_eq!(fx.texts(IDS).await, [POSTER_ID.to_string()]);
}

#[tokio::test]
async fn a_failed_insert_cannot_establish_a_shorter_walk() {
    let fx = Pipeline::new(false, |seen| page(cursor(&seen.uri))).await;
    let mut history = CandidateHistory::default();
    let admin = fx.db.pool().acquire().await.expect("fixture admin");
    admin
        .execute(
            &Statement::asset("REVOKE INSERT ON schedule_posters FROM hololive_runtime"),
            &[],
        )
        .await
        .expect("block inserts");
    let error = fx
        .shared
        .collect(&mut history)
        .await
        .expect_err("write rejected");
    assert!(hololive_shared::failure::render(&error).contains("insert schedule poster candidates"));
    admin
        .execute(
            &Statement::asset("GRANT INSERT ON schedule_posters TO hololive_runtime"),
            &[],
        )
        .await
        .expect("allow inserts");
    drop(admin);
    fx.next_poll();
    fx.shared
        .collect(&mut history)
        .await
        .expect("retry storage");
    assert_eq!(fx.server.requests("&cursor=page2").len(), 2);
    assert_eq!(fx.texts(IDS).await, [POSTER_ID.to_string()]);
}
