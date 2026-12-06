use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use time::OffsetDateTime;

use crate::admin::scheduleposter::tests::harness::date;
use crate::admin::scheduleposter::tests::pipeline::{
    Pipeline, SOPHIA_CHANNEL, SOPHIA_USER, jpeg, model_reply,
};
use crate::admin::scheduleposter::tests::server::{Reply, Seen};
use crate::scheduleposter::{Candidate, ReviewRequestReason, ReviewStatus, Reviewer, Week};

const CERTAIN: &str = r#"{"answers":{"is_schedule":{"noul":0.93},"one_week":{"noul":0.91},"one_streamer":{"noul":0.92}},"usage":{"total_input_tokens":10}}"#;
const NOT_SCHEDULE: &str = r#"{"answers":{"is_schedule":{"noul":0.1},"one_week":{"noul":0.9},"one_streamer":{"noul":0.9}}}"#;
const PARTIAL: &str = r#"{"answers":{"is_schedule":{"noul":0.93},"one_week":{"noul":0.19},"one_streamer":{"noul":0.91}}}"#;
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
