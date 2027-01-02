use std::sync::atomic::{AtomicUsize, Ordering};

use super::super::ChangesLoop;
use super::official::{pipeline, run};
use crate::tests::pipeline::{Pipeline, SOPHIA_USER, model_reply};
use crate::tests::server::{Reply, Seen};

const POSTS: &str = "SELECT channel_id || '|' || status || '|' || body FROM schedule_poster_posts ORDER BY posted_at, post_id";
const CHANGE_FIELDS: &str = "SELECT kind || '|' || title_ko || '|' || array_to_string(with_ko, ',') || '|' || place_ko FROM schedule_poster_changes ORDER BY post_id";
const CHANGED_NOTICES: &str =
    "SELECT count(*)::text FROM schedule_poster_notices WHERE kind = 'changed'";

#[tokio::test]
async fn fast_path_emits_no_t12_for_unmentioned_roster_member_and_falls_back_for_japanese_external_guest()
 {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vAsobi00001', '', 'アソビ大全', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ,さくらみこ}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vAsobi00001', 'UCdXAk5MpyLD8594lm_OvtGQ', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("no t12");
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);
    assert!(
        !fx.server
            .requests(":streamGenerateContent")
            .iter()
            .any(|seen| seen.text().contains("Current schedule rows:"))
    );
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["added|라덴의 방|라덴,미코|라덴 채널"]
    );
    assert_eq!(
        fx.texts("SELECT array_to_string(warnings, ',') FROM schedule_poster_changes")
            .await,
        [""]
    );

    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vExtJa00001', '', 'らでんの部屋', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ,渋谷ハル}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vExtJa00001', 'UCdXAk5MpyLD8594lm_OvtGQ', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("japanese external falls back");
    assert!(
        fx.server
            .requests(":streamGenerateContent")
            .iter()
            .any(|seen| seen.text().contains("Current schedule rows:"))
    );
    assert!(
        !fx.texts("SELECT array_to_string(with_ko, ',') FROM schedule_poster_changes")
            .await[0]
            .contains("渋谷ハル")
    );
}

#[tokio::test]
async fn unknown_host_preserves_existing_place_ko_while_multi_pov_clears_it() {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "UPDATE schedule_poster_rows SET day = '2026-11-13', source_text = 'コラボ', title_ko = '합방', place_ko = '특설 무대' WHERE ordinal = 1",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vUnknownHst', '', 'らでんの部屋', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("unknown host");
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["content_changed|라덴의 방||특설 무대"]
    );

    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "UPDATE schedule_poster_rows SET day = '2026-11-13', source_text = 'コラボ', title_ko = '합방', place_ko = '와타메 채널' WHERE ordinal = 1",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vWatamePov1', '', 'わためコラボ', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ,常闇トワ}'), \
         ('g2', 'hololive_official', 'o2', 'vTowaPov002', '', 'トワコラボ', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ,角巻わため}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vWatamePov1', 'UCqm3BQLlJfvkTsX_hvm0UmA', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed'), \
         ('vTowaPov002', 'UC1uv2Oq6kNxgATlCiez59hw', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("multi pov clears place");
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["content_changed|라덴의 방|토와,와타메|"]
    );
}

#[tokio::test]
async fn x_own_post_with_two_linked_videos_does_not_duplicate_surviving_block() {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vRadenRoom1', '', 'らでんの部屋', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}'), \
         ('g2', 'hololive_official', 'o2', 'vWatamePov1', '', 'わためコラボ', '2026-11-14T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vRadenRoom1', 'UCdXAk5MpyLD8594lm_OvtGQ', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed'), \
         ('vWatamePov1', 'UCqm3BQLlJfvkTsX_hvm0UmA', 'UPCOMING', '2026-11-14T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;
    fx.timeline(&serde_json::json!([{
        "id": "501",
        "text": "今週のコラボ https://youtu.be/vRadenRoom1 https://youtu.be/vWatamePov1",
        "created_timestamp": 1_794_279_600,
        "author": {"id": SOPHIA_USER, "name": "Sophia"},
    }]))
    .await;

    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("first");
    let before = fx
        .texts("SELECT body FROM schedule_poster_posts WHERE post_id = 501")
        .await;
    assert_eq!(before[0].matches("Official schedule entry").count(), 2);

    run(
        &fx,
        "INSERT INTO youtube_live_reconciliation_heads (video_id, status, end_reason) VALUES \
         ('vWatamePov1', 'ENDED', 'CANCELLED_BEFORE_LIVE')",
    )
    .await;
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("after cancel");
    let after = fx
        .texts("SELECT body FROM schedule_poster_posts WHERE post_id = 501")
        .await;
    assert_eq!(
        after[0].matches("Official schedule entry").count(),
        1,
        "{after:?}"
    );
    assert!(after[0].contains("らでんの部屋"), "{after:?}");
    assert!(!after[0].contains("わためコラボ"), "{after:?}");
}

