use super::super::ChangesLoop;
use super::official::{pipeline, run};
use crate::collab::{cap_korean_cast, is_placeholder_title};
use crate::tests::pipeline::SOPHIA_USER;

const POSTS: &str = "SELECT channel_id || '|' || status || '|' || body FROM schedule_poster_posts ORDER BY posted_at, post_id";
const CHANGE_FIELDS: &str = "SELECT kind || '|' || title_ko || '|' || array_to_string(with_ko, ',') || '|' || place_ko FROM schedule_poster_changes ORDER BY post_id";
const CHANGED_NOTICES: &str =
    "SELECT count(*)::text FROM schedule_poster_notices WHERE kind = 'changed'";

#[tokio::test]
async fn concrete_title_on_placeholder_source_is_not_overwritten_and_tags_are_preserved() {
    assert!(!is_placeholder_title("마리오카트 대회", "コラボ"));
    assert!(is_placeholder_title("합방", "コラボ"));
    assert!(is_placeholder_title("", "コラボ"));

    let fx = pipeline().await;
    super::official::install_sources(&fx).await;
    run(
        &fx,
        "UPDATE schedule_poster_rows SET day = '2026-11-13', source_text = 'コラボ', title_ko = '마리오카트 대회', tags_ko = '{멤버십 한정}', note_ko = '늦참' WHERE ordinal = 1",
    )
    .await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("concrete falls back");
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
        "UPDATE schedule_poster_rows SET day = '2026-11-13', source_text = 'コラボ', title_ko = '합방', tags_ko = '{멤버십 한정}', note_ko = '늦참' WHERE ordinal = 1",
    )
    .await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("placeholder fills");
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);
    assert_eq!(
        fx.texts(
            "SELECT kind || '|' || title_ko || '|' || array_to_string(tags_ko, ',') || '|' || note_ko FROM schedule_poster_changes"
        )
        .await,
        ["content_changed|라덴의 방|멤버십 한정|늦참"]
    );
}

#[tokio::test]
async fn cutover_multi_anchor_preserves_slot_owner_over_smaller_id_not_relevant() {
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
    run(
        &fx,
        "INSERT INTO schedule_poster_posts (post_id, channel_id, posted_at, body, status, schedule_info, kind, matched_poster_id, matched_rows_at) \
         SELECT 10, 'UCROQtXcp2loQEmvpe5rhJzQ', '2026-11-11T00:00:00Z'::timestamptz, \
         E'Post by the hololive official schedule about a stream this streamer joins: https://www.youtube.com/watch?v=vTowaPov002\\n\\nOfficial schedule entry (this streamer is a guest):\\nStart: 2026-11-13 21:00 JST\\nTitle: トワコラボ\\nChannel: 常闇トワ\\nWith: 常闇トワ, 角巻わため', \
         'not_relevant', 0.4, 'announce', NULL::bigint, NULL::timestamptz \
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
        .expect("cutover");
    assert_eq!(
        fx.texts(
            "SELECT post_id || '|' || status || '|' || collab_withdrawn::text FROM schedule_poster_posts ORDER BY post_id"
        )
        .await,
        ["10|not_relevant|true", "999|matched|false"]
    );
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["added|와타메 합방|토와,와타메|"]
    );
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 0);
}

#[tokio::test]
async fn pre_cutover_not_relevant_official_guest_recovers_without_decision() {
    let fx = pipeline().await;
    super::official::install_sources(&fx).await;
    run(
        &fx,
        "INSERT INTO schedule_poster_posts (post_id, channel_id, posted_at, body, status, schedule_info, kind) VALUES \
         (555, 'UCROQtXcp2loQEmvpe5rhJzQ', '2026-11-11T00:00:00Z', \
         E'Post by the hololive official schedule about a stream this streamer joins: https://www.youtube.com/watch?v=vRadenRoom1\\n\\nOfficial schedule entry (this streamer is a guest):\\nStart: 2026-11-13 21:00 JST\\nTitle: らでんの部屋\\nChannel: 儒烏風亭らでん\\nWith: 儒烏風亭らでん', \
         'not_relevant', 0.4, 'announce')",
    )
    .await;

    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("recover");
    assert_eq!(
        fx.texts("SELECT post_id || '|' || status FROM schedule_poster_posts")
            .await,
        ["555|matched"]
    );
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 0);
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["added|라덴의 방|라덴|라덴 채널"]
    );
}

#[tokio::test]
async fn offset_sibling_pov_within_five_minutes_syncs_in_place_without_resetting_start() {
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
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g2', 'hololive_official', 'o2', 'vTowaPov002', '', 'トワコラボ', '2026-11-13T11:55:00Z', false, NULL, '2026-11-11T01:00:00Z', '{宙科そぴあ,角巻わため}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vTowaPov002', 'UC1uv2Oq6kNxgATlCiez59hw', 'UPCOMING', '2026-11-13T11:55:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.shared.detect_changes(&mut state).await.expect("offset");
    let posts = fx.texts(POSTS).await;
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert!(
        posts[0].contains("Start: 2026-11-13 21:00 JST"),
        "{posts:?}"
    );
    assert_eq!(
        fx.texts(CHANGE_FIELDS).await,
        ["added|라덴의 방|토와,와타메|"]
    );
    assert_eq!(fx.texts(CHANGED_NOTICES).await, ["1"]);
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 1);
}

