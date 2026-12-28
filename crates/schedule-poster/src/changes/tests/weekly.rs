use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use hololive_api_shared::scheduleposter::{
    Candidate, NoticeKind, Post, PostStatus, Row, RowStatus, Week,
};
use time::OffsetDateTime;

use super::super::ChangesLoop;
use crate::config::Target;
use crate::tests::harness::date;
use crate::tests::pipeline::{Pipeline, SOPHIA_CHANNEL, SOPHIA_USER, model_reply};
use crate::tests::server::{Reply, Seen};

const TSUZURI: &str = "UCy9mgxB8pn2C4aNK_MPthDQ";
const SOURCE: i64 = 2_132_455_871_078_904_222;
const RECIPIENT: i64 = 7;
const MONDAY: &str = "2026-12-14";
const SUNDAY: &str = "2026-12-20";

fn now() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_797_253_200).expect("Monday evening")
}

fn bunny() -> Row {
    Row {
        start: "21:00".to_owned(),
        title_ko: "슈퍼 버니맨".to_owned(),
        badges: vec!["コラボ".to_owned(), "ゲーム".to_owned()],
        with_ko: vec!["소피아".to_owned()],
        ..Row::new(
            date(SUNDAY),
            RowStatus::Planned,
            "スーパーバニーマン / @そぴあ",
        )
    }
}

fn talk() -> Row {
    Row {
        start: "19:00".to_owned(),
        title_ko: "과학 토크".to_owned(),
        ..Row::new(date(MONDAY), RowStatus::Planned, "科学トーク")
    }
}

async fn publish(fx: &Pipeline, id: i64, channel: &str, rows: &[Row]) {
    let store = &fx.shared.store;
    let poster = Candidate {
        id,
        channel_id: channel.to_owned(),
        x_user_id: id.to_string(),
        post_url: format!("https://x.com/i/status/{id}"),
        image_url: "https://pbs.twimg.com/media/schedule.jpg".to_owned(),
        text_excerpt: "今週の予定".to_owned(),
        posted_at: now()
            - time::Duration::minutes(match id {
                SOURCE => 19,
                8 => 5,
                _ => 120,
            }),
    };
    store
        .insert_candidates(&[poster], false)
        .await
        .expect("insert");
    let revision = store.get(id).await.expect("candidate").revision;
    let week = Week::new(date(MONDAY), date(SUNDAY)).expect("week");
    store.confirm(id, revision, week).await.expect("confirm");
    record(fx, id, rows).await;
}

async fn record(fx: &Pipeline, id: i64, rows: &[Row]) {
    let store = &fx.shared.store;
    let pending = store
        .pending_rows(date(MONDAY), 10)
        .await
        .expect("pending")
        .into_iter()
        .find(|item| item.id == id)
        .expect("confirmed");
    assert!(
        store
            .record_rows(&pending, rows, 0)
            .await
            .expect("record rows")
    );
}

async fn pair(source: &[Row], recipient: &[Row]) -> Pipeline {
    setup(source, recipient, |seen| {
        if seen.path().starts_with("/api.fxtwitter.com/") {
            Reply::json(200, r#"{"results":[],"cursor":{"bottom":""}}"#)
        } else {
            Reply::json(404, "")
        }
    })
    .await
}

async fn setup(
    source: &[Row],
    recipient: &[Row],
    handler: impl Fn(&Seen) -> Reply + Send + Sync + 'static,
) -> Pipeline {
    let mut fx = Pipeline::new(true, handler).await;
    fx.shared.clock = Arc::new(now);
    fx.shared.config.targets.push(Target {
        channel_id: TSUZURI.to_owned(),
        x_user_id: "123456789".to_owned(),
        ..Target::default()
    });
    publish(&fx, RECIPIENT, SOPHIA_CHANNEL, recipient).await;
    publish(&fx, SOURCE, TSUZURI, source).await;
    fx
}

async fn detect(fx: &Pipeline) {
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect("cycle");
}

#[tokio::test]
async fn sunday_collab_reaches_sopia_once_without_a_video_or_a_post_of_her_own() {
    let fx = pair(&[bunny()], &[talk()]).await;
    detect(&fx).await;
    detect(&fx).await;
    let store = &fx.shared.store;
    let schedule = store
        .published_rows(SOPHIA_CHANNEL, date(MONDAY))
        .await
        .expect("schedule")
        .expect("published");
    let slots = schedule.slots();
    assert_eq!(slots.len(), 2, "{slots:?}");
    let row = &slots[1].row;
    assert_eq!(row.day, date(SUNDAY));
    assert_eq!(row.start, "21:00");
    assert_eq!(row.title_ko, "슈퍼 버니맨");
    assert_eq!(row.with_ko, ["츠즈리"]);
    assert_eq!(row.place_ko, "");
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 0);
    let mut changed = Vec::new();
    while let Some(notice) = store
        .claim_notice(Duration::from_secs(60))
        .await
        .expect("notice")
    {
        if notice.kind == NoticeKind::Changed {
            changed.push((notice.poster_id, notice.post_url));
        }
    }
    assert_eq!(
        changed,
        [(RECIPIENT, Some(format!("https://x.com/i/status/{SOURCE}")))]
    );
    assert_eq!(store.poster_posts(SOURCE).await.expect("source"), []);
}

