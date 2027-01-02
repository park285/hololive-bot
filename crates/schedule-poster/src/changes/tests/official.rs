use std::time::Duration;

use hololive_db::postgres::{Querier, Statement};

use super::super::ChangesLoop;
use crate::tests::pipeline::{Pipeline, SOPHIA_USER, model_reply};
use crate::tests::server::{Reply, Seen};

const RELEVANT: &str = r#"{"answers":{"schedule_info":{"noul":0.9},"kind":{"choice":"announce"}},"usage":{"total_input_tokens":12}}"#;
const ADDED: &str = r#"{"items":[{"row":null,"date":"2026-11-13","start":"21:00","tz":"JST","status":"planned","text":"らでんの部屋","evidence":"Title: らでんの部屋","new_detail":"らでんの部屋","replaces":""}]}"#;
const TRANSLATED: &str = r#"{"rows":[{"index":1,"title_ko":"라덴의 방","with_ko":["라덴"],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#;
const POSTS: &str = "SELECT channel_id || '|' || status || '|' || body FROM schedule_poster_posts ORDER BY posted_at, post_id";
const ENTRY: &str = "Post by the hololive official schedule about a stream this streamer joins: https://www.youtube.com/watch?v=vRadenRoom1\n\nOfficial schedule entry (this streamer is a guest):\nStart: 2026-11-13 21:00 JST\nTitle: らでんの部屋\nChannel: 儒烏風亭らでん\nWith: 儒烏風亭らでん";

pub(super) fn routed(seen: &Seen) -> Reply {
    let path = seen.path();
    if path == "/v1beta/decisions" {
        Reply::json(200, RELEVANT)
    } else if path.contains(":streamGenerateContent") {
        model_reply(if seen.text().contains("Current schedule rows:") {
            ADDED
        } else {
            TRANSLATED
        })
    } else {
        Reply::json(404, "")
    }
}

pub(super) async fn run(fx: &Pipeline, sql: &'static str) {
    let lease = fx.db.pool().acquire().await.expect("lease");
    lease
        .execute(&Statement::asset(sql), &[])
        .await
        .expect("fixture statement");
}

pub(super) async fn pipeline() -> Pipeline {
    let fx = Pipeline::new(true, routed).await;
    fx.empty_timelines().await;
    fx
}

async fn listed() -> Pipeline {
    let fx = pipeline().await;
    install_sources(&fx).await;
    fx
}

pub(super) async fn install_sources(fx: &Pipeline) {
    fx.publish_rows().await;
    run(
        fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vRadenRoom1', '', 'らでんの部屋', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}'), \
         ('g2', 'hololive_official', 'o2', 'vMikoGuest1', '', 'みこの部屋', '2026-11-13T13:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{さくらみこ}'), \
         ('g3', 'hololive_official', 'o3', 'vNextWeek01', '', '来週のコラボ', '2026-11-17T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}'), \
         ('g4', 'hololive_official', 'o4', 'vEarlier001', '', 'さっきのコラボ', '2026-11-11T10:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}'), \
         ('g5', 'hololive_official', 'o5', 'vSoloRaden1', '', 'ソロ', '2026-11-13T14:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{}'), \
         ('g6', 'hololive_official', 'o6', 'vSophiaHost', '', 'そぴあの部屋', '2026-11-14T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{儒烏風亭らでん}')",
    )
    .await;
    run(
        fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vRadenRoom1', 'UCdXAk5MpyLD8594lm_OvtGQ', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed'), \
         ('vSophiaHost', 'UCROQtXcp2loQEmvpe5rhJzQ', 'UPCOMING', '2026-11-14T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;
}

#[tokio::test]
async fn an_official_collab_reaches_a_guest_who_posted_nothing() {
    let fx = listed().await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    assert_eq!(
        fx.texts(POSTS).await,
        [format!("UCROQtXcp2loQEmvpe5rhJzQ|matched|{ENTRY}")]
    );
    assert_eq!(
        fx.texts("SELECT kind FROM schedule_poster_changes").await,
        ["added"]
    );
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    assert_eq!(fx.texts(POSTS).await.len(), 1);
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 0);
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);
    assert_eq!(
        fx.texts(
            "SELECT array_to_string(with_ko, ',') || '|' || place_ko FROM schedule_poster_changes"
        )
        .await,
        ["라덴|라덴 채널"]
    );
    let mut urls = Vec::new();
    while let Some(notice) = fx
        .shared
        .store
        .claim_notice(Duration::from_secs(60))
        .await
        .expect("claim")
    {
        urls.push(notice.post_url);
    }
    assert!(
        urls.contains(&Some(
            "https://www.youtube.com/watch?v=vRadenRoom1".to_owned()
        )),
        "{urls:?}"
    );
}

