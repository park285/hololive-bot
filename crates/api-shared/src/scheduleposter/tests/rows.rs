use super::fixture::{Fixture, SOPHIA, candidate, date, posted, row, utc, week};
use crate::scheduleposter::{
    AutoConfirm, COLLECTED_POST_URL, CardRequest, ChangeTarget, CollectedSaveOutcome,
    CollectedSaveRequest, Error, Image, ImageType, Korean, ReviewStatus, RowStatus, SlotEdit,
    SlotKey, Term, ThumbnailCandidate, collected_poster_id,
};
use std::assert_matches;

fn full_row() -> crate::scheduleposter::Row {
    let mut full = row("2026-11-10", "<노래> & 잡담");
    full.end = "23:30".to_owned();
    full.source_zone = "Asia/Tokyo".to_owned();
    full.status = RowStatus::Tentative;
    full.badges = vec!["歌".to_owned()];
    full.with_ko = vec!["소라".to_owned()];
    full.place_ko = "스튜디오".to_owned();
    full.tags_ko = vec!["3D".to_owned()];
    full.note_ko = "메모".to_owned();
    full.terms = vec![Term {
        source: "歌枠".to_owned(),
        ko: "노래".to_owned(),
        basis: "memo".to_owned(),
    }];
    full.doubt_ko = "확인".to_owned();
    full.warnings = vec!["w".to_owned()];
    full
}