async fn recipient_slots(fx: &Pipeline) -> Vec<hololive_api_shared::scheduleposter::Slot> {
    fx.shared
        .store
        .poster_rows(RECIPIENT, date(MONDAY))
        .await
        .expect("admin view")
        .slots()
}

async fn replace_rows(fx: &Pipeline, id: i64, rows: &[Row]) {
    let store = &fx.shared.store;
    let poster = store.get(id).await.expect("poster");
    store
        .update_week(id, poster.revision, poster.week.expect("confirmed"))
        .await
        .expect("refresh");
    record(fx, id, rows).await;
}

async fn changed_count(fx: &Pipeline) -> String {
    fx.texts("SELECT count(*)::text FROM schedule_poster_notices WHERE kind = 'changed'")
        .await
        .remove(0)
}

#[tokio::test]
async fn sopias_tentative_sunday_becomes_a_confirmed_collab_in_the_original_slot() {
    let mut rows: Vec<_> = (0..6)
        .map(|day| Row {
            day: date(MONDAY) + time::Duration::days(day),
            ..talk()
        })
        .collect();
    rows.push(Row {
        title_ko: "내용 미정".to_owned(),
        note_ko: "알림 예정".to_owned(),
        ..Row::new(date(SUNDAY), RowStatus::Tentative, "未定")
    });
    let fx = pair(&[bunny()], &rows).await;
    detect(&fx).await;
    detect(&fx).await;
    let card = fx
        .shared
        .store
        .published_member_rows(&hololive_api_shared::scheduleposter::CardRequest {
            channel_id: SOPHIA_CHANNEL.to_owned(),
            on: date(MONDAY),
        })
        .await
        .expect("card")
        .expect("published");
    let slots = card.slots();
    assert_eq!(slots.len(), 7);
    let slot = &slots[6];
    assert_eq!(slot.added_post_id, 0);
    assert_eq!(slot.row.day, date(SUNDAY));
    assert_eq!(slot.row.status, RowStatus::Planned);
    assert_eq!(slot.row.start, "21:00");
    assert_eq!(slot.row.title_ko, "슈퍼 버니맨");
    assert_eq!(slot.row.with_ko, ["츠즈리"]);
    assert_eq!(slot.row.note_ko, "알림 예정");
    assert_eq!(slot.steps.len(), 1);
    assert_eq!(changed_count(&fx).await, "1");
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 0);
}

#[tokio::test]
async fn a_named_host_confirms_one_open_slot_and_keeps_its_own_note() {
    let source = Row {
        place_ko: "소피아 채널".to_owned(),
        with_ko: vec!["메라".to_owned()],
        source_text: "スーパーバニーマン / めら / そぴあch.".to_owned(),
        ..bunny()
    };
    let pending = Row {
        title_ko: "콜라보".to_owned(),
        note_ko: "기대해 주세요".to_owned(),
        ..Row::new(date(SUNDAY), RowStatus::Tentative, "コラボ")
    };
    let mut fx = pair(&[source], &[pending]).await;
    fx.shared.config.targets.reverse();
    detect(&fx).await;
    let slots = recipient_slots(&fx).await;
    assert_eq!(slots.len(), 1);
    let row = &slots[0].row;
    assert_eq!(row.status, RowStatus::Planned);
    assert_eq!(row.start, "21:00");
    assert_eq!(row.title_ko, "슈퍼 버니맨");
    assert_eq!(row.note_ko, "기대해 주세요");
    assert_eq!(row.place_ko, "");
    assert_eq!(row.with_ko, ["츠즈리", "메라"]);
    assert_eq!(changed_count(&fx).await, "1");
}

#[tokio::test]
async fn preserving_a_direct_listing_or_a_conflict_does_not_send_changes() {
    let own = Row {
        with_ko: vec!["츠즈리".to_owned()],
        source_text: "スーパーバニーマン / @つづり".to_owned(),
        ..bunny()
    };
    let fx = pair(&[bunny()], std::slice::from_ref(&own)).await;
    for row in [
        own.clone(),
        Row {
            title_ko: "잡담".to_owned(),
            with_ko: Vec::new(),
            source_text: "雑談".to_owned(),
            ..own.clone()
        },
        Row {
            status: RowStatus::Cancelled,
            ..own.clone()
        },
        Row {
            start: "22:00".to_owned(),
            ..own
        },
        Row {
            title_ko: "휴방".to_owned(),
            ..Row::new(date(SUNDAY), RowStatus::Off, "お休み")
        },
    ] {
        replace_rows(&fx, RECIPIENT, std::slice::from_ref(&row)).await;
        detect(&fx).await;
        let slots = recipient_slots(&fx).await;
        assert_eq!(slots.len(), 1);
        assert_eq!(slots[0].row.title_ko, row.title_ko);
        assert_eq!(slots[0].row.status, row.status);
        assert_eq!(slots[0].row.start, row.start);
        assert_eq!(slots[0].steps, []);
    }
    assert_eq!(changed_count(&fx).await, "0");
}