#[tokio::test]
async fn an_official_collab_already_on_the_poster_does_not_announce_a_change() {
    let fx = listed().await;
    run(
        &fx,
        "UPDATE schedule_poster_rows SET day = '2026-11-13', source_text = 'らでんの部屋 コラボ', title_ko = '라덴의 방 합방', with_ko = '{라덴}' WHERE ordinal = 1",
    )
    .await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("cycle");
    assert_eq!(
        fx.texts("SELECT kind FROM schedule_poster_notices").await,
        ["published"]
    );
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 0);
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 0);
    assert_eq!(
        fx.texts("SELECT kind || '|' || slot || '|' || day || '|' || start_time || '|' || status FROM schedule_poster_changes WHERE title_ko IS NULL AND source_text <> ''").await,
        ["same|1|2026-11-13|21:00|planned"]
    );
}

#[tokio::test]
async fn a_new_detail_at_the_same_time_is_announced_once() {
    let fx = listed().await;
    run(
        &fx,
        "UPDATE schedule_poster_rows SET day = '2026-11-13', source_text = 'コラボ', title_ko = '합방' WHERE ordinal = 1",
    )
    .await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    fx.shared.detect_changes(&mut state).await.expect("repeat");
    assert_eq!(
        fx.texts("SELECT kind FROM schedule_poster_notices ORDER BY id")
            .await,
        ["published", "changed"]
    );
    assert_eq!(
        fx.texts("SELECT kind || '|' || title_ko FROM schedule_poster_changes WHERE start_time IS NULL AND day IS NULL AND status IS NULL").await,
        ["content_changed|라덴의 방"]
    );
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 0);
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);
}

#[tokio::test]
async fn a_collab_found_only_through_its_holodex_time_still_reaches_the_guest() {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vRadenRoom1', '', 'らでんの部屋', '2026-11-20T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}'), \
         ('g1', 'holodex', 'h1', 'vRadenRoom1', 'UCdXAk5MpyLD8594lm_OvtGQ', 'らでんの部屋', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{}')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    assert_eq!(
        fx.texts(POSTS).await,
        [format!("UCROQtXcp2loQEmvpe5rhJzQ|matched|{ENTRY}")]
    );
}

#[tokio::test]
async fn a_guest_added_later_rejudges_the_same_post_without_a_second_change() {
    let fx = listed().await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    run(
        &fx,
        "UPDATE youtube_schedule_items SET collabo_talent_names = '{宙科そぴあ,さくらみこ}' WHERE video_id = 'vRadenRoom1'",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    let posts = fx.texts(POSTS).await;
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert!(
        posts[0].ends_with("With: 儒烏風亭らでん, さくらみこ"),
        "{posts:?}"
    );
    assert!(posts[0].contains("|matched|"), "{posts:?}");
    assert_eq!(
        fx.texts("SELECT kind FROM schedule_poster_changes").await,
        ["added"]
    );
    assert_eq!(
        fx.texts("SELECT count(*)::text FROM schedule_poster_notices WHERE kind = 'changed'")
            .await,
        ["1"]
    );
}

#[tokio::test]
async fn a_lost_confirmation_withdraws_the_guest_and_can_be_restored() {
    let fx = listed().await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("listed");
    run(&fx, "UPDATE youtube_collab_decisions SET participating = '{}', absent = '{宙科そぴあ}' WHERE video_id = 'vRadenRoom1'").await;
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("withdraw");
    assert_eq!(
        fx.texts("SELECT status FROM schedule_poster_posts WHERE collab_withdrawn")
            .await,
        ["not_relevant"]
    );
    assert_eq!(
        fx.texts("SELECT kind FROM schedule_poster_changes").await,
        Vec::<String>::new()
    );
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 0);
    run(&fx, "UPDATE youtube_collab_decisions SET participating = '{宙科そぴあ}', absent = '{}' WHERE video_id = 'vRadenRoom1'").await;
    fx.shared.detect_changes(&mut state).await.expect("rejoin");
    assert_eq!(
        fx.texts("SELECT kind FROM schedule_poster_changes").await,
        ["added"]
    );
    assert_eq!(
        fx.texts("SELECT kind FROM schedule_poster_notices WHERE kind = 'changed'")
            .await,
        ["changed"]
    );
}