#[tokio::test]
async fn recorded_rows_keep_every_column_and_the_day_shift() {
    let fx = Fixture::new().await;
    fx.confirm_101().await;
    let item = fx.pending(101, "2026-11-09").await;
    let full = full_row();
    assert!(
        fx.store
            .record_rows(&item, std::slice::from_ref(&full), -1)
            .await
            .expect("record")
    );
    assert_eq!(
        fx.take_targets(),
        [ChangeTarget::Channel(SOPHIA.to_owned())]
    );

    let schedule = fx
        .store
        .poster_rows(101, date("2026-11-10"))
        .await
        .expect("poster rows");
    assert!(schedule.confirmed);
    assert_eq!(schedule.rows_day_shift, -1);
    assert_eq!(schedule.today_poster_id, Some(101));
    assert_eq!(schedule.week, Some(week("2026-11-09", "2026-11-15")));
    let mut stored = full;
    stored.ordinal = 1;
    stored.terms.clear();
    assert_eq!(schedule.rows, [stored]);
    let terms = fx
        .texts("SELECT terms::text FROM schedule_poster_rows")
        .await;
    assert_eq!(
        terms,
        [r#"[{"ko": "노래", "basis": "memo", "source": "歌枠"}]"#]
    );
}

#[tokio::test]
async fn stale_extractions_are_discarded_and_published_notices_queue_once() {
    let fx = Fixture::new().await;
    let revision = fx.confirm_101().await;
    let stale = fx.pending(101, "2026-11-09").await;
    let moved = fx
        .store
        .update_week(101, revision, week("2026-11-16", "2026-11-22"))
        .await
        .expect("update week");
    fx.take_targets();
    assert!(
        !fx.store
            .record_rows(&stale, &[row("2026-11-10", "잡담")], 0)
            .await
            .expect("stale")
    );
    assert_eq!(fx.take_targets(), []);
    assert!(fx.record(101, "2026-11-16", "잡담").await);
    fx.exec(
        "UPDATE schedule_posters SET rows_status = 'pending', rows_revision = rows_revision + 1",
        &[],
    )
    .await;
    assert!(fx.record(101, "2026-11-16", "노래").await);
    let notices = fx
        .texts("SELECT kind || ':' || poster_id FROM schedule_poster_notices")
        .await;
    assert_eq!(notices, ["published:101"]);
    assert_eq!(fx.store.get(101).await.expect("get").revision, moved);
}

#[tokio::test]
async fn invalid_rows_and_day_shifts_fail_before_writing() {
    let fx = Fixture::new().await;
    fx.confirm_101().await;
    let item = fx.pending(101, "2026-11-09").await;
    assert_matches!(
        fx.store.record_rows(&item, &[row("2026-11-10", "잡담")], 2).await,
        Err(Error::Invalid(message)) if message == "record schedule poster rows: day shift 2 is outside -1..1",
    );
    assert_matches!(
        fx.store
            .record_rows(&item, &[row("2026-11-10", "")], 0)
            .await,
        Err(Error::Invalid(_)),
    );
    assert_eq!(
        fx.store.get(101).await.expect("get").rows_status.into_str(),
        "pending"
    );
    assert!(
        fx.store
            .record_rows_failure(&item, "unreadable")
            .await
            .expect("failure")
    );
    assert!(
        !fx.store
            .record_rows_failure(&item, "again")
            .await
            .expect("failure again")
    );
    let poster = fx.store.get(101).await.expect("get");
    assert_eq!(
        (poster.rows_status.into_str(), poster.rows_error.as_str()),
        ("failed", "unreadable")
    );
}

#[tokio::test]
async fn published_rows_prefer_the_week_covering_the_day_and_fall_back_to_the_next() {
    let fx = Fixture::new().await;
    fx.confirm_101().await;
    assert!(fx.record(101, "2026-11-09", "잡담").await);
    assert_eq!(fx.published("2026-11-15").await.poster_id, 101);
    assert_eq!(fx.published("2026-11-03").await.poster_id, 101);
    let missing = fx
        .store
        .published_rows(SOPHIA, date("2026-11-16"))
        .await
        .expect("rows");
    assert_eq!(missing, None);
    assert_eq!(
        fx.store
            .published_rows("UC_other", date("2026-11-10"))
            .await
            .expect("rows"),
        None
    );
    let schedule = fx.published("2026-11-10").await;
    assert_eq!(schedule.rows.len(), 1);
    assert_eq!(schedule.rows[0].title_ko, "잡담");
    assert_eq!(schedule.week, week("2026-11-09", "2026-11-15"));
}

async fn card_fixture(fx: &Fixture) -> CardRequest {
    fx.confirm_101().await;
    assert!(fx.record(101, "2026-11-09", "잡담").await);
    CardRequest {
        channel_id: SOPHIA.to_owned(),
        on: date("2026-11-10"),
    }
}

async fn noticed(fx: &Fixture, request: &CardRequest) -> Option<i64> {
    let card = fx
        .store
        .member_poster_rows(101, request)
        .await
        .expect("notice card");
    card.map(|card| card.poster_id)
}

async fn card(fx: &Fixture, request: &CardRequest) -> crate::scheduleposter::PublishedSchedule {
    let card = fx.store.published_member_rows(request).await.expect("card");
    card.expect("found")
}

#[tokio::test]
async fn a_schedule_batch_matches_cards_in_request_order() {
    let fx = Fixture::new().await;
    let request = card_fixture(&fx).await;
    let expected = card(&fx, &request).await;
    let schedules = fx
        .store
        .published_schedules(&["UC_missing", SOPHIA, "UC_other", SOPHIA], request.on)
        .await
        .expect("batch");
    assert_eq!(
        schedules,
        [None, Some(expected.clone()), None, Some(expected)]
    );
    assert_eq!(
        fx.store
            .published_schedules(&[], request.on)
            .await
            .expect("no targets"),
        []
    );
}

async fn competing_posters(fx: &Fixture) -> CardRequest {
    let request = card_fixture(fx).await;
    fx.exec(
        "INSERT INTO schedule_posters
            (id, channel_id, x_user_id, post_url, image_url, posted_at, text_excerpt,
             review_status, week_start, week_end, rows_status, rows_extracted_at, rows_day_shift)
         SELECT s.id, s.channel, p.x_user_id, 'https://x.com/i/status/' || s.id, p.image_url,
                p.posted_at, p.text_excerpt, p.review_status, p.week_start + s.days, p.week_end + s.days,
                p.rows_status, p.rows_extracted_at, s.shift
         FROM schedule_posters p CROSS JOIN (VALUES
             (201, 'UC_tie', 0, 0), (202, 'UC_tie', 0, 0), (203, 'UC_tie', 7, 0),
             (204, 'UC_next', 7, 0), (205, 'UC_empty', 0, 0), (206, 'UC_empty', 7, 0),
             (207, 'UC_shift', 0, 0), (208, 'UC_shift', 2, -1)
         ) AS s(id, channel, days, shift)
         WHERE p.id = 101",
        &[],
    )
    .await;
    fx.exec(
        "INSERT INTO schedule_poster_rows (poster_id, ordinal, day, status, source_text, title_ko)
         SELECT id, 1, week_start, 'planned', 'schedule', channel_id
         FROM schedule_posters WHERE id BETWEEN 201 AND 208 AND id <> 205",
        &[],
    )
    .await;
    request
}

#[tokio::test]
async fn batch_winners_match_single_cards_across_weeks_ties_and_missing_rows() {
    let fx = Fixture::new().await;
    let request = competing_posters(&fx).await;
    let channels = [
        "UC_tie", SOPHIA, "UC_empty", "UC_shift", "UC_tie", "UC_next",
    ];
    let batch = fx
        .store
        .published_schedules(&channels, request.on)
        .await
        .expect("published schedules");
    let ids: Vec<_> = batch
        .iter()
        .map(|value| value.as_ref().map(|schedule| schedule.poster_id))
        .collect();
    assert_eq!(
        ids,
        [Some(202), Some(101), None, Some(208), Some(202), Some(204)]
    );
    for (channel, schedule) in channels.into_iter().zip(batch) {
        let single = fx
            .store
            .published_member_rows(&CardRequest {
                channel_id: channel.to_owned(),
                ..request.clone()
            })
            .await
            .expect("single card");
        assert_eq!(schedule, single, "{channel}");
    }
}

#[tokio::test]
async fn member_cards_match_the_requested_channel_and_week() {
    let fx = Fixture::new().await;
    let request = card_fixture(&fx).await;
    assert_eq!(card(&fx, &request).await.poster_id, 101);
    assert_eq!(noticed(&fx, &request).await, Some(101));
    let ended = CardRequest {
        on: date("2026-11-16"),
        ..request.clone()
    };
    assert_eq!(noticed(&fx, &ended).await, None);
    let elsewhere = CardRequest {
        channel_id: "UC_other".to_owned(),
        ..request
    };
    assert_eq!(noticed(&fx, &elsewhere).await, None);
}

#[tokio::test]
async fn week_terms_skip_the_poster_being_extracted() {
    let fx = Fixture::new().await;
    fx.confirm_101().await;
    let item = fx.pending(101, "2026-11-09").await;
    assert!(
        fx.store
            .record_rows(&item, &[full_row()], 0)
            .await
            .expect("record")
    );
    let replacement = utc("2026-11-12", 3);
    fx.exec(
        "INSERT INTO schedule_posters (id, channel_id, x_user_id, post_url, image_url, posted_at, text_excerpt, review_status, week_start, week_end, reviewed_at, reviewed_by) VALUES (103, $1, '1', 'https://x.com/i/status/1', 'https://pbs.twimg.com/media/b.jpg?name=orig', $2, '', 'confirmed', '2026-11-09', '2026-11-15', now(), 'admin')",
        &[&SOPHIA, &replacement],
    )
    .await;
    let own = fx.pending(103, "2026-11-09").await;
    let terms = fx.store.week_terms(&own).await.expect("terms");
    assert_eq!(
        terms,
        [Term {
            source: "歌枠".to_owned(),
            ko: "노래".to_owned(),
            basis: String::new()
        }]
    );
    let first = fx.store.get(101).await.expect("get");
    let pending_101 = crate::scheduleposter::PendingRows { id: 101, ..own };
    assert_eq!(fx.store.week_terms(&pending_101).await.expect("terms"), []);
    assert_eq!(first.rows_count, 1);
}

async fn insert_confirmed_other(
    fx: &Fixture,
    meta: (i64, &str, &str),
    span: (&str, &str),
    shift: Option<i32>,
) {
    let (id, channel, posted) = meta;
    let (start, end) = span;
    let posted_at = utc(posted, 1);
    fx.exec(
        "INSERT INTO schedule_posters (id, channel_id, x_user_id, post_url, image_url, posted_at, text_excerpt, review_status, week_start, week_end, reviewed_at, reviewed_by) VALUES ($1, $2, '1', $3, 'https://pbs.twimg.com/media/o.jpg?name=orig', $4, '', 'confirmed', $5::date, $6::date, now(), 'admin')",
        &[&id, &channel, &format!("https://x.com/i/status/{id}"), &posted_at, &date(start), &date(end)],
    )
    .await;
    if let Some(day_shift) = shift {
        let item = fx.pending(id, end).await;
        assert!(
            fx.store
                .record_rows(&item, &[row(start, "합방")], day_shift)
                .await
                .expect("record")
        );
    }
}

async fn seed_other_schedule_cases(fx: &Fixture) {
    let cases = [
        (
            (801, SOPHIA, "2026-11-08"),
            ("2026-11-09", "2026-11-15"),
            Some(0),
        ),
        (
            (802, "UC_A", "2026-11-01"),
            ("2026-11-02", "2026-11-08"),
            Some(0),
        ),
        (
            (803, "UC_A", "2026-11-08"),
            ("2026-11-09", "2026-11-15"),
            Some(0),
        ),
        (
            (804, "UC_B", "2026-11-15"),
            ("2026-11-16", "2026-11-22"),
            Some(0),
        ),
        (
            (805, "UC_C", "2026-11-16"),
            ("2026-11-17", "2026-11-23"),
            Some(-1),
        ),
        (
            (806, "UC_D", "2026-11-01"),
            ("2026-11-01", "2026-11-07"),
            Some(1),
        ),
        (
            (807, "UC_E", "2026-11-08"),
            ("2026-11-09", "2026-11-15"),
            None,
        ),
        (
            (808, "UC_F", "2026-10-25"),
            ("2026-10-26", "2026-11-01"),
            Some(0),
        ),
    ];
    for (meta, span, shift) in cases {
        insert_confirmed_other(fx, meta, span, shift).await;
    }
}

#[tokio::test]
async fn other_published_schedules_handles_exclusion_day_shift_and_unextracted_posters() {
    let fx = Fixture::new().await;
    seed_other_schedule_cases(&fx).await;

    let found = fx
        .store
        .other_published_schedules(SOPHIA, week("2026-11-09", "2026-11-15"))
        .await
        .expect("other schedules");
    let got: Vec<_> = found
        .iter()
        .map(|(ch, s)| (ch.as_str(), s.poster_id))
        .collect();
    assert_eq!(
        got,
        [
            ("UC_A", 802),
            ("UC_A", 803),
            ("UC_B", 804),
            ("UC_C", 805),
            ("UC_D", 806),
        ]
    );
}

async fn seed_derived_post_changes(fx: &Fixture, poster_id: i64) {
    let extracted_at = fx
        .store
        .get(poster_id)
        .await
        .expect("get")
        .rows_extracted_at
        .expect("at");
    let posted = utc("2026-11-09", 2);
    let official_body = format!(
        "{}https://www.youtube.com/watch?v=v1234567890\n\nOfficial",
        crate::scheduleposter::OFFICIAL_POST_HEAD
    );
    let propagated_body = "Post by 코요리 about a stream this streamer joins.\n\nEntry";
    let weekly_body = format!(
        "{}https://x.com/i/status/1\n합방",
        crate::scheduleposter::WEEKLY_POST_HEAD
    );
    let weekly_id = crate::scheduleposter::WEEKLY_POST_MIN + 7;
    fx.exec(
        "INSERT INTO schedule_poster_posts (post_id, channel_id, posted_at, body, status, reason, schedule_info, kind, matched_poster_id, matched_rows_at) VALUES
         (1001, 'UC_FRIEND', $1, '오늘 합방 취소합니다', 'matched', '', 0.9, 'change', $2, $3),
         (1002, 'UC_FRIEND', $1, $4, 'matched', '', 0.9, 'announce', $2, $3),
         (1003, 'UC_FRIEND', $1, $5, 'matched', '', 0.9, 'change', $2, $3),
         ($6, 'UC_FRIEND', $1, $7, 'matched', '', 0.9, 'announce', $2, $3)",
        &[
            &posted,
            &poster_id,
            &extracted_at,
            &official_body,
            &propagated_body,
            &weekly_id,
            &weekly_body,
        ],
    )
    .await;
    fx.exec(
        "INSERT INTO schedule_poster_changes (post_id, channel_id, item, kind, reason, slot, day, start_time, status, source_text, title_ko) VALUES
         (1001, 'UC_FRIEND', 1, 'cancelled', '', 1, NULL, NULL, 'cancelled', '취소', '합방'),
         (1002, 'UC_FRIEND', 1, 'added', '', NULL, '2026-11-10'::date, '21:00', 'planned', '공식', '공식일정 유령'),
         (1003, 'UC_FRIEND', 1, 'content_changed', '', 1, NULL, NULL, NULL, '전파', '전파 변경'),
         ($1, 'UC_FRIEND', 1, 'added', '', NULL, '2026-11-11'::date, '21:00', 'planned', '주간', '주간 연동')",
        &[&weekly_id],
    )
    .await;
}

#[tokio::test]
async fn other_published_schedules_carry_every_matched_change() {
    let fx = Fixture::new().await;
    insert_confirmed_other(
        &fx,
        (811, "UC_FRIEND", "2026-11-08"),
        ("2026-11-09", "2026-11-15"),
        Some(0),
    )
    .await;
    seed_derived_post_changes(&fx, 811).await;

    let found = fx
        .store
        .other_published_schedules(SOPHIA, week("2026-11-09", "2026-11-15"))
        .await
        .expect("other schedules");
    assert_eq!(found.len(), 1);
    let post_ids: Vec<_> = found[0].1.changes.iter().map(|c| c.post_id).collect();
    assert_eq!(
        post_ids,
        [1001, 1002, 1003, crate::scheduleposter::WEEKLY_POST_MIN + 7]
    );
}

async fn save_collected(
    fx: &Fixture,
    poster_id: i64,
    span: crate::scheduleposter::Week,
    expected: Option<crate::scheduleposter::CollectedExpected>,
    rows: &[crate::scheduleposter::Row],
) -> CollectedSaveOutcome {
    fx.store
        .save_collected_poster(&CollectedSaveRequest {
            poster_id,
            channel_id: SOPHIA,
            week: span,
            expected,
            rows,
        })
        .await
        .expect("save collected")
}

async fn collected_snapshot(
    fx: &Fixture,
    span: crate::scheduleposter::Week,
) -> crate::scheduleposter::CollectedPosterSnapshot {
    fx.store
        .collected_week_state(SOPHIA, span)
        .await
        .expect("collected week state")
        .poster
        .expect("collected snapshot")
}

async fn assert_excluded_from_schedules(fx: &Fixture, span: crate::scheduleposter::Week) {
    assert_eq!(
        fx.store
            .published_rows(SOPHIA, date("2026-11-10"))
            .await
            .expect("published rows"),
        None
    );
    assert_eq!(
        fx.store
            .published_schedules(&[SOPHIA], date("2026-11-10"))
            .await
            .expect("published schedules"),
        [None]
    );
    assert_eq!(
        fx.store
            .other_published_schedules("UC_OTHER", span)
            .await
            .expect("other published"),
        []
    );
}

async fn assert_excluded_from_pipeline(fx: &Fixture, span: crate::scheduleposter::Week) {
    assert_eq!(
        fx.store
            .week_terms_for(999, span)
            .await
            .expect("week terms"),
        []
    );
    assert_eq!(
        fx.store
            .pending_rows(date("2026-11-10"), 10)
            .await
            .expect("pending rows"),
        []
    );
    assert_eq!(
        fx.texts("SELECT kind || ':' || poster_id FROM schedule_poster_notices")
            .await,
        Vec::<String>::new()
    );
}

async fn assert_collected_isolated(fx: &Fixture, span: crate::scheduleposter::Week) {
    assert_excluded_from_schedules(fx, span).await;
    assert_excluded_from_pipeline(fx, span).await;
}

#[tokio::test]
async fn collected_poster_is_isolated_from_official_paths_and_notices() {
    let fx = Fixture::new().await;
    let span = week("2026-11-09", "2026-11-15");
    let poster_id = collected_poster_id(SOPHIA, span);
    assert_eq!(
        save_collected(&fx, poster_id, span, None, &[full_row()]).await,
        CollectedSaveOutcome::Saved
    );
    assert_eq!(
        fx.take_targets(),
        [ChangeTarget::Channel(SOPHIA.to_owned())]
    );
    let stored = fx.store.get(poster_id).await.expect("get collected");
    assert_eq!(stored.candidate.post_url, COLLECTED_POST_URL);
    assert_eq!(stored.review_status, ReviewStatus::Confirmed);
    assert_eq!(stored.rows_count, 1);

    let member_card = card(
        &fx,
        &CardRequest {
            channel_id: SOPHIA.to_owned(),
            on: date("2026-11-10"),
        },
    )
    .await;
    assert_eq!(
        (member_card.poster_id, member_card.provisional),
        (poster_id, true)
    );
    assert_collected_isolated(&fx, span).await;
    assert_matches!(
        fx.store
            .update_week(poster_id, stored.revision, week("2026-11-16", "2026-11-22"))
            .await,
        Err(Error::InvalidState),
    );
    assert_eq!(fx.insert(&[candidate(101, posted())], false).await, 1);
}

async fn polish_collected_first_row(fx: &Fixture, poster_id: i64, title: &str) {
    let seen = fx
        .store
        .poster_rows(poster_id, date("2026-11-10"))
        .await
        .expect("poster rows")
        .updated_at()
        .expect("updated_at")
        .replace_nanosecond(0)
        .expect("truncate nanos");
    fx.store
        .polish_slot(
            poster_id,
            &SlotEdit {
                key: SlotKey::Row(1),
                seen,
                korean: Korean {
                    title_ko: title.to_owned(),
                    ..Korean::default()
                },
            },
        )
        .await
        .expect("polish collected");
}

#[tokio::test]
async fn collected_poster_detects_concurrent_polish_and_preserves_edit() {
    let fx = Fixture::new().await;
    let span = week("2026-11-09", "2026-11-15");
    let poster_id = collected_poster_id(SOPHIA, span);
    let initial = [row("2026-11-10", "초기 번역")];
    assert_eq!(
        save_collected(&fx, poster_id, span, None, &initial).await,
        CollectedSaveOutcome::Saved
    );
    let before = collected_snapshot(&fx, span).await;
    polish_collected_first_row(&fx, poster_id, "관리자 다듬기").await;

    let overwrite = [row("2026-11-10", "덮어쓰기 시도")];
    assert_eq!(
        save_collected(&fx, poster_id, span, Some(before.expected()), &overwrite).await,
        CollectedSaveOutcome::Stale
    );

    let after = collected_snapshot(&fx, span).await;
    assert_eq!(after.rows_revision, before.rows_revision + 1);
    let edited_at = after.rows[0].edited_at;
    assert!(edited_at.is_some());
    assert_eq!(after.rows[0].title_ko, "관리자 다듬기");

    polish_collected_first_row(&fx, poster_id, "관리자 2차 다듬기").await;
    let after_second = collected_snapshot(&fx, span).await;
    assert_eq!(after_second.rows_revision, after.rows_revision + 1);
    assert_eq!(
        save_collected(&fx, poster_id, span, Some(after.expected()), &overwrite).await,
        CollectedSaveOutcome::Stale
    );

    let mut refreshed = after_second.rows.clone();
    refreshed.push(row("2026-11-11", "신규 일정"));
    assert_eq!(
        save_collected(
            &fx,
            poster_id,
            span,
            Some(after_second.expected()),
            &refreshed
        )
        .await,
        CollectedSaveOutcome::Saved
    );
    let persisted = collected_snapshot(&fx, span).await;
    assert_eq!(persisted.rows.len(), 2);
    assert_eq!(persisted.rows[0].title_ko, "관리자 2차 다듬기");
    assert_eq!(persisted.rows[0].edited_at, after_second.rows[0].edited_at);
}

#[tokio::test]
async fn collected_poster_is_excluded_from_posts_and_images() {
    let fx = Fixture::new().await;
    let span = week("2026-11-09", "2026-11-15");
    let poster_id = collected_poster_id(SOPHIA, span);
    assert_eq!(
        save_collected(&fx, poster_id, span, None, &[full_row()]).await,
        CollectedSaveOutcome::Saved
    );
    let req = CardRequest {
        channel_id: SOPHIA.to_owned(),
        on: date("2026-11-10"),
    };
    let member_card = card(&fx, &req).await;
    let post = super::posts::post(9101, utc("2026-11-10", 4), "변경");
    assert_eq!(
        fx.store
            .insert_posts(poster_id, &[post])
            .await
            .expect("posts"),
        0
    );
    assert_eq!(
        fx.store
            .pending_posts(&member_card, 10)
            .await
            .expect("pending"),
        []
    );
    assert_eq!(
        fx.store
            .poster_posts(poster_id)
            .await
            .expect("poster posts"),
        []
    );
    let img = Image {
        mime: ImageType::Png,
        data: b"\x89PNG".to_vec(),
    };
    fx.store
        .save_image(poster_id, &img)
        .await
        .expect("save image");
    assert_eq!(fx.store.image(poster_id).await.expect("image"), None);
}

#[tokio::test]
async fn collected_poster_does_not_block_official_candidate_coverage() {
    let fx = Fixture::new().await;
    let span = week("2026-11-09", "2026-11-15");
    let poster_id = collected_poster_id(SOPHIA, span);
    assert_eq!(
        save_collected(&fx, poster_id, span, None, &[full_row()]).await,
        CollectedSaveOutcome::Saved
    );
    let thumb = ThumbnailCandidate {
        channel_id: SOPHIA.to_owned(),
        video_id: "vid12345678".to_owned(),
        image: Image {
            mime: ImageType::Png,
            data: b"\x89PNG".to_vec(),
        },
        posted_at: utc("2026-11-09", 5),
    };
    assert_eq!(
        fx.store
            .insert_thumbnail_candidates(&[thumb], true)
            .await
            .expect("thumb"),
        1
    );
    let cand = [candidate(101, posted())];
    assert_eq!(fx.insert(&cand, true).await, 1);
    let rev = fx.store.get(101).await.expect("get 101").revision;
    assert_matches!(
        fx.store
            .auto_confirm(101, rev, span)
            .await
            .expect("auto confirm"),
        AutoConfirm::Confirmed { .. },
    );
}

#[tokio::test]
async fn collected_poster_honors_admin_reject() {
    let fx = Fixture::new().await;
    let span = week("2026-11-09", "2026-11-15");
    let poster_id = collected_poster_id(SOPHIA, span);
    assert_eq!(
        save_collected(
            &fx,
            poster_id,
            span,
            None,
            &[row("2026-11-10", "초기 번역")]
        )
        .await,
        CollectedSaveOutcome::Saved
    );
    let snap = collected_snapshot(&fx, span).await;
    fx.store
        .reject(poster_id, snap.revision)
        .await
        .expect("reject collected");
    let rejected = collected_snapshot(&fx, span).await;
    assert_eq!(rejected.review_status, ReviewStatus::Rejected);
    assert_eq!(
        save_collected(
            &fx,
            poster_id,
            span,
            Some(rejected.expected()),
            &[row("2026-11-12", "부활 시도")],
        )
        .await,
        CollectedSaveOutcome::Stale
    );
}

#[tokio::test]
async fn official_poster_record_rows_atomically_supersedes_collected_poster() {
    let fx = Fixture::new().await;
    let span = week("2026-11-09", "2026-11-15");
    let collected_id = collected_poster_id(SOPHIA, span);
    let initial = [row("2026-11-10", "수집 잡담")];
    assert_eq!(
        save_collected(&fx, collected_id, span, None, &initial).await,
        CollectedSaveOutcome::Saved
    );
    let before = collected_snapshot(&fx, span).await;

    fx.confirm_101().await;
    fx.take_targets();
    assert!(fx.record(101, "2026-11-10", "공식 잡담").await);
    assert_eq!(
        fx.take_targets(),
        [ChangeTarget::Channel(SOPHIA.to_owned())]
    );

    let expired = fx.store.get(collected_id).await.expect("expired collected");
    assert_eq!(
        (expired.review_status, expired.rows_count),
        (ReviewStatus::Expired, 0)
    );
    let req = CardRequest {
        channel_id: SOPHIA.to_owned(),
        on: date("2026-11-10"),
    };
    let active_card = card(&fx, &req).await;
    assert_eq!(
        (active_card.poster_id, active_card.provisional),
        (101, false)
    );
    assert_eq!(active_card.rows[0].title_ko, "공식 잡담");
    let notices = fx
        .texts("SELECT kind || ':' || poster_id FROM schedule_poster_notices")
        .await;
    assert_eq!(notices, ["published:101"]);
    let late = [row("2026-11-10", "뒤늦은 수집")];
    assert_eq!(
        save_collected(&fx, collected_id, span, Some(before.expected()), &late).await,
        CollectedSaveOutcome::SupersededByOfficial
    );
}

#[tokio::test]
async fn partially_overlapping_official_poster_keeps_collected_days_it_does_not_cover() {
    let fx = Fixture::new().await;
    let span = week("2026-11-09", "2026-11-15");
    let collected_id = collected_poster_id(SOPHIA, span);
    assert_eq!(
        save_collected(
            &fx,
            collected_id,
            span,
            None,
            &[row("2026-11-14", "수집 토요일")]
        )
        .await,
        CollectedSaveOutcome::Saved
    );
    fx.insert(&[candidate(101, posted())], false).await;
    fx.confirm(101, "2026-11-07", "2026-11-13").await;
    assert!(fx.record(101, "2026-11-10", "공식 화요일").await);

    let state = fx
        .store
        .collected_week_state(SOPHIA, span)
        .await
        .expect("collected week state");
    assert!(!state.official_exists);
    let kept = state.poster.expect("collected snapshot");
    assert_eq!(kept.review_status, ReviewStatus::Confirmed);
    let on = |day| CardRequest {
        channel_id: SOPHIA.to_owned(),
        on: date(day),
    };
    let official = card(&fx, &on("2026-11-10")).await;
    assert_eq!((official.poster_id, official.provisional), (101, false));
    let collected = card(&fx, &on("2026-11-14")).await;
    assert_eq!(
        (collected.poster_id, collected.provisional),
        (collected_id, true)
    );
    assert_eq!(collected.rows[0].title_ko, "수집 토요일");
    assert_eq!(
        save_collected(
            &fx,
            collected_id,
            span,
            Some(kept.expected()),
            &[row("2026-11-15", "수집 일요일")]
        )
        .await,
        CollectedSaveOutcome::Saved
    );
}