#[tokio::test]
async fn reextracted_poster_updates_stale_anchor_body_instead_of_dropping_sync() {
    let fx = pipeline().await;
    super::official::install_sources(&fx).await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("first");
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["added|라덴의 방|라덴|라덴 채널"]
    );

    run(
        &fx,
        "UPDATE schedule_posters SET rows_extracted_at = rows_extracted_at + interval '1 minute' WHERE id = 7",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, scheduled_start_time, lifecycle_origin) VALUES \
         ('vSophiaSolo', 'UCROQtXcp2loQEmvpe5rhJzQ', 'UPCOMING', 'そぴあ枠', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;

    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("reextracted sync");
    let posts = fx.texts(POSTS).await;
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert!(!posts[0].contains("Channel:"), "{posts:?}");
    assert_eq!(fx.texts(CHANGE_FIELDS).await, ["added|라덴의 방|라덴|"]);
}

#[tokio::test]
async fn anchor_video_shift_within_twenty_minutes_keeps_start_when_sibling_holds_time() {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vWatamePov1', '', 'わためコラボ', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ,常闇トワ}'), \
         ('g2', 'hololive_official', 'o2', 'vTowaPov002', '', 'トワコラボ', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ,角巻わため}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vWatamePov1', 'UCqm3BQLlJfvkTsX_hvm0UmA', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed'), \
         ('vTowaPov002', 'UC1uv2Oq6kNxgATlCiez59hw', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("first");
    assert_eq!(fx.texts(POSTS).await.len(), 1);
    assert_eq!(fx.texts(CHANGED_NOTICES).await, ["1"]);
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);

    run(
        &fx,
        "UPDATE youtube_live_sessions SET scheduled_start_time = '2026-11-13T12:15:00Z' WHERE video_id = 'vWatamePov1'",
    )
    .await;
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("sibling holds start");
    let posts = fx.texts(POSTS).await;
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert!(
        posts[0].contains("Start: 2026-11-13 21:00 JST"),
        "{posts:?}"
    );
    assert_eq!(fx.texts(CHANGED_NOTICES).await, ["1"]);
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);
}

#[tokio::test]
async fn redundant_cutover_anchor_is_not_hijacked_onto_nearby_unrelated_cluster() {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vWatamePov1', '', 'わためコラボ', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ,常闇トワ}'), \
         ('g2', 'hololive_official', 'o2', 'vTowaPov002', '', 'トワコラボ', '2026-11-13T12:10:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ,角巻わため}'), \
         ('g3', 'hololive_official', 'o3', 'vBotanSolo1', '', 'ぼたん歌枠', '2026-11-13T12:15:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, topic_id, lifecycle_origin) VALUES \
         ('vWatamePov1', 'UCqm3BQLlJfvkTsX_hvm0UmA', 'UPCOMING', '2026-11-13T12:00:00Z', 'Mario_Kart', 'observed'), \
         ('vTowaPov002', 'UC1uv2Oq6kNxgATlCiez59hw', 'UPCOMING', '2026-11-13T12:10:00Z', 'Mario_Kart', 'observed'), \
         ('vBotanSolo1', 'UCUKD-uaobj9jiqB-VXt71mA', 'UPCOMING', '2026-11-13T12:15:00Z', 'Singing', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;
    run(
        &fx,
        "INSERT INTO schedule_poster_posts (post_id, channel_id, posted_at, body, status, schedule_info, kind, matched_poster_id, matched_rows_at) \
         SELECT 10, 'UCROQtXcp2loQEmvpe5rhJzQ', '2026-11-11T00:00:00Z'::timestamptz, \
         E'Post by the hololive official schedule about a stream this streamer joins: https://www.youtube.com/watch?v=vTowaPov002\\n\\nOfficial schedule entry (this streamer is a guest):\\nStart: 2026-11-13 21:10 JST\\nTitle: トワコラボ\\nChannel: 常闇トワ\\nWith: 常闇トワ, 角巻わため', \
         'unjudged', NULL::double precision, NULL::text, NULL::bigint, NULL::timestamptz \
         UNION ALL \
         SELECT 999, 'UCROQtXcp2loQEmvpe5rhJzQ', '2026-11-11T01:00:00Z'::timestamptz, \
         E'Post by the hololive official schedule about a stream this streamer joins: https://www.youtube.com/watch?v=vWatamePov1\\n\\nOfficial schedule entry (this streamer is a guest):\\nStart: 2026-11-13 21:00 JST\\nTitle: わためコラボ\\nChannel: 角巻わため\\nWith: 角巻わため, 常闇トワ', \
         'matched', 1.0, 'announce', id, rows_extracted_at FROM schedule_posters WHERE id = 7",
    )
    .await;
    run(
        &fx,
        "INSERT INTO schedule_poster_changes (post_id, channel_id, item, kind, day, start_time, status, source_text, title_ko, with_ko, place_ko) VALUES \
         (999, 'UCROQtXcp2loQEmvpe5rhJzQ', 1, 'added', '2026-11-13', '21:00', 'planned', 'Title: わためコラボ', '와타메 합방', '{와타메,토와}', '와타메 채널')",
    )
    .await;

    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("no hijack");
    let rows = fx
        .texts("SELECT post_id || '|' || collab_withdrawn::text || '|' || (strpos(body, 'vBotanSolo1') > 0)::text FROM schedule_poster_posts ORDER BY post_id")
        .await;
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert_eq!(rows[0], "10|true|false");
    assert_eq!(rows[1], "999|false|false");
    assert!(rows[2].ends_with("|false|true"), "{rows:?}");
}

