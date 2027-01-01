use std::sync::Arc;

use hololive_api_shared::scheduleposter::{Candidate, ReviewStatus};
use hololive_db::postgres::{Querier, Statement};
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime};

use super::candidates::candidate_from;
use super::purge_cutoff;
use crate::tests::harness::{date, go_testdata};
use crate::tests::pipeline::{Pipeline, SOPHIA_CHANNEL, SOPHIA_USER, now, x_posts};
use crate::tests::server::Reply;

const POSTER_ID: i64 = 2_119_784_604_752_343_207;
const IDS: &str = "SELECT id::text FROM schedule_posters ORDER BY schedule_posters.id";

fn recorded() -> Value {
    let mut statuses = Vec::new();
    for name in [
        "statuses_page1.json",
        "statuses_page2.json",
        "statuses_page3.json",
    ] {
        let page: Value =
            serde_json::from_slice(&std::fs::read(go_testdata(name)).expect("page")).expect("json");
        statuses.extend(page["results"].as_array().expect("results").iter().cloned());
    }
    Value::Array(statuses)
}

fn poster(id: i64, posted: OffsetDateTime) -> Value {
    json!({
        "id": id.to_string(), "text": "Weekly schedule", "created_timestamp": posted.unix_timestamp(),
        "author": {"id": SOPHIA_USER},
        "media": {"photos": [{"type": "photo", "url": "https://pbs.twimg.com/media/weekly.jpg"}]}
    })
}

async fn pipeline() -> Pipeline {
    Pipeline::new(false, |_| Reply::json(404, "")).await
}

fn read_count(metrics: &str, result: &str) -> bool {
    ["x_pages", "x_page_episodes"].iter().all(|family| {
        let line = format!(
            r#"hololive_schedule_poster_{family}_total{{channel_id="{SOPHIA_CHANNEL}",result="{result}",route="media"}} 1"#
        );
        metrics.lines().any(|got| got == line)
    })
}

#[tokio::test]
async fn collect_stores_only_recent_own_poster_originals() {
    let fx = pipeline().await;
    fx.timeline(&recorded()).await;
    fx.shared.collect().await.expect("collect");
    assert_eq!(fx.texts(IDS).await, [POSTER_ID.to_string()]);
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
    assert_eq!(fx.texts(IDS).await.len(), 1);
    let metrics = fx.metrics();
    assert!(
        metrics.contains(r#"x_scans_total{result="completed",task="collect"} 2"#),
        "{metrics}"
    );
    assert!(fx.server.seen().is_empty());
}

#[tokio::test]
async fn collect_keeps_posters_from_the_last_eight_days_only() {
    let fx = pipeline().await;
    let inside = now() - Duration::days(8) + Duration::minutes(1);
    let outside = now() - Duration::days(8) - Duration::minutes(1);
    fx.timeline(&json!([poster(902, inside), poster(901, outside)]))
        .await;
    fx.shared.collect().await.expect("collect");
    assert_eq!(fx.texts(IDS).await, ["902"]);
}

#[tokio::test]
async fn collect_reports_a_timeline_that_was_never_collected_and_keeps_going() {
    let fx = pipeline().await;
    let error = fx.shared.collect().await.expect_err("nothing collected");
    let error = hololive_shared::failure::render(&error);
    assert!(error.contains(SOPHIA_USER), "{error}");
    assert!(error.contains("x timeline not collected"), "{error}");
    assert_eq!(fx.texts(IDS).await, [] as [String; 0]);
    let metrics = fx.metrics();
    assert!(read_count(&metrics, "failed"), "{metrics}");
    assert!(
        metrics.contains(r#"x_scans_total{result="source_error",task="collect"} 1"#),
        "{metrics}"
    );
    assert_eq!(
        fx.texts("SELECT x_user_id || '|' || extract(epoch FROM wanted_from)::bigint || '|' || (wanted_until > to_timestamp(1794398400)) FROM x_timeline_targets").await,
        [format!("{SOPHIA_USER}|1793707200|true")]
    );
}

#[tokio::test]
async fn a_stale_or_short_timeline_still_yields_its_posters_and_reports_the_gap() {
    for (age, covered_days, reason) in [
        (Duration::minutes(31), 30, "x timeline stale"),
        (Duration::minutes(24), 7, "x timeline window not covered"),
    ] {
        let fx = pipeline().await;
        let collected = now() - age;
        let posts = x_posts(
            SOPHIA_USER,
            &json!([poster(902, now() - Duration::hours(1))]),
        );
        hololive_api_shared::scheduleposter::xtimeline::fixture::collect(
            fx.db.pool(),
            SOPHIA_USER,
            collected,
            now() - Duration::days(covered_days),
            &posts,
        )
        .await;
        let error = fx.shared.collect().await.expect_err("gap");
        let error = hololive_shared::failure::render(&error);
        assert!(error.contains(reason), "{error}");
        assert_eq!(fx.texts(IDS).await, ["902"], "{reason}");
        assert!(read_count(&fx.metrics(), "failed"), "{reason}");
    }
}

#[tokio::test]
async fn a_timeline_collected_within_the_freshness_window_is_complete() {
    let mut fx = pipeline().await;
    fx.timeline(&json!([poster(902, now() - Duration::hours(1))]))
        .await;
    fx.shared.clock = Arc::new(|| now() + Duration::minutes(30));
    fx.shared.collect().await.expect("fresh enough");
    assert!(read_count(&fx.metrics(), "succeeded"));
}

#[tokio::test]
async fn a_rejected_insert_is_stored_by_the_next_collect() {
    let fx = pipeline().await;
    fx.timeline(&recorded()).await;
    let admin = fx.db.pool().acquire().await.expect("fixture admin");
    admin
        .execute(
            &Statement::asset("REVOKE INSERT ON schedule_posters FROM hololive_runtime"),
            &[],
        )
        .await
        .expect("block inserts");
    let error = fx.shared.collect().await.expect_err("write rejected");
    assert!(hololive_shared::failure::render(&error).contains("insert schedule poster candidates"));
    admin
        .execute(
            &Statement::asset("GRANT INSERT ON schedule_posters TO hololive_runtime"),
            &[],
        )
        .await
        .expect("allow inserts");
    drop(admin);
    fx.shared.collect().await.expect("retry storage");
    assert_eq!(fx.texts(IDS).await, [POSTER_ID.to_string()]);
}

#[test]
fn only_an_original_poster_post_with_a_twitter_photo_becomes_a_candidate() {
    let target = crate::config::Target {
        x_user_id: SOPHIA_USER.to_owned(),
        channel_id: SOPHIA_CHANNEL.to_owned(),
        ..crate::config::Target::default()
    };
    let candidate = |edit: fn(&mut Value)| {
        let mut status = poster(401, now());
        edit(&mut status);
        candidate_from(&x_posts(SOPHIA_USER, &json!([status]))[0], &target).map(|found| found.id)
    };
    assert_eq!(candidate(|_| {}), Some(401));
    assert_eq!(
        candidate(|status| status["replying_to"] = json!({"status": "400"})),
        None
    );
    assert_eq!(candidate(|status| status["text"] = json!("おはよう")), None);
    assert_eq!(candidate(|status| status["media"] = json!([])), None);
    assert_eq!(
        candidate(|status| {
            status["media"]["photos"][0]["url"] = json!("https://example.com/weekly.jpg");
        }),
        None
    );
    assert_eq!(candidate(|status| status["id"] = json!("0")), None);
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