#[tokio::test]
async fn a_revoked_link_stays_revoked_and_restores_from_the_same_source() {
    let fx = pair(&[bunny()], &[talk()]).await;
    detect(&fx).await;
    let store = &fx.shared.store;
    let posts = store.poster_posts(RECIPIENT).await.expect("posts");
    assert_eq!(posts.len(), 1);
    let post = &posts[0];
    assert!(post.current && post.revocable);
    assert_eq!(
        hololive_api_shared::scheduleposter::post_url(post.id, &post.text_excerpt),
        format!("https://x.com/i/status/{SOURCE}")
    );
    store.revoke_post(RECIPIENT, post.id).await.expect("revoke");
    detect(&fx).await;
    assert_eq!(recipient_slots(&fx).await.len(), 1);
    store
        .restore_post(RECIPIENT, post.id)
        .await
        .expect("restore");
    detect(&fx).await;
    assert_eq!(recipient_slots(&fx).await.len(), 2);
    assert_eq!(changed_count(&fx).await, "1");
}

#[tokio::test]
async fn changed_or_rejected_source_retires_only_its_linked_slot() {
    let fx = pair(&[bunny()], &[talk()]).await;
    detect(&fx).await;
    replace_rows(
        &fx,
        SOURCE,
        &[Row {
            start: "22:00".to_owned(),
            ..bunny()
        }],
    )
    .await;
    detect(&fx).await;
    let slots = recipient_slots(&fx).await;
    assert_eq!(slots.len(), 2);
    assert_eq!(slots[1].row.start, "22:00");
    let store = &fx.shared.store;
    let poster = store.get(SOURCE).await.expect("poster");
    store.reject(SOURCE, poster.revision).await.expect("reject");
    detect(&fx).await;
    let slots = recipient_slots(&fx).await;
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].row.title_ko, "과학 토크");
}

#[tokio::test]
async fn uncertain_missing_or_past_evidence_does_not_reach_another_poster() {
    let rows = [
        Row {
            status: RowStatus::Tentative,
            ..bunny()
        },
        Row {
            status: RowStatus::Cancelled,
            ..bunny()
        },
        Row {
            start: String::new(),
            ..bunny()
        },
        Row {
            doubt_ko: "이름 미확인".to_owned(),
            ..bunny()
        },
        Row {
            with_ko: vec!["소피아일지도".to_owned()],
            ..bunny()
        },
        Row {
            day: date(MONDAY),
            ..bunny()
        },
        Row {
            day: date("2026-12-21"),
            ..bunny()
        },
        Row {
            with_ko: vec![],
            badges: vec![],
            source_text: "そぴあの絵".to_owned(),
            ..bunny()
        },
    ];
    let fx = pair(&rows, &[talk()]).await;
    detect(&fx).await;
    assert_eq!(recipient_slots(&fx).await.len(), 1);
    assert_eq!(
        fx.shared
            .store
            .poster_posts(RECIPIENT)
            .await
            .expect("posts"),
        []
    );
    assert_eq!(changed_count(&fx).await, "0");
}

#[tokio::test]
async fn the_printed_at_name_with_a_collab_badge_is_independent_of_the_translation() {
    let row = Row {
        with_ko: vec![],
        ..bunny()
    };
    let fx = pair(&[row], &[talk()]).await;
    detect(&fx).await;
    assert_eq!(recipient_slots(&fx).await[1].row.with_ko, ["츠즈리"]);
}

fn correction(seen: &Seen) -> Reply {
    if seen.path().contains(":streamGenerateContent") {
        let text = seen.text();
        return model_reply(if text.contains("added by post 2026-12-14") {
            r#"{"items":[{"row":2,"date":"2026-12-20","start":"22:00","status":"planned","text":"","evidence":"22時"}]}"#
        } else if text.contains("Current schedule rows:") {
            r#"{"items":[{"row":null,"date":"2026-12-20","start":"22:00","status":"planned","text":"スーパーバニーマン","evidence":"22時"}]}"#
        } else {
            r#"{"rows":[{"index":1,"title_ko":"슈퍼 버니맨","with_ko":["츠즈리"],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#
        });
    }
    super::official::routed(seen)
}

fn unjudged(id: i64, posted_at: OffsetDateTime, body: &str) -> Post {
    Post {
        id,
        posted_at,
        body: body.to_owned(),
        status: PostStatus::Unjudged,
        kind: None,
        matched: None,
        created_at: posted_at,
    }
}