#[tokio::test]
async fn nearby_concrete_title_placeholder_source_honorific_and_custom_place_behave_safely() {
    let fx = pipeline().await;
    super::official::install_sources(&fx).await;
    run(
        &fx,
        "UPDATE schedule_poster_rows SET day = '2026-11-13', start_time = '20:00', source_text = 'らでんの部屋', title_ko = '라덴의 방', with_ko = '{}' WHERE ordinal = 1",
    )
    .await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("nearby concrete title falls back");
    assert!(
        fx.server
            .requests(":streamGenerateContent")
            .iter()
            .any(|seen| seen.text().contains("Current schedule rows:"))
    );

    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "UPDATE schedule_poster_rows SET day = '2026-11-13', source_text = 'コラボ', title_ko = '마리오카트 대회' WHERE ordinal = 1",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vChatCollab', '', '雑談コラボ', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vChatCollab', 'UCdXAk5MpyLD8594lm_OvtGQ', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("placeholder source does not false-overlap");
    assert!(
        fx.server
            .requests(":streamGenerateContent")
            .iter()
            .any(|seen| seen.text().contains("Current schedule rows:"))
    );

    let fx = pipeline().await;
    super::official::install_sources(&fx).await;
    run(
        &fx,
        "UPDATE schedule_poster_rows SET day = '2026-11-13', source_text = 'らでんの部屋', title_ko = '라덴의 방', with_ko = '{\"라덴 선배\"}' WHERE ordinal = 1",
    )
    .await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("honorific dedup");
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 0);
    assert_eq!(
        fx.texts("SELECT kind FROM schedule_poster_changes").await,
        ["same"]
    );

    let fx = pipeline().await;
    super::official::install_sources(&fx).await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("initial");
    run(
        &fx,
        "UPDATE schedule_poster_changes SET place_ko = '특설 무대'",
    )
    .await;
    run(
        &fx,
        "UPDATE youtube_schedule_items SET collabo_talent_names = '{宙科そぴあ,さくらみこ}' WHERE video_id = 'vRadenRoom1'",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("custom place preserved on guest add");
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["added|라덴의 방|라덴,미코|특설 무대"]
    );
}

#[tokio::test]
async fn fast_path_retries_invalid_change_inside_translate_attempts() {
    let calls = AtomicUsize::new(0);
    let too_many_tags: Vec<String> = (1..=41).map(|i| format!("태그{i}")).collect();
    let bad_reply = serde_json::json!({
        "rows": [{
            "index": 1,
            "title_ko": "라덴의 방",
            "with_ko": [],
            "place_ko": "",
            "tags_ko": too_many_tags,
            "note_ko": "",
            "terms": [],
            "doubt_ko": ""
        }]
    })
    .to_string();
    let good_reply = r#"{"rows":[{"index":1,"title_ko":"라덴의 방","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#;
    let fx = Pipeline::new(true, move |seen: &Seen| {
        if seen.path().contains(":streamGenerateContent") {
            if calls.fetch_add(1, Ordering::Relaxed) == 0 {
                model_reply(&bad_reply)
            } else {
                model_reply(good_reply)
            }
        } else {
            Reply::json(404, "")
        }
    })
    .await;
    fx.empty_timelines().await;
    super::official::install_sources(&fx).await;

    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("retries invalid change");
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 2);
    assert_eq!(
        fx.texts("SELECT status FROM schedule_poster_posts").await,
        ["matched"]
    );
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["added|라덴의 방|라덴|라덴 채널"]
    );
}