#[tokio::test]
async fn shrinking_a_cast_removes_only_the_departing_name_and_preserves_revocation() {
    let fx = listed().await;
    let mut state = ChangesLoop::default();
    run(&fx, "UPDATE youtube_collab_decisions SET participating = '{宙科そぴあ,音乃瀬奏}' WHERE video_id = 'vRadenRoom1'").await;
    fx.shared.detect_changes(&mut state).await.expect("listed");
    assert!(fx.texts(POSTS).await[0].ends_with("音乃瀬奏"));
    run(&fx, "UPDATE youtube_collab_decisions SET participating = '{宙科そぴあ}', absent = '{音乃瀬奏}' WHERE video_id = 'vRadenRoom1'").await;
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("corrected");
    assert_eq!(
        fx.texts(POSTS).await,
        [format!("UCROQtXcp2loQEmvpe5rhJzQ|matched|{ENTRY}")]
    );
    run(&fx, "UPDATE schedule_poster_posts SET status = 'revoked', matched_poster_id = NULL, matched_rows_at = NULL").await;
    run(&fx, "UPDATE youtube_collab_decisions SET participating = '{宙科そぴあ,さくらみこ}' WHERE video_id = 'vRadenRoom1'").await;
    fx.shared.detect_changes(&mut state).await.expect("revoked");
    assert_eq!(
        fx.texts(POSTS).await,
        [format!("UCROQtXcp2loQEmvpe5rhJzQ|revoked|{ENTRY}")]
    );
}

#[tokio::test]
async fn withdrawn_guests_keep_the_original_announcement_and_past_appearances() {
    let fx = listed().await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("listed");
    run(&fx,
        "INSERT INTO schedule_poster_posts(post_id,channel_id,posted_at,body)
         SELECT x.id, d.channel_id, d.posted_at, x.head || substring(d.body FROM strpos(d.body, E'\\n\\n'))
         FROM schedule_poster_posts d CROSS JOIN (VALUES (801,'配信 https://youtu.be/vRadenRoom1'), (802,'Post by Raden about a stream this streamer joins.')) x(id,head)"
    ).await;
    run(&fx, "UPDATE schedule_poster_posts SET body = replace(body, '2026-11-13 21:00', '2026-11-10 21:00') WHERE post_id = 802").await;
    run(&fx, "UPDATE youtube_schedule_items SET collabo_talent_names = '{}' WHERE video_id = 'vRadenRoom1'").await;
    let schedule = fx
        .shared
        .store
        .published_rows(
            crate::tests::pipeline::SOPHIA_CHANNEL,
            crate::tests::harness::date("2026-11-11"),
        )
        .await
        .expect("schedule")
        .expect("published");
    fx.shared
        .official_posts(&fx.shared.config.targets[0], &schedule)
        .await
        .expect("sync");
    assert_eq!(
        fx.texts("SELECT body FROM schedule_poster_posts WHERE post_id = 801")
            .await,
        ["配信 https://youtu.be/vRadenRoom1"]
    );
    assert_eq!(
        fx.texts("SELECT status FROM schedule_poster_posts WHERE post_id = 802")
            .await,
        ["unjudged"]
    );
}

#[tokio::test]
async fn a_moved_official_collab_arrives_as_a_new_post() {
    let fx = listed().await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    run(
        &fx,
        "UPDATE youtube_live_sessions SET scheduled_start_time = '2026-11-13T13:00:00Z' WHERE video_id = 'vRadenRoom1'",
    )
    .await;
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    let posts = fx.texts(POSTS).await;
    assert_eq!(posts.len(), 2, "{posts:?}");
    assert!(
        posts
            .iter()
            .any(|post| post.contains("Start: 2026-11-13 22:00 JST")),
        "{posts:?}"
    );
}