async fn corrected_pair() -> (Pipeline, i64) {
    let mut fx = setup(&[bunny()], &[talk()], correction).await;
    detect(&fx).await;
    fx.shared.clock = Arc::new(|| now() + time::Duration::minutes(5));
    let post = unjudged(
        500,
        now() + time::Duration::minutes(1),
        "日曜日のスーパーバニーマンは22時からに変更します",
    );
    fx.shared
        .store
        .insert_posts(RECIPIENT, &[post])
        .await
        .expect("correction");
    detect(&fx).await;
    let slots = recipient_slots(&fx).await;
    assert_eq!(slots[1].row.start, "22:00");
    assert_eq!(slots[1].steps.len(), 2);
    (fx, slots[1].added_post_id)
}

async fn assert_independent_correction(fx: &Pipeline) {
    detect(fx).await;
    let after = recipient_slots(fx).await;
    assert_eq!(after.len(), 2);
    assert_eq!(after[1].added_post_id, 500);
    assert_eq!(after[1].row.start, "22:00");
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 1);
}

#[tokio::test]
async fn a_later_first_party_correction_survives_a_withdrawn_source() {
    let (fx, _) = Box::pin(corrected_pair()).await;
    let store = &fx.shared.store;
    let poster = store.get(SOURCE).await.expect("poster");
    store.reject(SOURCE, poster.revision).await.expect("reject");
    assert_independent_correction(&fx).await;
}

#[tokio::test]
async fn revoking_a_link_keeps_the_recipients_own_correction() {
    let (fx, post_id) = Box::pin(corrected_pair()).await;
    fx.shared
        .store
        .revoke_post(RECIPIENT, post_id)
        .await
        .expect("revoke");
    assert_independent_correction(&fx).await;
    assert_independent_correction(&fx).await;
}

#[tokio::test]
async fn a_failed_x_timeline_still_accepts_a_confirmed_poster() {
    let fx = setup(&[bunny()], &[talk()], |_| Reply::json(503, "")).await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    assert!(!state.incomplete.is_empty());
    assert_eq!(recipient_slots(&fx).await.len(), 2);
}

fn moved_talk(seen: &Seen) -> Reply {
    if seen.text().contains("Current schedule rows:") {
        return model_reply(
            r#"{"items":[{"row":1,"date":"2026-12-15","start":"20:00","status":"planned","text":"科学トーク","evidence":"20時"}]}"#,
        );
    }
    super::detect::routed(seen, (200, super::detect::RELEVANT))
}

#[tokio::test]
async fn a_recollected_change_keeps_the_confirmed_collab() {
    let calls = AtomicUsize::new(0);
    let tomorrow = Row {
        day: date("2026-12-15"),
        ..talk()
    };
    let fx = setup(&[bunny()], &[tomorrow], move |seen| {
        if seen.path().ends_with(&format!("id:{SOPHIA_USER}/statuses")) {
            if calls.fetch_add(1, Ordering::Relaxed) < 3 {
                return Reply::json(500, "");
            }
            let post = serde_json::json!({
                "id": "500", "text": "明日の科学トークは20時からに変更します",
                "created_timestamp": (now() - time::Duration::minutes(30)).unix_timestamp(),
                "author": {"id": SOPHIA_USER}
            });
            return Reply::json(200, serde_json::json!({"results": [post]}).to_string());
        }
        if seen.path().starts_with("/api.fxtwitter.com/") {
            return Reply::json(200, r#"{"results":[]}"#);
        }
        moved_talk(seen)
    })
    .await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("cycle");
    assert_eq!(recipient_slots(&fx).await.len(), 2);
    assert!(state.awaits_recollection());
    fx.shared
        .recollect_changes(&mut state)
        .await
        .expect("recollect");
    let slots = recipient_slots(&fx).await;
    assert_eq!(slots[0].row.start, "20:00");
    assert_eq!(slots.len(), 2, "{slots:?}");
}

fn text_post(id: &str, author: &str, minutes: i64, text: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id, "text": text, "author": {"id": author},
        "created_timestamp": (now() - time::Duration::minutes(minutes)).unix_timestamp()
    })
}