#[tokio::test]
async fn x_own_replacement_respects_max_post_chars_with_trailing_retained_block() {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vRadenRoom1', '', 'らでん', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}'), \
         ('g2', 'hololive_official', 'o2', 'vWatamePov1', '', 'わためコラボ', '2026-11-14T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vRadenRoom1', 'UCdXAk5MpyLD8594lm_OvtGQ', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed'), \
         ('vWatamePov1', 'UCqm3BQLlJfvkTsX_hvm0UmA', 'UPCOMING', '2026-11-14T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;
    let pad = "a".repeat(3650);
    let text = format!("{pad} https://youtu.be/vRadenRoom1 https://youtu.be/vWatamePov1");
    fx.timeline(&serde_json::json!([{
        "id": "502",
        "text": text,
        "created_timestamp": 1_794_279_600,
        "author": {"id": SOPHIA_USER, "name": "Sophia"},
    }]))
    .await;

    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("initial");
    run(
        &fx,
        "UPDATE youtube_schedule_items SET title = repeat('あ', 180) WHERE video_id = 'vRadenRoom1'",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("stays within 4000 chars");
    let bodies = fx
        .texts("SELECT body FROM schedule_poster_posts WHERE post_id = 502")
        .await;
    assert!(
        bodies[0].chars().count() <= 4000,
        "len={}",
        bodies[0].chars().count()
    );
    assert!(bodies[0].contains("わためコラボ"), "{bodies:?}");
}

#[tokio::test]
async fn multi_pov_on_planned_concrete_slot_clears_stale_place_ko() {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "UPDATE schedule_poster_rows SET day = '2026-11-13', source_text = 'マリカ大会', title_ko = '마리카 대회', with_ko = '{와타메,토와}', place_ko = '와타메 채널' WHERE ordinal = 1",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vWatamePov1', '', 'マリカ大会 わため', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ,常闇トワ}'), \
         ('g2', 'hololive_official', 'o2', 'vTowaPov002', '', 'マリカ大会 トワ', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ,角巻わため}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vWatamePov1', 'UCqm3BQLlJfvkTsX_hvm0UmA', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed'), \
         ('vTowaPov002', 'UC1uv2Oq6kNxgATlCiez59hw', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("multi pov clears place");
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 0);
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["content_changed|마리카 대회|와타메,토와|"]
    );
}

#[tokio::test]
async fn single_host_switch_updates_auto_derived_place_ko_and_large_cast_syncs_silently() {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vWatamePov1', '', 'コラボ配信', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vWatamePov1', 'UCqm3BQLlJfvkTsX_hvm0UmA', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("initial");
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["added|라덴의 방|와타메|와타메 채널"]
    );

    run(
        &fx,
        "INSERT INTO youtube_live_reconciliation_heads (video_id, status, end_reason) VALUES \
         ('vWatamePov1', 'ENDED', 'CANCELLED_BEFORE_LIVE')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g2', 'hololive_official', 'o2', 'vTowaPov002', '', 'コラボ配信', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T01:00:00Z', '{宙科そぴあ}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vTowaPov002', 'UC1uv2Oq6kNxgATlCiez59hw', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("host switched");
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["added|라덴의 방|토와|토와 채널"]
    );
    assert_eq!(fx.texts(CHANGED_NOTICES).await, ["1"]);
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);

    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "UPDATE schedule_poster_rows SET day = '2026-11-13', source_text = 'らでんの部屋', title_ko = '라덴의 방', with_ko = '{라덴,GuestA,GuestB,GuestC,GuestD,GuestE,GuestF,GuestG,그 외 참가자}' WHERE ordinal = 1",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vBigSame001', '', 'らでんの部屋', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ,GuestA,GuestB,GuestC,GuestD,GuestE,GuestF,GuestG,GuestH,GuestI}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vBigSame001', 'UCdXAk5MpyLD8594lm_OvtGQ', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    let mut state = ChangesLoop::default();
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("big same");
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, scheduled_start_time, lifecycle_origin) VALUES \
         ('vSophiaSolo', 'UCROQtXcp2loQEmvpe5rhJzQ', 'UPCOMING', 'そぴあ枠', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("big cast silent sync");
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 0);
    assert_eq!(
        fx.texts("SELECT status FROM schedule_poster_posts").await,
        ["matched"]
    );
}
