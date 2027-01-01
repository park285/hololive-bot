use hololive_api_shared::scheduleposter::MAX_POST_CHARS;
use serde_json::{Value, json};

use super::super::ChangesLoop;
use crate::tests::pipeline::{Pipeline, SOPHIA_USER, now, x_posts};
use crate::tests::server::Reply;

const BODIES: &str = "SELECT body FROM schedule_poster_posts ORDER BY post_id";
const OTHER: &str = r#"{"answers":{"schedule_info":{"noul":0.1},"kind":{"choice":"other"}}}"#;

fn status(id: u64, posted: i64, text: &str) -> Value {
    json!({"id": id.to_string(), "text": text, "created_timestamp": posted, "author": {"id": SOPHIA_USER, "name": "Sophia"}})
}

fn quoted(mut host: Value, author: &str, name: &str, posted: i64, text: &str) -> Value {
    host["quote"] = json!({"type": "status", "text": text, "created_timestamp": posted, "author": {"id": author, "name": name}});
    host
}

async fn published(judging: bool) -> Pipeline {
    let fx = Pipeline::new(judging, |seen| {
        if seen.path() == "/v1beta/decisions" {
            Reply::json(200, OTHER)
        } else {
            Reply::json(503, "")
        }
    })
    .await;
    fx.publish_rows().await;
    fx
}

async fn collected(statuses: Value) -> Pipeline {
    let fx = published(false).await;
    fx.timeline(&statuses).await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("cycle");
    fx
}

#[tokio::test]
async fn collection_keeps_clean_own_posts_from_the_week() {
    let fx = collected(json!([
        status(202, 1_794_279_600, "  配信\u{7}告知\n21時〜"),
        status(203, 1_794_283_200, " \t\n"),
        status(204, 1_794_286_800, &"長".repeat(MAX_POST_CHARS + 5)),
        status(205, 1_794_148_200, "主の週の前日に書いた予定"),
        status(206, 1_794_135_600, "ポスター前の告知"),
    ]))
    .await;
    assert_eq!(
        fx.texts(BODIES).await,
        [
            "  配信 告知\n21時〜".to_owned(),
            "長".repeat(MAX_POST_CHARS)
        ]
    );
    assert!(fx.server.seen().is_empty());
}