async fn collab_beside_a_held_post(cut_off: &'static str) {
    let interrupted = Arc::new(AtomicBool::new(false));
    let phase = Arc::clone(&interrupted);
    let tomorrow = Row {
        day: date("2026-12-15"),
        ..talk()
    };
    let fx = setup(&[bunny()], &[tomorrow], move |seen| {
        if !seen.path().starts_with("/api.fxtwitter.com/") {
            return moved_talk(seen);
        }
        let mut change = text_post(
            "500",
            SOPHIA_USER,
            30,
            "明日の科学トークは20時からに変更します",
        );
        change["media"] = serde_json::json!({
            "photos": [{"type": "photo", "url": "https://pbs.twimg.com/media/a.jpg"}]
        });
        let sophia = seen.path().contains(&format!("id:{SOPHIA_USER}/"));
        let page = if !phase.load(Ordering::Relaxed) {
            serde_json::json!({"results": []})
        } else if seen.uri.ends_with("cursor=older") {
            return Reply::json(503, "");
        } else if seen.path().ends_with("/statuses")
            && seen.path().contains(&format!("id:{cut_off}/"))
        {
            let held = text_post("501", cut_off, 10, "雑談");
            serde_json::json!({"results": [held], "cursor": {"bottom": "older"}})
        } else if sophia {
            serde_json::json!({"results": [change]})
        } else {
            serde_json::json!({"results": []})
        };
        Reply::json(200, page.to_string())
    })
    .await;
    let mut state = ChangesLoop::default();
    fx.shared.detect_changes(&mut state).await.expect("linked");
    interrupted.store(true, Ordering::Relaxed);
    fx.next_poll();
    fx.shared.detect_changes(&mut state).await.expect("cut off");
    assert_eq!(
        fx.texts("SELECT status FROM schedule_poster_posts WHERE post_id = 501")
            .await,
        ["unjudged"]
    );
    let slots = recipient_slots(&fx).await;
    assert_eq!(slots[0].row.start, "20:00");
    assert_eq!(slots.len(), 2, "{slots:?}");
}

#[tokio::test]
async fn a_held_recipient_post_keeps_the_confirmed_collab() {
    collab_beside_a_held_post(SOPHIA_USER).await;
}

#[tokio::test]
async fn a_held_source_post_keeps_the_confirmed_collab() {
    collab_beside_a_held_post("123456789").await;
}

#[tokio::test]
async fn a_reextracted_recipient_is_matched_again_without_a_second_notice() {
    let fx = pair(&[bunny()], &[talk()]).await;
    detect(&fx).await;
    replace_rows(&fx, RECIPIENT, &[talk()]).await;
    detect(&fx).await;
    assert_eq!(recipient_slots(&fx).await.len(), 2);
    assert_eq!(changed_count(&fx).await, "1");
}

#[tokio::test]
async fn refreshing_a_source_between_reads_does_not_withdraw_a_confirmed_collab() {
    let fx = pair(&[bunny()], &[talk()]).await;
    detect(&fx).await;
    let mut errors = Vec::new();
    let schedules = fx.shared.load_schedules(date(MONDAY), &mut errors).await;
    assert_eq!(errors.len(), 0);
    let previous = recipient_slots(&fx).await;
    assert_eq!(previous.len(), 2);
    replace_rows(&fx, SOURCE, &[bunny()]).await;
    let links = fx
        .shared
        .weekly_invitations(&schedules, |_| true)
        .await
        .expect("invitations");
    for (target, schedule) in &schedules {
        if let Some(posts) = links.get(&target.channel_id) {
            fx.shared
                .store
                .sync_weekly_posts(schedule, now(), posts)
                .await
                .expect("sync");
        }
    }
    assert_eq!(recipient_slots(&fx).await, previous);
    detect(&fx).await;
    assert_eq!(recipient_slots(&fx).await.len(), 2);
    assert_eq!(changed_count(&fx).await, "1");
}

#[tokio::test]
async fn a_pending_source_with_the_same_extraction_time_defers_the_recipient() {
    let fx = pair(&[bunny()], &[talk()]).await;
    let mut errors = Vec::new();
    let schedules = fx.shared.load_schedules(date(MONDAY), &mut errors).await;
    assert_eq!(errors.len(), 0);
    let (_, source) = schedules
        .iter()
        .find(|(_, schedule)| schedule.poster_id == SOURCE)
        .expect("source");
    fx.exec(
        "UPDATE schedule_posters SET rows_status = 'pending', rows_revision = rows_revision + 1
         WHERE rows_extracted_at = $1 AND channel_id = 'UCy9mgxB8pn2C4aNK_MPthDQ'",
        source.extracted_at,
    )
    .await;
    let links = fx
        .shared
        .weekly_invitations(&schedules, |_| true)
        .await
        .expect("invitations");
    assert!(!links.contains_key(SOPHIA_CHANNEL));
    record(&fx, SOURCE, &[bunny()]).await;
    detect(&fx).await;
    assert_eq!(recipient_slots(&fx).await.len(), 2);
}

#[tokio::test]
async fn missing_roster_data_never_withdraws_a_link() {
    let mut fx = pair(&[bunny()], &[talk()]).await;
    detect(&fx).await;
    (_, fx.shared.members) = tokio::sync::watch::channel(None);
    fx.shared
        .detect_changes(&mut ChangesLoop::default())
        .await
        .expect_err("unavailable roster");
    assert_eq!(recipient_slots(&fx).await.len(), 2);
}

