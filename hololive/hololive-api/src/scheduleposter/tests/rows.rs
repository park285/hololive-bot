use super::fixture::{Fixture, SOPHIA, date, row, utc, week};
use crate::scheduleposter::{CardRequest, ChangeTarget, Error, RowStatus, Term};
use hololive_render::schedulecard::Template;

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
    assert!(matches!(
        fx.store.record_rows(&item, &[row("2026-11-10", "잡담")], 2).await,
        Err(Error::Invalid(message)) if message == "record schedule poster rows: day shift 2 is outside -1..1"
    ));
    assert!(matches!(
        fx.store
            .record_rows(&item, &[row("2026-11-10", "")], 0)
            .await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(
        fx.store.get(101).await.expect("get").rows_status.as_str(),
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
        (poster.rows_status.as_str(), poster.rows_error.as_str()),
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
        member_id: fx.member_id().await,
        channel_id: SOPHIA.to_owned(),
        on: date("2026-11-10"),
    }
}

const fn other(template: Template) -> Template {
    match template {
        Template::Classic => Template::Orbit,
        Template::Orbit => Template::Classic,
    }
}

async fn noticed(fx: &Fixture, request: &CardRequest) -> Option<i64> {
    let card = fx
        .store
        .member_poster_rows(101, request)
        .await
        .expect("notice card");
    card.map(|card| card.schedule.poster_id)
}

async fn card(fx: &Fixture, request: &CardRequest) -> crate::scheduleposter::Card {
    let card = fx.store.published_member_rows(request).await.expect("card");
    card.expect("found")
}

#[tokio::test]
async fn a_schedule_batch_matches_cards_in_request_order_without_using_templates() {
    let fx = Fixture::new().await;
    let request = card_fixture(&fx).await;
    let expected = card(&fx, &request).await.schedule;
    fx.exec(
        "ALTER TABLE member_schedule_card_templates RENAME TO templates_unavailable",
        &[],
    )
    .await;
    let schedules = fx
        .store
        .published_schedules(&["UC_missing", SOPHIA, "UC_other", SOPHIA], request.on)
        .await
        .expect("batch independent of template table");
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
        assert_eq!(schedule, single.map(|value| value.schedule), "{channel}");
    }
}

#[tokio::test]
async fn member_cards_carry_the_member_template() {
    let fx = Fixture::new().await;
    let request = card_fixture(&fx).await;
    let current = fx.store.member_card_template(request.member_id).await;
    let published = card(&fx, &request).await;
    assert_eq!(
        (published.schedule.poster_id, Ok(published.template)),
        (101, current.map_err(|e| e.to_string()))
    );
    let anonymous = CardRequest {
        member_id: 0,
        ..request.clone()
    };
    assert_eq!(card(&fx, &anonymous).await.template, Template::Classic);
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
async fn member_template_writes_are_fenced_by_the_expected_template() {
    let fx = Fixture::new().await;
    let request = card_fixture(&fx).await;
    let member = request.member_id;
    let current = fx
        .store
        .member_card_template(member)
        .await
        .expect("template");
    let set = |expected, selected| {
        fx.store
            .set_member_card_template(member, expected, selected)
    };
    assert!(matches!(
        set(other(current), current).await,
        Err(Error::RevisionConflict)
    ));
    fx.take_targets();
    set(current, current).await.expect("unchanged");
    assert_eq!(fx.take_targets(), []);
    set(current, other(current)).await.expect("switch");
    assert_eq!(fx.take_targets(), [ChangeTarget::Member(member)]);
    let card = fx
        .store
        .published_member_rows(&request)
        .await
        .expect("card")
        .expect("found");
    assert_eq!(card.template, other(current));
    assert!(matches!(
        fx.store.member_card_template(-1).await,
        Err(Error::UnknownMember)
    ));
    let unknown = fx
        .store
        .set_member_card_template(-1, current, other(current))
        .await;
    assert!(matches!(unknown, Err(Error::UnknownMember)));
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
