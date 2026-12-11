use serde_json::{Value, json};

use super::super::ChangesLoop;
use crate::admin::scheduleposter::tests::pipeline::{Pipeline, SOPHIA_USER};
use crate::admin::scheduleposter::tests::server::Reply;
use crate::scheduleposter::MAX_POST_CHARS;

const BODIES: &str = "SELECT body FROM schedule_poster_posts ORDER BY post_id";

fn status(id: u64, posted: i64, text: &str) -> Value {
    json!({"id": id.to_string(), "text": text, "created_timestamp": posted, "author": {"id": SOPHIA_USER, "name": "Sophia"}})
}

fn quoted(mut host: Value, (author, name): (&str, &str), posted: i64, text: &str) -> Value {
    host["quote"] = json!({"type": "status", "text": text, "created_timestamp": posted, "author": {"id": author, "name": name}});
    host
}

async fn collected(results: Vec<Value>) -> Pipeline {
    let page = json!({"results": results, "cursor": {"bottom": "p2"}}).to_string();
    let fx = Pipeline::new(true, move |seen| {
        if seen.path().starts_with("/api.fxtwitter.com/") {
            Reply::json(200, page.as_str())
        } else {
            Reply::json(503, "")
        }
    })
    .await;
    fx.publish_rows().await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("paused cycle");
    fx
}

#[tokio::test]
async fn collection_keeps_clean_own_posts_from_the_week() {
    let mut other = status(201, 1_794_279_600, "他人の告知");
    other["author"]["id"] = json!("2002");
    let fx = collected(vec![
        status(202, 1_794_279_600, "  配信\u{0}告知\n21時〜"),
        other,
        status(202, 1_794_279_600, "重複"),
        status(203, 1_794_283_200, " \t\n"),
        status(204, 1_794_286_800, &"長".repeat(MAX_POST_CHARS + 5)),
        status(205, 1_794_148_200, "主の週の前日に書いた予定"),
        status(206, 1_794_135_600, "ポスター前の告知"),
    ])
    .await;
    assert_eq!(
        fx.texts(BODIES).await,
        [
            "  配信 告知\n21時〜".to_owned(),
            "長".repeat(MAX_POST_CHARS)
        ]
    );
    assert_eq!(fx.server.requests("/api.fxtwitter.com/").len(), 1);
}

#[tokio::test]
async fn collection_appends_another_accounts_quoted_post_within_the_limit() {
    let noon = 1_794_279_600;
    let fx = collected(vec![
        quoted(
            status(211, 1_794_281_400, "明日のコラボはこちら！"),
            ("3003", " 霧島なぎ\n🌙 "),
            noon,
            "📢明日20時から\t\n#クイズ王決定戦",
        ),
        quoted(
            status(212, 1_794_283_200, "配信開始！"),
            (SOPHIA_USER, "本人"),
            1_794_268_800,
            "このあと13時から雑談",
        ),
        {
            let mut gone = status(213, 1_794_286_800, "これ見て");
            gone["quote"] = json!({"type": "tombstone"});
            gone
        },
        quoted(
            status(214, 1_794_290_400, &"長".repeat(MAX_POST_CHARS - 10)),
            ("3003", "霧島なぎ"),
            noon,
            "入らない引用",
        ),
        quoted(
            status(215, 1_794_294_000, &"長".repeat(MAX_POST_CHARS - 50)),
            ("3003", "N"),
            noon,
            &"引".repeat(100),
        ),
    ])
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
async fn an_old_thread_head_does_not_end_collection_before_later_pages() {
    let mut reply = status(302, 1_794_369_600, "水曜の追記");
    reply["replying_to"] = json!({"status": "301"});
    let first = json!({
        "results": [status(303, 1_794_366_000, "水曜の告知"), status(301, 1_794_193_200, "週間スケジュール"), reply],
        "cursor": {"bottom": "p2"}
    })
    .to_string();
    let second = json!({
        "results": [status(304, 1_794_300_000, "火曜の変更")],
        "cursor": {"bottom": ""}
    })
    .to_string();
    let fx = Pipeline::new(true, move |seen| {
        if !seen.path().starts_with("/api.fxtwitter.com/") {
            Reply::json(503, "")
        } else if seen.uri.ends_with("&cursor=p2") {
            Reply::json(200, second.as_str())
        } else {
            Reply::json(200, first.as_str())
        }
    })
    .await;
    fx.publish_rows().await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("paused cycle");
    assert_eq!(fx.texts(BODIES).await, ["水曜の告知", "火曜の変更"]);
    assert_eq!(fx.server.requests("/api.fxtwitter.com/").len(), 2);
}