#[tokio::test]
async fn simultaneous_mentions_fill_one_generic_collab_title_only_when_they_agree() {
    let open = Row {
        title_ko: "콜라보 방송".to_owned(),
        start: "21:00".to_owned(),
        ..Row::new(date(SUNDAY), RowStatus::Planned, "コラボ配信")
    };
    let other = Row {
        title_ko: "다른 게임".to_owned(),
        ..bunny()
    };
    let fx = pair(&[bunny(), other], &[open]).await;
    detect(&fx).await;
    assert_eq!(changed_count(&fx).await, "0");
    replace_rows(&fx, SOURCE, &[bunny(), bunny()]).await;
    detect(&fx).await;
    let slots = recipient_slots(&fx).await;
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].row.title_ko, "슈퍼 버니맨");
    assert_eq!(slots[0].row.with_ko, ["츠즈리"]);
    assert_eq!(changed_count(&fx).await, "1");
}

#[tokio::test]
async fn a_late_night_slot_uses_the_actual_day_and_stays_inside_the_week() {
    let saturday = Row {
        day: date("2026-12-19"),
        start: "25:00".to_owned(),
        ..bunny()
    };
    let sunday = Row {
        start: "25:00".to_owned(),
        ..bunny()
    };
    let fx = pair(&[saturday, sunday], &[talk()]).await;
    detect(&fx).await;
    let slots = recipient_slots(&fx).await;
    assert_eq!(slots.len(), 2);
    assert_eq!(slots[1].row.day, date(SUNDAY));
    assert_eq!(slots[1].row.start, "01:00");
    assert_eq!(
        fx.shared
            .store
            .poster_posts(RECIPIENT)
            .await
            .expect("posts")
            .len(),
        1
    );
}

#[test]
fn only_supported_poster_sources_produce_a_change_link() {
    use hololive_api_shared::scheduleposter::{
        WEEKLY_POST_HEAD, WEEKLY_POST_MIN, post_url, weekly_source_url,
    };

    for url in [
        "https://x.com/i/status/2132455871078904222",
        "https://www.youtube.com/watch?v=VCUUUBdtlG4",
    ] {
        let body = format!("{WEEKLY_POST_HEAD}{url}\n일정표");
        assert_eq!(post_url(WEEKLY_POST_MIN, &body), url);
        assert_eq!(post_url(42, &body), "https://x.com/i/status/42");
    }
    for url in [
        "https://x.com/i/status/0",
        "https://x.com/i/status/0123",
        "https://x.com/i/status/42?extra",
        "https://www.youtube.com/watch?v=short",
        "https://www.youtube.com/post/UgkxSchedule",
        "소피아 방송 2:20:10",
    ] {
        assert!(!weekly_source_url(url), "{url}");
    }
}

#[tokio::test]
async fn an_older_source_can_fill_a_newly_published_week_without_a_new_x_post() {
    let mut fx = pair(&[bunny()], &[talk()]).await;
    fx.shared.config.targets[0].x_user_id.clear();
    fx.shared.config.targets[0].youtube_community = true;
    let store = &fx.shared.store;
    let poster = store.get(RECIPIENT).await.expect("recipient");
    store
        .reject(RECIPIENT, poster.revision)
        .await
        .expect("take down");
    detect(&fx).await;
    assert_eq!(changed_count(&fx).await, "0");
    publish(&fx, 8, SOPHIA_CHANNEL, &[talk()]).await;
    detect(&fx).await;
    let schedule = store
        .published_rows(SOPHIA_CHANNEL, date(MONDAY))
        .await
        .expect("recipient")
        .expect("now published");
    assert_eq!(schedule.poster_id, 8);
    assert_eq!(schedule.slots()[1].row.with_ko, ["츠즈리"]);
}

#[tokio::test]
async fn a_note_about_an_unconfirmed_guest_prevents_a_raw_mention_from_filling_the_slot() {
    let rows = [
        "スーパーバニーマン / @そぴあ 参加未定",
        "スーパーバニーマン 参加未定 / @そぴあ",
    ]
    .map(|text| Row {
        with_ko: vec![],
        source_text: text.to_owned(),
        note_ko: "소피아 참여 미정".to_owned(),
        ..bunny()
    });
    let fx = pair(&rows, &[talk()]).await;
    detect(&fx).await;
    assert_eq!(recipient_slots(&fx).await.len(), 1);
    assert_eq!(changed_count(&fx).await, "0");
}

#[tokio::test]
async fn existing_program_at_another_time_beats_an_open_slot_in_either_order() {
    let open = Row {
        title_ko: "콜라보 방송".to_owned(),
        start: "21:00".to_owned(),
        ..Row::new(date(SUNDAY), RowStatus::Planned, "コラボ配信")
    };
    let own = Row {
        start: "22:00".to_owned(),
        with_ko: vec!["츠즈리".to_owned()],
        source_text: "スーパーバニーマン / @つづり".to_owned(),
        ..bunny()
    };
    for rows in [[open.clone(), own.clone()], [own, open]] {
        let fx = pair(&[bunny()], &rows).await;
        detect(&fx).await;
        let mut slots = recipient_slots(&fx)
            .await
            .into_iter()
            .map(|s| (s.row.start, s.row.title_ko))
            .collect::<Vec<_>>();
        slots.sort();
        assert_eq!(
            slots,
            [
                ("21:00".to_owned(), "콜라보 방송".to_owned()),
                ("22:00".to_owned(), "슈퍼 버니맨".to_owned()),
            ]
        );
        assert_eq!(changed_count(&fx).await, "0");
    }
}

