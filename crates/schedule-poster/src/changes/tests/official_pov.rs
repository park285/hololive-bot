use hololive_api_shared::scheduleposter::{Korean, SlotEdit, SlotKey};

use super::super::ChangesLoop;
use super::official::{pipeline, run};
use crate::tests::pipeline::SOPHIA_USER;

const POSTS: &str = "SELECT channel_id || '|' || status || '|' || body FROM schedule_poster_posts ORDER BY posted_at, post_id";
const CHANGE_FIELDS: &str = "SELECT kind || '|' || title_ko || '|' || array_to_string(with_ko, ',') || '|' || place_ko FROM schedule_poster_changes ORDER BY post_id";
const CHANGED_NOTICES: &str =
    "SELECT count(*)::text FROM schedule_poster_notices WHERE kind = 'changed'";

#[tokio::test]
async fn multi_pov_sequential_arrival_syncs_anchor_silently_and_ignores_metadata_churn() {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'holodex', 'h1', 'vWatamePov1', 'UCqm3BQLlJfvkTsX_hvm0UmA', 'コラボ配信! わため', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{UCROQtXcp2loQEmvpe5rhJzQ,UC1uv2Oq6kNxgATlCiez59hw}')",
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
    fx.shared.detect_changes(&mut state).await.expect("first");
    assert_eq!(fx.texts(POSTS).await.len(), 1);
    assert_eq!(fx.texts(CHANGED_NOTICES).await, ["1"]);
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 0);
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["added|라덴의 방|와타메,토와|와타메 채널"]
    );

    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g2', 'holodex', 'h2', 'vTowaPov002', 'UC1uv2Oq6kNxgATlCiez59hw', 'コラボ配信! トワ', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T01:00:00Z', '{UCROQtXcp2loQEmvpe5rhJzQ,UCqm3BQLlJfvkTsX_hvm0UmA,UCUKD-uaobj9jiqB-VXt71mA}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vTowaPov002', 'UC1uv2Oq6kNxgATlCiez59hw', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.shared.detect_changes(&mut state).await.expect("second");
    let posts = fx.texts(POSTS).await;
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert!(!posts[0].contains("Channel:"), "{posts:?}");
    assert_eq!(fx.texts(CHANGED_NOTICES).await, ["1"]);
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["added|라덴의 방|토와,보탄,와타메|"]
    );

    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vWatamePov1', '', 'コラボ配信！　わため', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T02:00:00Z', '{常闇トワ,宙科そぴあ}')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.shared.detect_changes(&mut state).await.expect("churn");
    assert_eq!(fx.texts(POSTS).await.len(), 1);
    assert_eq!(fx.texts(CHANGED_NOTICES).await, ["1"]);
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);
}

#[tokio::test]
async fn pov_keyword_in_first_title_starts_without_place_ko() {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vRadenPov01', '', '【マリカ】らでん視点', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vRadenPov01', 'UCdXAk5MpyLD8594lm_OvtGQ', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("cycle");
    let posts = fx.texts(POSTS).await;
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert!(!posts[0].contains("Channel:"), "{posts:?}");
    assert_eq!(fx.texts(CHANGE_FIELDS).await, ["added|라덴의 방|라덴|"]);
}

#[tokio::test]
async fn target_own_host_suppresses_guest_pov_and_clears_existing_anchor_place_silently() {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vSophiaOwn1', '', 'そぴあの部屋', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{儒烏風亭らでん}'), \
         ('g2', 'hololive_official', 'o2', 'vRadenRoom1', '', 'らでんの部屋', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vSophiaOwn1', 'UCROQtXcp2loQEmvpe5rhJzQ', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed'), \
         ('vRadenRoom1', 'UCdXAk5MpyLD8594lm_OvtGQ', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("suppressed");
    assert_eq!(fx.texts(POSTS).await, [] as [String; 0]);

    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g2', 'hololive_official', 'o2', 'vRadenRoom1', '', 'らでんの部屋', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vRadenRoom1', 'UCdXAk5MpyLD8594lm_OvtGQ', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("first");
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["added|라덴의 방|라덴|라덴 채널"]
    );

    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vSophiaOwn1', '', 'そぴあの部屋', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T01:00:00Z', '{儒烏風亭らでん}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vSophiaOwn1', 'UCROQtXcp2loQEmvpe5rhJzQ', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("own host arrived");
    assert_eq!(
        fx.texts("SELECT status || '|' || collab_withdrawn::text FROM schedule_poster_posts")
            .await,
        ["matched|false"]
    );
    assert_eq!(fx.texts(CHANGE_FIELDS).await, ["added|라덴의 방|라덴|"]);
    assert_eq!(fx.texts(CHANGED_NOTICES).await, ["1"]);
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);
}

#[tokio::test]
async fn distinct_collabs_thirty_minutes_apart_are_not_merged() {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vCollab1800', '', 'アソビ大全', '2026-11-13T09:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ,さくらみこ,獅白ぼたん}'), \
         ('g2', 'hololive_official', 'o2', 'vCollab1830', '', '歌枠コラボ', '2026-11-13T09:30:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ,儒烏風亭らでん,獅白ぼたん}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vCollab1800', 'UCdXAk5MpyLD8594lm_OvtGQ', 'UPCOMING', '2026-11-13T09:00:00Z', 'observed'), \
         ('vCollab1830', 'UC-hM6YJuNYVAmUWxeIr9FeA', 'UPCOMING', '2026-11-13T09:30:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("cycle");
    let posts = fx.texts(POSTS).await;
    assert_eq!(posts.len(), 2, "{posts:?}");
}