#[tokio::test]
async fn short_reschedule_within_twenty_minutes_creates_a_new_post() {
    let fx = pipeline().await;
    super::official::install_sources(&fx).await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("initial");
    run(
        &fx,
        "UPDATE youtube_live_sessions SET scheduled_start_time = '2026-11-13T12:15:00Z' WHERE video_id = 'vRadenRoom1'",
    )
    .await;
    fx.shared.detect_changes(&mut state).await.expect("moved");
    assert_eq!(fx.texts(POSTS).await.len(), 2);
    assert_eq!(fx.texts(CHANGED_NOTICES).await, ["2"]);
}

#[tokio::test]
async fn tentative_slot_is_promoted_to_confirmed_by_official_guest_fast_path() {
    let fx = pipeline().await;
    super::official::install_sources(&fx).await;
    run(
        &fx,
        "UPDATE schedule_poster_rows SET day = '2026-11-13', status = 'tentative', source_text = 'らでんの部屋', title_ko = '라덴의 방', with_ko = '{라덴}' WHERE ordinal = 1",
    )
    .await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("confirm");
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 0);
    assert_eq!(
        fx.texts("SELECT kind || '|' || status FROM schedule_poster_changes")
            .await,
        ["confirmed|planned"]
    );
    assert_eq!(fx.texts(CHANGED_NOTICES).await, ["1"]);
}

#[tokio::test]
async fn midnight_straddling_placeholder_triggers_change_match_fallback() {
    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "UPDATE schedule_poster_rows SET day = '2026-11-12', start_time = '23:30', source_text = 'コラボ', title_ko = '합방' WHERE ordinal = 1",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vMidnight01', '', 'らでんの部屋', '2026-11-12T15:30:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vMidnight01', 'UCdXAk5MpyLD8594lm_OvtGQ', 'UPCOMING', '2026-11-12T15:30:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("midnight fallback");
    assert!(
        fx.server
            .requests(":streamGenerateContent")
            .iter()
            .any(|seen| seen.text().contains("Current schedule rows:"))
    );
}

#[tokio::test]
async fn unconfirmed_target_own_waiting_room_and_active_x_own_suppress_guest_pov() {
    let fx = pipeline().await;
    super::official::install_sources(&fx).await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, scheduled_start_time, lifecycle_origin) VALUES \
         ('vSophiaSolo', 'UCROQtXcp2loQEmvpe5rhJzQ', 'UPCOMING', 'そぴあ枠', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("suppressed by unconfirmed own stream");
    assert_eq!(fx.texts(POSTS).await, [] as [String; 0]);

    let fx = pipeline().await;
    super::official::install_sources(&fx).await;
    fx.timeline(&serde_json::json!([{
        "id": "402",
        "text": "明日のコラボ楽しみ https://youtu.be/vRadenRoom1",
        "created_timestamp": 1_794_279_600,
        "author": {"id": SOPHIA_USER, "name": "Sophia"},
    }]))
    .await;
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("suppressed by x_own");
    assert_eq!(
        fx.texts("SELECT post_id::text FROM schedule_poster_posts")
            .await,
        ["402"]
    );
}

#[tokio::test]
async fn with_ko_cap_and_large_cast_emit_no_t3_warning() {
    let mut names: Vec<String> = (1..=45).map(|i| format!("게스트{i}")).collect();
    cap_korean_cast(&mut names);
    assert_eq!(names.len(), 40);
    assert_eq!(names.last().map(String::as_str), Some("그 외 참가자"));

    let fx = pipeline().await;
    fx.publish_rows().await;
    run(
        &fx,
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'o1', 'vBigCast001', '', 'らでんの部屋', '2026-11-13T12:00:00Z', false, NULL, '2026-11-11T00:00:00Z', '{宙科そぴあ,GuestA,GuestB,GuestC,GuestD,GuestE,GuestF,GuestG,GuestH,GuestI,GuestJ}')",
    )
    .await;
    run(
        &fx,
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, lifecycle_origin) VALUES \
         ('vBigCast001', 'UCdXAk5MpyLD8594lm_OvtGQ', 'UPCOMING', '2026-11-13T12:00:00Z', 'observed')",
    )
    .await;
    hololive_dbtest::confirm_collabs(&fx.db).await;

    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("large cast");
    assert_eq!(
        fx.texts("SELECT array_to_string(warnings, ',') FROM schedule_poster_changes")
            .await,
        [""]
    );
    assert!(
        fx.texts("SELECT array_to_string(with_ko, ',') FROM schedule_poster_changes")
            .await[0]
            .ends_with("그 외 참가자")
    );
}