fn cancel_on_source(seen: &Seen) -> Reply {
    if seen.path().contains(":streamGenerateContent") {
        return model_reply(
            r#"{"items":[{"row":1,"date":"2026-12-20","start":"21:00","status":"cancelled","text":"","evidence":"中止"}]}"#,
        );
    }
    super::official::routed(seen)
}

async fn cancel_bunny(fx: &Pipeline) {
    let post = unjudged(
        505,
        now() - time::Duration::minutes(10),
        "日曜日のスーパーバニーマンは中止します",
    );
    fx.shared
        .store
        .insert_posts(SOURCE, &[post])
        .await
        .expect("cancel");
}

#[tokio::test]
async fn a_same_cycle_cancellation_prevents_a_link_in_either_target_order() {
    for reverse in [false, true] {
        let mut fx = setup(&[bunny()], &[talk()], cancel_on_source).await;
        if reverse {
            fx.shared.config.targets.reverse();
        }
        cancel_bunny(&fx).await;
        detect(&fx).await;
        let source = fx
            .shared
            .store
            .poster_rows(SOURCE, date(MONDAY))
            .await
            .expect("source");
        assert_eq!(source.slots()[0].row.status, RowStatus::Cancelled);
        assert_eq!(recipient_slots(&fx).await.len(), 1);
        assert_eq!(
            fx.texts(
                "SELECT status FROM schedule_poster_notices WHERE kind='changed' AND poster_id=7"
            )
            .await,
            Vec::<String>::new()
        );
    }
}

#[tokio::test]
async fn replacing_a_poster_with_the_same_collab_does_not_notify_twice() {
    let fx = pair(&[bunny()], &[talk()]).await;
    detect(&fx).await;
    let store = &fx.shared.store;
    while let Some(notice) = store
        .claim_notice(Duration::from_secs(60))
        .await
        .expect("claim")
    {
        store
            .settle_notice(
                &notice,
                hololive_api_shared::scheduleposter::Settlement::sent(1, false),
            )
            .await
            .expect("settle");
    }
    let original = recipient_slots(&fx).await;
    let poster = store.get(SOURCE).await.expect("poster");
    store.reject(SOURCE, poster.revision).await.expect("reject");
    publish(&fx, 8, TSUZURI, &[bunny()]).await;
    detect(&fx).await;
    let after = recipient_slots(&fx).await;
    assert_eq!(original[1].row, after[1].row);
    assert_eq!(original[1].steps, after[1].steps);
    assert_eq!(original[1].added_post_id, after[1].added_post_id);
    let posts = store.poster_posts(RECIPIENT).await.expect("posts");
    assert_eq!(posts.len(), 1);
    assert_eq!(
        hololive_api_shared::scheduleposter::post_url(posts[0].id, &posts[0].text_excerpt),
        "https://x.com/i/status/8"
    );
    assert_eq!(changed_count(&fx).await, "1");
}

#[tokio::test]
async fn late_arriving_link_is_still_required_to_be_in_the_future() {
    let mut fx = pair(&[bunny()], &[talk()]).await;
    let store = &fx.shared.store;
    let mut errors = vec![];
    let schedules = fx.shared.load_schedules(date(MONDAY), &mut errors).await;
    let links = fx
        .shared
        .weekly_invitations(&schedules, |_| true)
        .await
        .expect("invitations");
    let schedule = store
        .published_rows(SOPHIA_CHANNEL, date(MONDAY))
        .await
        .expect("load")
        .expect("schedule");
    let invitations = links.get(SOPHIA_CHANNEL).expect("invited");
    let start = invitations[0].starts_at;
    store
        .sync_weekly_posts(&schedule, start - time::Duration::minutes(1), invitations)
        .await
        .expect("stage");
    fx.shared.clock = Arc::new(move || start + time::Duration::minutes(30));
    detect(&fx).await;
    let rows = recipient_slots(&fx).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(changed_count(&fx).await, "0");
    assert_eq!(
        store.pending_posts(&schedule, 1).await.expect("pending"),
        []
    );
}