#[tokio::test]
async fn revoked_anchor_blocks_sibling_pov() {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vWatamePov1', '', 'わためコラボ', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}')",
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
    fx.shared.detect_changes(&mut state).await.expect("first");
    let post_id: i64 = fx
        .texts("SELECT post_id::text FROM schedule_poster_posts")
        .await[0]
        .parse()
        .expect("post id");
    fx.shared
        .store
        .revoke_post(7, post_id)
        .await
        .expect("revoke");

    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g2', 'hololive_official', 'o2', 'vTowaPov002', '', 'トワコラボ', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T01:00:00Z', '{宙科そぴあ,角巻わため}')",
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
        .expect("revoked blocks sibling");
    assert_eq!(
        fx.texts("SELECT status FROM schedule_poster_posts").await,
        ["revoked"]
    );
}

#[tokio::test]
async fn edited_anchor_preserves_korean_fields_on_sibling_pov() {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vWatamePov1', '', 'わためコラボ', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}')",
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
    fx.shared.detect_changes(&mut state).await.expect("first");
    let post_id: i64 = fx
        .texts("SELECT post_id::text FROM schedule_poster_posts")
        .await[0]
        .parse()
        .expect("post id");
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
    let edit = SlotEdit {
        key: SlotKey::Added { post_id, item: 1 },
        seen: schedule.updated_at().replace_nanosecond(0).expect("seen"),
        korean: Korean {
            title_ko: "직접 수정".to_owned(),
            with_ko: vec!["수동".to_owned()],
            place_ko: "수동 채널".to_owned(),
            tags_ko: Vec::new(),
            note_ko: String::new(),
        },
    };
    fx.shared.store.polish_slot(7, &edit).await.expect("polish");

    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g2', 'hololive_official', 'o2', 'vTowaPov002', '', 'トワコラボ', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T01:00:00Z', '{宙科そぴあ,角巻わため}')",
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
        .expect("edited preserved");
    assert_eq!(fx.texts(POSTS).await.len(), 1);
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["added|직접 수정|수동|수동 채널"]
    );
}

#[tokio::test]
async fn partial_pov_cancellation_keeps_cluster_anchor_alive() {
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
    fx.shared.detect_changes(&mut state).await.expect("initial");
    assert_eq!(fx.texts(POSTS).await.len(), 1);
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["added|라덴의 방|토와,와타메|"]
    );

    run(
        &fx,
        "INSERT INTO youtube_live_reconciliation_heads(video_id, status, end_reason) VALUES ('vTowaPov002', 'ENDED', 'CANCELLED_BEFORE_LIVE')",
    )
    .await;
    fx.shared
        .detect_changes(&mut state)
        .await
        .expect("partial cancel");
    assert_eq!(
        fx.texts("SELECT status || '|' || collab_withdrawn::text FROM schedule_poster_posts")
            .await,
        ["matched|false"]
    );
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["added|라덴의 방|와타메,토와|와타메 채널"]
    );
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);
}

#[tokio::test]
async fn x_own_with_official_ignores_nfkc_and_guest_order_churn_and_skips_freechat() {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'holodex', 'h1', 'vSophiaOwn1', 'UCROQtXcp2loQEmvpe5rhJzQ', 'そぴあの部屋!', '2026-11-14T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{UCUKD-uaobj9jiqB-VXt71mA,UCdXAk5MpyLD8594lm_OvtGQ}'), \
         ('g2', 'hololive_official', 'o2', 'vFreeChat01', '', '【フリーチャット】そぴあと雑談', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vSophiaOwn1', 'UCROQtXcp2loQEmvpe5rhJzQ', 'UPCOMING', '2026-11-14T12:00:00Z', 'observed'), \
         ('vFreeChat01', 'UCdXAk5MpyLD8594lm_OvtGQ', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.timeline(&serde_json::json!([{
        "id": "401",
        "text": "コラボします https://youtu.be/vSophiaOwn1",
        "created_timestamp": 1_794_279_600,
        "author": {"id": SOPHIA_USER, "name": "Sophia"},
    }]))
    .await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("first");
    assert_eq!(fx.texts(POSTS).await.len(), 1);
    let decisions = fx.server.requests("/v1beta/decisions").len();
    let matches = fx.server.requests(":streamGenerateContent").len();

    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vSophiaOwn1', '', 'そぴあの部屋！', '2026-11-14T12:00:00Z', false, NULL, '2026-11-11T01:00:00Z', '{儒烏風亭らでん,獅白ぼたん}')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.shared.detect_changes(&mut state).await.expect("churn");
    assert_eq!(
        fx.texts("SELECT status FROM schedule_poster_posts WHERE post_id = 401")
            .await,
        ["matched"]
    );
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), decisions);
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), matches);
}

#[tokio::test]
async fn ambiguous_untimed_same_day_row_falls_back_to_change_match() {
    let fx = pipeline().await;
    super::official::install_sources(&fx).await;
    run(
        &fx,
        "UPDATE schedule_poster_rows SET day = '2026-11-13', start_time = NULL, source_text = 'コラボ', title_ko = '합방' WHERE ordinal = 1",
    )
    .await;

    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("fallback");
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 0);
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 2);
    assert!(
        fx.server
            .requests(":streamGenerateContent")
            .iter()
            .any(|seen| seen.text().contains("Current schedule rows:"))
    );
}