async fn mentioned(rows: &'static str) -> Pipeline {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(&fx, rows).await;
    hololive_dbtest::confirm_collabs(&fx.db).await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vRadenRoom1', 'UCdXAk5MpyLD8594lm_OvtGQ', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    fx
}

#[tokio::test]
async fn a_holodex_mention_reaches_a_guest_the_official_schedule_left_out() {
    for rows in [
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vRadenRoom1', '', 'らでんの部屋', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{}'), \
         ('g1', 'holodex', 'h1', 'vRadenRoom1', 'UCdXAk5MpyLD8594lm_OvtGQ', 'らでんの部屋', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{UCROQtXcp2loQEmvpe5rhJzQ}')",
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'holodex', 'h1', 'vRadenRoom1', 'UCdXAk5MpyLD8594lm_OvtGQ', 'らでんの部屋', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{UCROQtXcp2loQEmvpe5rhJzQ}')",
    ] {
        let fx = mentioned(rows).await;
        let mut state = ChangesLoop::default();
        fx.shared.detect_changes(&mut state).await.expect("cycle");
        assert_eq!(
            fx.texts(POSTS).await,
            [format!("UCROQtXcp2loQEmvpe5rhJzQ|matched|{ENTRY}")],
            "{rows}"
        );
    }
}

#[tokio::test]
async fn holodex_mentions_join_official_guests_once_and_by_member_name() {
    let fx = mentioned(
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vRadenRoom1', '', 'らでんの部屋', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ,さくらみこ}'), \
         ('g1', 'holodex', 'h1', 'vRadenRoom1', 'UCdXAk5MpyLD8594lm_OvtGQ', 'らでんの部屋', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{UC-hM6YJuNYVAmUWxeIr9FeA,UCROQtXcp2loQEmvpe5rhJzQ,UCUKD-uaobj9jiqB-VXt71mA}')",
    )
    .await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    let posts = fx.texts(POSTS).await;
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert!(
        posts[0].ends_with("With: 儒烏風亭らでん, さくらみこ, 獅白ぼたん"),
        "{posts:?}"
    );
}

async fn announce(fx: &Pipeline, text: &str) {
    fx.timeline(&serde_json::json!([{
        "id": "301",
        "text": text,
        "created_timestamp": 1_794_279_600,
        "author": {"id": SOPHIA_USER, "name": "Sophia"},
    }]))
    .await;
}

#[tokio::test]
async fn an_announced_collab_follows_its_late_confirmation_and_its_new_start() {
    const BODY: &str = "SELECT body FROM schedule_poster_posts WHERE post_id = 301";
    let fx = listed().await;
    run(
        &fx,
        "DELETE FROM youtube_collab_decisions WHERE video_id = 'vSophiaHost'",
    )
    .await;
    let text = "コラボします https://youtu.be/vSophiaHost";
    announce(&fx, text).await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    assert_eq!(fx.texts(BODY).await, [text]);

    hololive_dbtest::confirm_collabs(&fx.db).await;
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    let confirmed = fx.texts(BODY).await;
    assert!(
        confirmed[0].contains("Start: 2026-11-14 21:00 JST"),
        "{confirmed:?}"
    );

    run(
        &fx,
        "UPDATE youtube_live_sessions SET scheduled_start_time = '2026-11-14T13:00:00Z' WHERE video_id = 'vSophiaHost'",
    )
    .await;
    for _ in 0..2 {
        fx.shared.detect_changes(&mut state).await.expect("moved");
    }
    let moved = fx.texts(BODY).await;
    assert!(
        moved[0].contains("Start: 2026-11-14 22:00 JST") && !moved[0].contains("21:00"),
        "{moved:?}"
    );
}

#[tokio::test]
async fn a_post_linking_a_collab_after_the_poster_week_is_judged_once() {
    let fx = listed().await;
    announce(
        &fx,
        "来週のコラボ https://www.youtube.com/watch?v=vNextWeek01",
    )
    .await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    let judged = fx.server.requests("/v1beta/decisions").len();
    let stored = fx.texts(POSTS).await;

    for _ in 0..2 {
        fx.shared.detect_changes(&mut state).await.expect("repeat");
    }

    assert!(
        stored.iter().any(|post| post.contains("vNextWeek01")),
        "{stored:?}"
    );
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), judged);
    assert_eq!(fx.texts(POSTS).await, stored);
}