#[tokio::test]
async fn collection_appends_another_accounts_quoted_post_within_the_limit() {
    let noon = 1_794_279_600;
    let mut gone = status(213, 1_794_286_800, "これ見て");
    gone["quote"] = json!({"type": "tombstone"});
    let fx = collected(json!([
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
        gone,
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
    ]))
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
async fn replies_and_the_posters_own_week_head_are_not_collected() {
    let mut reply = status(302, 1_794_369_600, "水曜の追記");
    reply["replying_to"] = json!({"status": "301"});
    let fx = collected(json!([
        status(303, 1_794_366_000, "水曜の告知"),
        status(301, 1_794_193_200, "週間スケジュール"),
        reply,
        status(304, 1_794_300_000, "火曜の変更"),
    ]))
    .await;
    assert_eq!(fx.texts(BODIES).await, ["水曜の告知", "火曜の変更"]);
}

#[tokio::test]
async fn a_complete_read_reports_the_collection_as_completed() {
    let fx = published(true).await;
    fx.timeline(&json!([status(501, 1_794_279_600, " ")])).await;
    let mut state = ChangesLoop::default();
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("completed cycle");
    assert!(state.incomplete.is_empty());
    let metrics = fx.metrics();
    assert!(metrics.contains("hololive_schedule_poster_collection_total{result=\"completed\"} 1"));
    assert!(metrics.contains(r#"x_scans_total{result="completed",task="changes"} 1"#));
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
async fn a_stale_timeline_keeps_its_posts_unjudged_until_a_fresh_read_covers_the_gap() {
    let fx = published(true).await;
    let initial = status(601, 1_794_279_600, "initial");
    let recent = status(604, 1_794_366_000, "recent");
    fx.timeline(&json!([initial])).await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("initial");
    assert!(state.incomplete.is_empty());
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 1);

    fx.stale_timeline(SOPHIA_USER, &json!([recent, initial]))
        .await;
    fx.shared.detect_changes(&mut state).await.expect("stale");
    assert!(!state.incomplete.is_empty());
    assert_eq!(fx.texts(BODIES).await, ["initial", "recent"]);
    assert_eq!(
        fx.texts("SELECT status FROM schedule_poster_posts ORDER BY post_id")
            .await,
        ["not_relevant", "unjudged"]
    );
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 1);
    let metrics = fx.metrics();
    assert!(
        metrics.contains("hololive_schedule_poster_collection_total{result=\"source_error\"} 1"),
        "{metrics}"
    );
    assert!(metrics.contains(r#"x_scans_total{result="source_error",task="changes"} 1"#));

    let missed = status(602, 1_794_300_000, "missed");
    let middle = status(603, 1_794_350_000, "middle");
    fx.timeline(&json!([recent, middle, missed, initial])).await;
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("recovery");
    assert!(state.incomplete.is_empty());
    assert_eq!(
        fx.texts(BODIES).await,
        ["initial", "missed", "middle", "recent"]
    );
    assert_eq!(
        fx.texts("SELECT DISTINCT status FROM schedule_poster_posts")
            .await,
        ["not_relevant"]
    );
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 4);
}

#[tokio::test]
async fn a_timeline_must_reach_back_to_the_poster_to_be_complete() {
    let fx = published(true).await;
    let poster = time::OffsetDateTime::from_unix_timestamp(1_794_193_200).expect("poster");
    let posts = x_posts(SOPHIA_USER, &json!([status(701, 1_794_279_600, "告知")]));
    let statuses = "SELECT status FROM schedule_poster_posts";
    let mut state = ChangesLoop::default();

    let short = poster + time::Duration::seconds(1);
    hololive_api_shared::scheduleposter::xtimeline::fixture::collect(
        fx.db.pool(),
        SOPHIA_USER,
        now(),
        short,
        &posts,
    )
    .await;
    fx.shared.detect_changes(&mut state).await.expect("short");
    assert!(!state.incomplete.is_empty());
    assert_eq!(fx.texts(statuses).await, ["unjudged"]);
    assert!(fx.server.requests("/v1beta/decisions").is_empty());

    hololive_api_shared::scheduleposter::xtimeline::fixture::collect(
        fx.db.pool(),
        SOPHIA_USER,
        now(),
        poster,
        &posts,
    )
    .await;
    fx.shared.detect_changes(&mut state).await.expect("reaches");
    assert!(state.incomplete.is_empty());
    assert_eq!(fx.texts(statuses).await, ["not_relevant"]);
}

#[tokio::test]
async fn a_timeline_that_was_never_collected_leaves_the_range_incomplete() {
    let fx = published(true).await;
    let mut state = ChangesLoop::default();
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("partial cycle");
    assert!(!state.incomplete.is_empty());
    require_incomplete_metrics(&fx);
    assert_eq!(fx.texts(BODIES).await, [] as [String; 0]);
}

#[tokio::test]
async fn a_post_collected_late_is_stored_even_when_newer_ones_were_already_read() {
    let fx = published(false).await;
    let newer = status(603, 1_794_366_000, "newer");
    fx.timeline(&json!([newer])).await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("initial");
    assert_eq!(fx.texts(BODIES).await, ["newer"]);
    fx.timeline(&json!([newer, status(602, 1_794_300_000, "late")]))
        .await;
    fx.shared.detect_changes(&mut state).await.expect("next");
    assert_eq!(fx.texts(BODIES).await, ["late", "newer"]);
    assert!(state.incomplete.is_empty());
}

#[tokio::test]
async fn accounts_sharing_a_channel_are_collected_separately() {
    let mut fx = published(false).await;
    let mut second = fx.shared.config.targets[0].clone();
    second.x_user_id = "1234".to_owned();
    fx.shared.config.targets.push(second);
    fx.timeline(&json!([status(701, 1_794_366_000, "first account")]))
        .await;
    let mut state = ChangesLoop::default();
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("second account missing");
    assert_eq!(fx.texts(BODIES).await, ["first account"]);
    assert!(!state.incomplete.is_empty());

    let mut other = status(702, 1_794_280_000, "second account");
    other["author"]["id"] = json!("1234");
    fx.timeline_at("1234", now(), &json!([other])).await;
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("both accounts");
    assert_eq!(fx.texts(BODIES).await, ["first account", "second account"]);
    assert!(state.incomplete.is_empty());
}

#[tokio::test]
async fn collected_x_posts_survive_official_and_enrichment_query_failures() {
    Box::pin(posts_after_dependency_failure("配信")).await;
    Box::pin(posts_after_dependency_failure(
        "配信 https://youtu.be/abcdefghijk",
    ))
    .await;
}

async fn posts_after_dependency_failure(text: &str) {
    use hololive_db::postgres::{Querier, Statement};

    let fx = published(true).await;
    fx.stale_timeline(SOPHIA_USER, &json!([status(801, 1_794_279_600, text)]))
        .await;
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
    let mut state = ChangesLoop::default();
    assert!(fx.shared.detect_changes(&mut state).await.is_err());
    assert_eq!(fx.texts(BODIES).await, [text]);
    assert_eq!(
        fx.texts("SELECT status FROM schedule_poster_posts").await,
        ["unjudged"]
    );
    require_incomplete_metrics(&fx);
}

fn require_incomplete_metrics(fx: &Pipeline) {
    let metrics = fx.metrics();
    assert!(
        metrics.contains("hololive_schedule_poster_collection_total{result=\"source_error\"} 1"),
        "{metrics}"
    );
    assert!(
        metrics.contains("hololive_schedule_poster_collection_last_completed_timestamp_seconds 0")
    );
}
