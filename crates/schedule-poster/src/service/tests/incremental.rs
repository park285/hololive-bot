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
    assert_eq!(fx.server.requests("cursor=page2").len(), 3);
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
            assert_eq!(fx.server.requests("cursor=page2").len(), 1);
        }
    }
    assert_eq!(fx.server.requests("cursor=page2").len(), 2);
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
    assert_eq!(fx.server.requests("cursor=page2").len(), 1);
    assert_eq!(fx.texts(IDS).await, ["7".to_owned(), POSTER_ID.to_string()]);
}

#[tokio::test]
async fn request_scoped_cursors_counters_and_page_lengths_do_not_reopen_an_unchanged_range() {
    let rounds = AtomicUsize::new(0);
    let fx = Pipeline::new(false, move |seen| {
        if !cursor(&seen.uri).is_empty() {
            return Reply::json(200, r#"{"results":[]}"#);
        }
        let round = rounds.fetch_add(1, Ordering::Relaxed);
        let results: Vec<_> = (0..[2, 3, 1][round])
            .map(|index| {
                json!({
                    "id": (901 - index).to_string(), "text": "news",
                    "created_timestamp": 1_794_366_000 - index,
                    "author": {"id": SOPHIA_USER},
                    "quote": {
                        "type": "status", "text": "quoted", "created_timestamp": 1_794_360_000,
                        "views": 1000 + round,
                        "author": {"id": "3003", "raw_description": {"facets": vec!["link"; round]}}
                    }
                })
            })
            .collect();
        let page = json!({"results": results, "cursor": {"bottom": format!("request-{round}")}});
        Reply::json(200, page.to_string())
    })
    .await;
    let mut history = CandidateHistory::default();
    for _ in 0..3 {
        fx.shared.collect(&mut history).await.expect("collect");
        fx.next_poll();
    }
    assert_eq!(fx.server.requests("cursor=request-").len(), 1);
    assert!(
        fx.metrics()
            .contains(r#"x_events_total{event="unchanged",task="collect"} 2"#)
    );
}

#[tokio::test]
async fn an_edited_candidate_field_reopens_the_range() {
    let post = |change: &str| {
        let mut post = json!({
            "id": "901", "text": "news", "created_timestamp": 1_794_366_000,
            "author": {"id": SOPHIA_USER},
            "media": {"photos": [{"type": "photo", "url": "https://pbs.twimg.com/media/a.jpg"}]}
        });
        match change {
            "text" => post["text"] = json!("edited"),
            "photo" => {
                post["media"]["photos"][0]["url"] = json!("https://pbs.twimg.com/media/b.jpg");
            }
            "reply" => post["replying_to"] = json!({"status": "900"}),
            "repost" => post["reposted_by"] = json!({"id": SOPHIA_USER}),
            _ => {}
        }
        post
    };
    for change in ["text", "photo", "reply", "repost"] {
        let rounds = AtomicUsize::new(0);
        let pages = [post(""), post(change)];
        let fx = Pipeline::new(false, move |seen| {
            if !cursor(&seen.uri).is_empty() {
                return Reply::json(200, r#"{"results":[]}"#);
            }
            let result = &pages[rounds.fetch_add(1, Ordering::Relaxed)];
            let page = json!({"results": [result], "cursor": {"bottom": "older"}});
            Reply::json(200, page.to_string())
        })
        .await;
        let mut history = CandidateHistory::default();
        fx.shared.collect(&mut history).await.expect("initial");
        fx.next_poll();
        fx.shared.collect(&mut history).await.expect("edited");
        assert_eq!(fx.server.requests("cursor=older").len(), 2, "{change}");
    }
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
    assert_eq!(fx.server.requests("cursor=page2").len(), 2);
    assert_eq!(fx.texts(IDS).await, [POSTER_ID.to_string()]);
}
