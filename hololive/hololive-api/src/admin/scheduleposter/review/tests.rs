use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use time::OffsetDateTime;

use crate::admin::scheduleposter::tests::harness::date;
use crate::admin::scheduleposter::tests::pipeline::{
    Pipeline, SOPHIA_CHANNEL, SOPHIA_USER, jpeg, model_reply,
};
use crate::admin::scheduleposter::tests::server::{Reply, Seen};
use crate::scheduleposter::{Candidate, ReviewRequestReason, ReviewStatus, Reviewer, Week};

const CERTAIN: &str = r#"{"answers":{"is_schedule":{"noul":0.93},"one_week":{"noul":0.91},"one_streamer":{"noul":0.98},"year_mismatch":{"noul":0.01}},"usage":{"total_input_tokens":10}}"#;
const NOT_SCHEDULE: &str = r#"{"answers":{"is_schedule":{"noul":0.1},"one_week":{"noul":0.9},"one_streamer":{"noul":0.9},"year_mismatch":{"noul":0.01}}}"#;
const PARTIAL: &str = r#"{"answers":{"is_schedule":{"noul":0.93},"one_week":{"noul":0.19},"one_streamer":{"noul":0.91},"year_mismatch":{"noul":0.01}}}"#;
const THIS_WEEK: &str = r#"{"first_month":11,"first_day":9,"first_weekday":1,"last_month":11,"last_day":15,"last_weekday":7}"#;

fn candidate(id: i64, name: &str) -> Candidate {
    Candidate {
        id,
        channel_id: if id > 2 {
            format!("UC{id:022}")
        } else {
            SOPHIA_CHANNEL.to_owned()
        },
        x_user_id: SOPHIA_USER.to_owned(),
        post_url: format!("https://x.com/i/status/{id}"),
        image_url: format!("https://pbs.twimg.com/media/{name}.jpg"),
        text_excerpt: "週間スケジュール".to_owned(),
        posted_at: OffsetDateTime::from_unix_timestamp(1_794_193_200).expect("posted"),
    }
}

fn decision(seen: &Seen) -> Reply {
    let body = seen.text();
    let sent = |name: &str| body.contains(&STANDARD.encode(jpeg(name)));
    if sent("confirm") {
        Reply::json(200, CERTAIN)
    } else if sent("reject") {
        Reply::json(200, NOT_SCHEDULE)
    } else {
        Reply::json(200, PARTIAL)
    }
}

fn handler(seen: &Seen) -> Reply {
    let path = seen.path();
    if path == "/v1beta/decisions" {
        decision(seen)
    } else if path.contains(":streamGenerateContent") {
        model_reply(THIS_WEEK)
    } else if let Some(name) = path
        .strip_prefix("/pbs.twimg.com/media/")
        .and_then(|name| name.strip_suffix(".jpg"))
    {
        if name == "gone" {
            Reply::json(404, "")
        } else {
            Reply::bytes(jpeg(name))
        }
    } else {
        Reply::json(404, "")
    }
}

#[tokio::test]
async fn auto_review_confirms_rejects_and_hands_over_candidates() {
    let fx = Pipeline::new(true, handler).await;
    let candidates = [
        candidate(1, "confirm"),
        candidate(2, "reject"),
        candidate(3, "partial"),
        candidate(4, "gone"),
    ];
    fx.shared
        .store
        .insert_candidates(&candidates, true)
        .await
        .expect("insert");
    let error = fx
        .shared
        .auto_review()
        .await
        .expect_err("one image is gone");
    assert!(hololive_shared::failure::render(&error).contains("auto review schedule poster 4"));
    let confirmed = fx.shared.store.get(1).await.expect("poster 1");
    assert_eq!(confirmed.review_status, ReviewStatus::Confirmed);
    assert_eq!(
        confirmed.week,
        Some(Week::new(date("2026-11-09"), date("2026-11-15")).expect("week"))
    );
    assert_eq!(confirmed.reviewed_by, Some(Reviewer::Auto));
    assert_eq!(
        fx.shared
            .store
            .get(2)
            .await
            .expect("poster 2")
            .review_status,
        ReviewStatus::Rejected
    );
    let uncertain = fx.shared.store.get(3).await.expect("poster 3");
    assert_eq!(uncertain.review_status, ReviewStatus::Pending);
    assert_eq!(
        uncertain.review_request_reason,
        Some(ReviewRequestReason::Uncertain)
    );
    let gone = fx.shared.store.get(4).await.expect("poster 4");
    assert_eq!(
        (gone.review_status, gone.review_request_reason),
        (ReviewStatus::Pending, None)
    );
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);
    assert!(fx.shared.store.image(1).await.expect("image").is_some());
}

#[test]
fn period_reader_checks_inclusive_minima_and_the_year_conflict_limit() {
    use super::{Scores, can_read_period};

    let minimum = Scores {
        schedule: 0.8,
        one_week: 0.8,
        one_streamer: 0.95,
        year_mismatch: 0.8_f64.next_down(),
    };
    assert!(can_read_period(minimum));
    assert!(!can_read_period(Scores {
        year_mismatch: 0.8,
        ..minimum
    }));
    for low in [
        Scores {
            schedule: minimum.schedule.next_down(),
            ..minimum
        },
        Scores {
            one_week: minimum.one_week.next_down(),
            ..minimum
        },
        Scores {
            one_streamer: minimum.one_streamer.next_down(),
            ..minimum
        },
    ] {
        assert!(!can_read_period(low));
    }
}