#[tokio::test]
async fn an_earlier_end_of_the_source_week_preserves_a_past_broadcast() {
    let mut fx = pair(
        &[Row {
            day: date("2026-12-15"),
            ..bunny()
        }],
        &[talk()],
    )
    .await;
    let store = &fx.shared.store;
    let poster = store.get(SOURCE).await.expect("poster");
    let week = Week::new(date(MONDAY), date("2026-12-15")).expect("week");
    store
        .update_week(SOURCE, poster.revision, week)
        .await
        .expect("update");
    record(
        &fx,
        SOURCE,
        &[Row {
            day: date("2026-12-15"),
            ..bunny()
        }],
    )
    .await;
    detect(&fx).await;
    assert_eq!(recipient_slots(&fx).await.len(), 2);
    fx.shared.clock = Arc::new(|| now() + time::Duration::days(2));
    detect(&fx).await;
    let after = recipient_slots(&fx).await;
    assert_eq!(after.len(), 2);
    assert_eq!(after[1].row.title_ko, "슈퍼 버니맨");
    assert_eq!(changed_count(&fx).await, "1");
}

#[tokio::test]
async fn a_change_notice_claimed_after_the_broadcast_starts_is_no_longer_eligible() {
    let fx = pair(&[bunny()], &[talk()]).await;
    detect(&fx).await;
    let store = &fx.shared.store;
    let mut notice = loop {
        let next = store
            .claim_notice(Duration::from_secs(60))
            .await
            .expect("claim")
            .expect("notice");
        if next.kind == NoticeKind::Changed {
            break next;
        }
    };
    let request = hololive_api_shared::scheduleposter::CardRequest {
        channel_id: SOPHIA_CHANNEL.to_owned(),
        on: date(SUNDAY),
    };
    let start = bunny().jst_start().expect("scheduled");
    notice.claimed_at = start - time::Duration::seconds(1);
    let early = store
        .notice_card(&notice, &request)
        .await
        .expect("card")
        .expect("early");
    assert_eq!(early.changed_posts, [notice.post_id.expect("linked")]);
    notice.claimed_at = start;
    let late = store
        .notice_card(&notice, &request)
        .await
        .expect("card")
        .expect("late");
    assert_eq!(late.schedule.slots(), early.schedule.slots());
    assert_eq!(late.changed_posts, Vec::<i64>::new());
}

fn background_posts(seen: &Seen) -> Reply {
    if seen.path() == "/v1beta/decisions" && !seen.text().contains("中止") {
        return Reply::json(
            200,
            r#"{"answers":{"schedule_info":{"noul":0.1},"kind":{"choice":"other"}}}"#,
        );
    }
    cancel_on_source(seen)
}

async fn queue_background_posts(fx: &Pipeline, poster: i64, count: i64) {
    let posts: Vec<_> = (1..=count)
        .map(|id| unjudged(id, now() - time::Duration::minutes(15), "おはよう"))
        .collect();
    assert_eq!(
        fx.shared
            .store
            .insert_posts(poster, &posts)
            .await
            .expect("posts"),
        count
    );
}

#[tokio::test]
async fn regular_posts_and_weekly_links_share_one_budget_per_recipient() {
    let earlier = Row {
        day: date("2026-12-18"),
        ..bunny()
    };
    let fx = setup(&[earlier, bunny()], &[talk()], background_posts).await;
    queue_background_posts(&fx, RECIPIENT, 19).await;
    detect(&fx).await;
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 19);
    assert_eq!(recipient_slots(&fx).await.len(), 2);
    assert_eq!(changed_count(&fx).await, "1");
    detect(&fx).await;
    assert_eq!(recipient_slots(&fx).await.len(), 3);
    assert_eq!(changed_count(&fx).await, "2");
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 19);
}

#[tokio::test]
async fn a_full_batch_with_no_more_posts_can_supply_a_link_to_another_recipient() {
    let fx = setup(&[bunny()], &[talk()], background_posts).await;
    queue_background_posts(&fx, SOURCE, 20).await;
    detect(&fx).await;
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 20);
    assert_eq!(recipient_slots(&fx).await.len(), 2);
    assert_eq!(changed_count(&fx).await, "1");
}

#[tokio::test]
async fn a_cancellation_behind_a_full_batch_is_resolved_before_cross_posting() {
    let fx = setup(&[bunny()], &[talk()], background_posts).await;
    queue_background_posts(&fx, SOURCE, 20).await;
    cancel_bunny(&fx).await;
    detect(&fx).await;
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 20);
    assert_eq!(recipient_slots(&fx).await.len(), 1);
    detect(&fx).await;
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 21);
    assert_eq!(recipient_slots(&fx).await.len(), 1);
    assert_eq!(
        fx.shared
            .store
            .poster_rows(SOURCE, date(MONDAY))
            .await
            .expect("source")
            .slots()[0]
            .row
            .status,
        RowStatus::Cancelled
    );
}

#[tokio::test]
async fn a_cancellation_already_stored_during_partial_x_collection_blocks_a_new_link() {
    let fx = setup(&[bunny()], &[talk()], |_| Reply::json(503, "")).await;
    cancel_bunny(&fx).await;
    detect(&fx).await;
    assert_eq!(recipient_slots(&fx).await.len(), 1);
    assert_eq!(changed_count(&fx).await, "0");
}