#[tokio::test]
async fn a_conflicting_printed_year_holds_the_poster_instead_of_reading_the_dates() {
    use crate::admin::scheduleposter::dates::jst_midnight;

    let fx = Pipeline::new(true, |seen| {
        if seen.path() == "/v1beta/decisions" {
            let scores = serde_json::json!({"answers": {
                "is_schedule": {"noul": 0.99},
                "one_week": {"noul": 0.99},
                "one_streamer": {"noul": 0.99},
                "year_mismatch": {"noul": 0.8}
            }});
            return Reply::json(200, scores.to_string());
        }
        handler(seen)
    })
    .await;
    let mut poster = candidate(10, "confirm");
    poster.posted_at = jst_midnight(date("2026-12-25"));
    let store = &fx.shared.store;
    store
        .insert_candidates(&[poster], true)
        .await
        .expect("insert");
    fx.shared.auto_review().await.expect("review");
    let pending = store.get(10).await.expect("held");
    assert_eq!(pending.review_status, ReviewStatus::Pending);
    assert_eq!(
        pending.review_request_reason,
        Some(ReviewRequestReason::Uncertain)
    );
    assert!(pending.week.is_none());
    let sent = fx.server.requests("/v1beta/decisions");
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0]
            .text()
            .contains("December start should be in 2026 and a January start in 2027")
    );
    assert!(fx.server.requests(":streamGenerateContent").is_empty());
}

#[tokio::test]
async fn unavailable_decision_leaves_the_poster_for_the_next_review_cycle() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let first = AtomicBool::new(true);
    let fx = Pipeline::new(true, move |seen| {
        if seen.path() == "/v1beta/decisions" && first.swap(false, Ordering::Relaxed) {
            return Reply::json(503, "");
        }
        handler(seen)
    })
    .await;
    let store = &fx.shared.store;
    store
        .insert_candidates(&[candidate(8, "partial")], true)
        .await
        .expect("insert");
    fx.shared.auto_review().await.expect_err("unavailable");
    let waiting = store.get(8).await.expect("unreviewed");
    assert_eq!(waiting.review_status, ReviewStatus::Pending);
    assert_eq!(waiting.review_request_reason, None);
    assert!(waiting.week.is_none());
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 1);
    fx.shared.auto_review().await.expect("next cycle");
    let reviewed = store.get(8).await.expect("reviewed");
    assert_eq!(reviewed.review_status, ReviewStatus::Pending);
    assert_eq!(
        reviewed.review_request_reason,
        Some(ReviewRequestReason::Uncertain)
    );
    assert!(reviewed.week.is_none());
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 2);
    assert!(fx.server.requests(":streamGenerateContent").is_empty());
}

#[tokio::test]
async fn a_period_gateway_timeout_leaves_the_poster_eligible_for_the_next_cycle() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let first = AtomicBool::new(true);
    let fx = Pipeline::new(true, move |seen| {
        if seen.path().contains(":streamGenerateContent") && first.swap(false, Ordering::Relaxed) {
            return Reply::json(
                504,
                r#"{"error":{"code":504,"message":"timeout","status":"DEADLINE_EXCEEDED"}}"#,
            );
        }
        handler(seen)
    })
    .await;
    let store = &fx.shared.store;
    store
        .insert_candidates(&[candidate(9, "confirm")], true)
        .await
        .expect("insert");
    let error = fx.shared.auto_review().await.expect_err("gateway timeout");
    assert!(hololive_shared::failure::render(&error).contains("read poster period: HTTP 504"));
    let waiting = store.get(9).await.expect("pending");
    assert_eq!(waiting.review_status, ReviewStatus::Pending);
    assert_eq!(waiting.review_request_reason, None);
    assert!(waiting.week.is_none());
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);

    fx.shared.auto_review().await.expect("next cycle");
    let confirmed = store.get(9).await.expect("confirmed");
    assert_eq!(confirmed.review_status, ReviewStatus::Confirmed);
    assert_eq!(confirmed.reviewed_by, Some(Reviewer::Auto));
    assert_eq!(
        confirmed.week,
        Some(Week::new(date("2026-11-09"), date("2026-11-15")).expect("week"))
    );
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 2);
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 2);
}

#[tokio::test]
async fn only_single_channel_schedules_reach_the_period_reader() {
    let fx = Pipeline::new(true, |seen| {
        if seen.path() != "/v1beta/decisions" {
            return handler(seen);
        }
        let body = seen.text();
        let owner = if body.contains(&STANDARD.encode(jpeg("guests"))) {
            0.95
        } else if body.contains(&STANDARD.encode(jpeg("uncertain"))) {
            0.944
        } else {
            0.003
        };
        let scores = serde_json::json!({"answers": {
            "is_schedule": {"noul": 0.999},
            "one_week": {"noul": 0.999},
            "one_streamer": {"noul": owner},
            "year_mismatch": {"noul": 0.0}
        }});
        Reply::json(200, scores.to_string())
    })
    .await;
    let items = [
        candidate(5, "guests"),
        candidate(6, "uncertain"),
        candidate(7, "group"),
    ];
    fx.shared
        .store
        .insert_candidates(&items, true)
        .await
        .expect("insert");
    fx.shared.auto_review().await.expect("review");
    let solo = fx.shared.store.get(5).await.expect("solo");
    assert_eq!(solo.review_status, ReviewStatus::Confirmed);
    for id in [6, 7] {
        let pending = fx.shared.store.get(id).await.expect("pending");
        assert_eq!(pending.review_status, ReviewStatus::Pending);
        assert_eq!(
            pending.review_request_reason,
            Some(ReviewRequestReason::Uncertain)
        );
        assert!(pending.week.is_none());
    }
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);
}
