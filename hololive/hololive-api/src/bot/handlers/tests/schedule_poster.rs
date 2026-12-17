use std::collections::HashMap;
use std::future::{self, Future};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use hololive_shared::member::Member;
use hololive_shared::postgres::Error as PgError;
use time::macros::date;

use super::{FakeLookup, FakeReply, cmd, test_formatter, test_now};
use crate::alarmhttp;
use crate::bot::collectedschedule::{self, CollectedRequest, CollectedSchedule};
use crate::bot::handlers::schedule_poster::{
    RenderTarget, render_schedule_reply, starts_new_album,
};
use crate::bot::handlers::schedule_poster_notice::schedule_notice_headline;
use crate::bot::handlers::schedule_poster_text::{
    format_collected_schedule_text, format_schedule_text,
};
use crate::bot::handlers::{
    CollectedScheduleCardRenderer, CollectedScheduleReader, DispatchContext, HandlerError,
    LiveRoomLister, NoticeDeps, ScheduleCardRenderer, ScheduleNoticeRepo, SchedulePosterHandler,
    SchedulePosterNotifier, SchedulePosterReader, SendError,
};
use crate::bot::matcher::Group;
use crate::bot::messaging::ErrorKey;
use crate::bot::render::{CollectedScheduleRequest, ScheduleError, ScheduleRequest};
use crate::scheduleposter::{
    self, CardRequest, Notice, NoticeKind, NoticeStatus, PublishedSchedule, Row, RowStatus,
    Settlement, Week,
};

#[derive(Clone, Default)]
struct FakePosters {
    cards: HashMap<String, Option<PublishedSchedule>>,
    fail: bool,
    seen_requests: Arc<Mutex<Vec<CardRequest>>>,
}

impl SchedulePosterReader for FakePosters {
    fn published_member_rows(
        &self,
        request: &CardRequest,
    ) -> impl Future<Output = Result<Option<PublishedSchedule>, scheduleposter::Error>> + Send {
        self.seen_requests
            .lock()
            .expect("requests")
            .push(request.clone());
        let out = if self.fail {
            Err(scheduleposter::Error::NotFound)
        } else {
            Ok(self.cards.get(&request.channel_id).cloned().flatten())
        };
        future::ready(out)
    }
}

#[derive(Clone, Default)]
struct FakeCollected {
    schedules: HashMap<String, Option<CollectedSchedule>>,
    fail: bool,
    seen_requests: Arc<Mutex<Vec<CollectedRequest>>>,
}

impl CollectedScheduleReader for FakeCollected {
    fn collected_member_week(
        &self,
        request: &CollectedRequest,
    ) -> impl Future<Output = Result<Option<CollectedSchedule>, collectedschedule::Error>> + Send
    {
        self.seen_requests
            .lock()
            .expect("collected requests")
            .push(request.clone());
        let out = if self.fail {
            Err(collectedschedule::Error::Posters(
                scheduleposter::Error::NotFound,
            ))
        } else {
            Ok(self.schedules.get(&request.channel_id).cloned().flatten())
        };
        future::ready(out)
    }
}

type MemberImages = HashMap<i32, Result<Bytes, ScheduleError>>;
type SeenHighlights = Arc<Mutex<Vec<Vec<i64>>>>;

#[derive(Clone)]
struct FakeRenderer {
    image_by_member: MemberImages,
    seen_highlights: SeenHighlights,
    seen_collected: Arc<Mutex<Vec<String>>>,
    delay: Duration,
}

impl Default for FakeRenderer {
    fn default() -> Self {
        Self {
            image_by_member: HashMap::new(),
            seen_highlights: Arc::new(Mutex::new(Vec::new())),
            seen_collected: Arc::new(Mutex::new(Vec::new())),
            delay: Duration::ZERO,
        }
    }
}

impl ScheduleCardRenderer for FakeRenderer {
    async fn render_schedule(&self, request: ScheduleRequest<'_>) -> Result<Bytes, ScheduleError> {
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        self.image_by_member
            .get(&request.member.id)
            .cloned()
            .unwrap_or_else(|| Ok(Bytes::from_static(b"page")))
    }

    fn render_changes(
        &self,
        request: ScheduleRequest<'_>,
        post_ids: &[i64],
    ) -> impl Future<Output = Result<Bytes, ScheduleError>> + Send {
        self.seen_highlights
            .lock()
            .expect("highlights")
            .push(post_ids.to_vec());
        self.render_schedule(request)
    }
}

impl CollectedScheduleCardRenderer for FakeRenderer {
    async fn render_collected_schedule(
        &self,
        request: CollectedScheduleRequest<'_>,
    ) -> Result<Bytes, ScheduleError> {
        self.seen_collected
            .lock()
            .expect("collected renders")
            .push(request.schedule.channel_id.clone());
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        self.image_by_member
            .get(&request.member.id)
            .cloned()
            .unwrap_or_else(|| Ok(Bytes::from_static(b"collected-page")))
    }
}

#[derive(Clone, Default)]
struct FakeNoticeState {
    notice: Option<Notice>,
    change_posts: Vec<i64>,
    card: Option<PublishedSchedule>,
    settled: Vec<(NoticeStatus, i32)>,
    absorbs: Vec<bool>,
    card_requests: Vec<CardRequest>,
}

#[derive(Clone, Default)]
struct FakeNoticeRepo {
    state: Arc<Mutex<FakeNoticeState>>,
}

impl ScheduleNoticeRepo for FakeNoticeRepo {
    fn notice_card(
        &self,
        _notice: &Notice,
        request: &CardRequest,
    ) -> impl Future<Output = Result<Option<scheduleposter::NoticeCard>, scheduleposter::Error>> + Send
    {
        let mut state = self.state.lock().expect("notice");
        state.card_requests.push(request.clone());
        future::ready(Ok(state.card.clone().map(|card| {
            scheduleposter::NoticeCard {
                schedule: card,
                changed_posts: state.change_posts.clone(),
                revisions: serde_json::json!({}),
            }
        })))
    }

    fn claim_notice(
        &self,
        _lease: Duration,
    ) -> impl Future<Output = Result<Option<Notice>, scheduleposter::Error>> + Send {
        let notice = self.state.lock().expect("notice").notice.take();
        future::ready(Ok(notice))
    }

    fn settle_notice(
        &self,
        _notice: &Notice,
        settlement: Settlement,
    ) -> impl Future<Output = Result<(), scheduleposter::Error>> + Send {
        self.state
            .lock()
            .expect("notice")
            .settled
            .push((settlement.status, settlement.rooms));
        self.state
            .lock()
            .expect("state")
            .absorbs
            .push(settlement.absorb_siblings);
        future::ready(Ok(()))
    }
}

#[derive(Clone)]
struct FakeRooms {
    rooms: Result<Vec<String>, bool>,
}

impl LiveRoomLister for FakeRooms {
    fn live_rooms(
        &self,
        _channel_id: &str,
    ) -> impl Future<Output = Result<Vec<String>, alarmhttp::Error>> + Send {
        let out = match &self.rooms {
            Ok(rooms) => Ok(rooms.clone()),
            Err(_) => Err(alarmhttp::Error::Deadline),
        };
        future::ready(out)
    }
}

fn sample_schedule() -> PublishedSchedule {
    let mut row = Row::new(date!(2026 - 11 - 15), RowStatus::Planned, "src");
    row.start = "21:00".to_owned();
    row.title_ko = "노래 방송".to_owned();
    PublishedSchedule {
        poster_id: 77,
        week: Week::new(date!(2026 - 11 - 14), date!(2026 - 11 - 20)).expect("week"),
        extracted_at: test_now(),
        posted_at: test_now(),
        rows_pending: false,
        rows_day_shift: 0,
        rows: vec![row],
        changes: Vec::new(),
    }
}

fn member(id: i32, channel_id: &str, name: &str, short_ko: &str) -> Member {
    Member {
        id,
        channel_id: channel_id.to_owned(),
        name: name.to_owned(),
        short_korean_name: short_ko.to_owned(),
        ..Member::default()
    }
}

fn group_poster_lookup() -> FakeLookup {
    let m1 = member(1, "UC1", "Fuwawa", "후와와");
    let m2 = member(2, "UC2", "Mococo", "모코코");
    FakeLookup::new(vec![m1.clone(), m2.clone()]).with_group(
        "후와모코",
        Group {
            name: "후와모코".to_owned(),
            members: vec![m1, m2],
        },
    )
}

#[tokio::test]
async fn schedule_poster_handles_single_group_albums_and_text_budget_fallback() {
    let (_db, formatter) = test_formatter().await;
    let mut posters = FakePosters::default();
    posters
        .cards
        .insert("UC1".to_owned(), Some(sample_schedule()));
    posters
        .cards
        .insert("UC2".to_owned(), Some(sample_schedule()));
    let mut renderer = FakeRenderer::default();
    renderer
        .image_by_member
        .insert(1, Ok(Bytes::from_static(b"p1")));
    renderer
        .image_by_member
        .insert(2, Err(ScheduleError::Budget));
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-sp-1");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };

    SchedulePosterHandler::new(
        posters.clone(),
        FakeCollected::default(),
        renderer,
        group_poster_lookup(),
    )
    .execute(&ctx, "후와모코")
    .await
    .expect("group poster");

    assert_eq!(
        posters.seen_requests.lock().expect("req")[0].on,
        date!(2026 - 11 - 14)
    );
    assert_eq!(reply.images().len(), 1);
    assert_eq!(reply.images()[0].content_type.as_deref(), Some("image/png"));
    assert_eq!(reply.text_files().len(), 1);
    assert_eq!(reply.text_files()[0].name, "schedule.txt");
    assert!(reply.text_files()[0].text.contains("노래 방송"));
}

#[tokio::test]
async fn schedule_poster_propagates_text_file_outcome_unknown() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    reply.fail_next_text_file(SendError::OutcomeUnknown("unknown".to_owned()));
    let command_ctx = cmd("room-sp-err");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let mut posters = FakePosters::default();
    posters
        .cards
        .insert("UC1".to_owned(), Some(sample_schedule()));
    let mut renderer = FakeRenderer::default();
    renderer
        .image_by_member
        .insert(1, Err(ScheduleError::Budget));
    let err = SchedulePosterHandler::new(
        posters,
        FakeCollected::default(),
        renderer,
        FakeLookup::new(vec![member(1, "UC1", "Fuwawa", "후와와")]),
    )
    .execute(&ctx, "후와와")
    .await
    .expect_err("text file error propagates");
    assert!(matches!(
        err,
        HandlerError::Send(SendError::OutcomeUnknown(_))
    ));
}

#[tokio::test]
async fn schedule_poster_handles_missing_and_render_failure_without_partial_send() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-sp-2");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let lookup = FakeLookup::new(vec![member(1, "UC1", "Pekora", "페코라")]);
    SchedulePosterHandler::new(
        FakePosters::default(),
        FakeCollected::default(),
        FakeRenderer::default(),
        lookup,
    )
    .execute(&ctx, "페코라")
    .await
    .expect("not found");
    assert_eq!(reply.messages()[0], formatter.schedule_poster_not_found());

    let mut posters = FakePosters::default();
    posters
        .cards
        .insert("UC1".to_owned(), Some(sample_schedule()));
    let mut renderer = FakeRenderer::default();
    renderer
        .image_by_member
        .insert(1, Err(ScheduleError::MissingPage));
    let err = SchedulePosterHandler::new(
        posters,
        FakeCollected::default(),
        renderer,
        FakeLookup::new(vec![member(1, "UC1", "Pekora", "페코라")]),
    )
    .execute(&ctx, "페코라")
    .await
    .expect_err("render err");
    assert!(matches!(err, HandlerError::ScheduleRender(_)));
    assert_eq!(reply.images().len(), 0);
    assert!(format_schedule_text("페코라", &sample_schedule()).contains("페코라 일정표"));
    let _ = ErrorKey::SchedulePosterNeedMemberName;
    let _ = PgError::PoolClosed;
}

#[tokio::test]
async fn notifier_delivers_with_idempotency_and_skips_settlement_on_partial_room_failure() {
    let notice = notice_fixture(42, NoticeKind::Changed, Some(9001));
    let repo = FakeNoticeRepo::default();
    {
        let mut state = repo.state.lock().expect("state");
        state.notice = Some(notice);
        state.change_posts = vec![9001, 9002];
        state.card = Some(sample_schedule());
    }
    let reply = FakeReply::plain();
    reply.fail_room("room-prepare", SendError::Failed("invalid".to_owned()));
    reply.fail_room("room-fail", SendError::OutcomeUnknown("timeout".to_owned()));
    let renderer = FakeRenderer::default();
    let highlights = Arc::clone(&renderer.seen_highlights);
    let notifier = SchedulePosterNotifier::new(NoticeDeps {
        notices: repo.clone(),
        lookup: FakeLookup::new(vec![member(1, "UC1", "Pekora", "페코라")]),
        cards: renderer,
        rooms: FakeRooms {
            rooms: Ok(["room-prepare", "room-fail", "room-ok"]
                .map(str::to_owned)
                .into()),
        },
        sink: reply.clone(),
    });

    let err = notifier.notify_next().await.expect_err("partial failure");
    assert!(err.is_outcome_unknown());
    assert!(!err.to_string().contains("room-fail"));
    assert!(matches!(
        err,
        HandlerError::NoticeRooms {
            failed_rooms: 2,
            ..
        }
    ));
    assert_eq!(repo.state.lock().expect("state").settled.len(), 0);
    assert_eq!(*highlights.lock().expect("hl"), vec![vec![9001, 9002]]);
    assert_eq!(
        reply.sent_messages()[0].reply_identity.as_deref(),
        Some("schedule-notice:42:room-ok")
    );
    assert_eq!(
        reply.images()[0].reply_identity.as_deref(),
        Some("schedule-notice:42:room-ok")
    );
}

#[tokio::test]
async fn notifier_handles_skip_reasons_and_zero_rooms() {
    let repo = FakeNoticeRepo::default();
    {
        let mut state = repo.state.lock().expect("state");
        state.notice = Some(Notice {
            id: 50,
            kind: NoticeKind::Published,
            poster_id: 77,
            channel_id: "UC1".to_owned(),
            post_id: None,
            post_url: None,
            created_at: test_now() - time::Duration::hours(7),
            claimed_at: test_now(),
            lease_until: test_now() + time::Duration::minutes(5),
        });
    }
    let reply = FakeReply::plain();
    let notifier = SchedulePosterNotifier::new(NoticeDeps {
        notices: repo.clone(),
        lookup: FakeLookup::new(vec![member(1, "UC1", "Pekora", "페코라")]),
        cards: FakeRenderer::default(),
        rooms: FakeRooms { rooms: Ok(vec![]) },
        sink: reply.clone(),
    });
    assert!(notifier.notify_next().await.expect("expired skip"));
    assert_eq!(
        repo.state.lock().expect("state").settled,
        vec![(NoticeStatus::Skipped, 0)]
    );

    repo.state.lock().expect("state").notice = Some(Notice {
        id: 51,
        kind: NoticeKind::Published,
        poster_id: 77,
        channel_id: "UC1".to_owned(),
        post_id: None,
        post_url: None,
        created_at: test_now(),
        claimed_at: test_now(),
        lease_until: test_now() + time::Duration::minutes(5),
    });
    repo.state.lock().expect("state").card = Some(sample_schedule());
    assert!(notifier.notify_next().await.expect("zero rooms"));
    assert_eq!(
        repo.state.lock().expect("state").settled[1],
        (NoticeStatus::Sent, 0)
    );
}

#[test]
fn a_changed_notice_headline_links_the_post_source() {
    let mut notice = notice_fixture(63, NoticeKind::Changed, Some(5));
    notice.post_url = Some("https://www.youtube.com/watch?v=VCUUUBdtlG4".to_owned());
    assert_eq!(
        schedule_notice_headline(&notice, "소피아", &sample_schedule()),
        "🔄 소피아 일정이 변경되었습니다.\nhttps://www.youtube.com/watch?v=VCUUUBdtlG4"
    );
}

fn notice_fixture(id: i64, kind: NoticeKind, post_id: Option<i64>) -> Notice {
    Notice {
        id,
        kind,
        poster_id: 77,
        channel_id: "UC1".to_owned(),
        post_id,
        post_url: post_id.map(|id| format!("https://x.com/i/status/{id}")),
        created_at: test_now(),
        claimed_at: test_now(),
        lease_until: test_now() + time::Duration::minutes(5),
    }
}

#[tokio::test]
async fn render_schedule_reply_enforces_deadline_and_expired_budget() {
    let pekora = member(1, "UC1", "Pekora", "페코라");
    let schedule = sample_schedule();
    let target = RenderTarget {
        member: &pekora,
        schedule: &schedule,
        notice_posts: Some(&[]),
        variant_seed: None,
    };
    let slow = FakeRenderer {
        delay: Duration::from_millis(60),
        ..FakeRenderer::default()
    };
    let timed_out = render_schedule_reply(
        &slow,
        target,
        Some(tokio::time::Instant::now() + Duration::from_millis(10)),
    )
    .await;
    assert!(matches!(
        timed_out,
        Err(HandlerError::ScheduleRender(ScheduleError::Timeout))
    ));

    let mut budget_renderer = FakeRenderer::default();
    budget_renderer
        .image_by_member
        .insert(1, Err(ScheduleError::Budget));
    let expired = render_schedule_reply(
        &budget_renderer,
        RenderTarget {
            member: &pekora,
            schedule: &schedule,
            notice_posts: Some(&[]),
            variant_seed: None,
        },
        Some(tokio::time::Instant::now()),
    )
    .await;
    assert!(matches!(
        expired,
        Err(HandlerError::ScheduleRender(ScheduleError::Timeout))
    ));
}

#[test]
fn a_group_album_splits_at_eight_cards_or_over_thirty_mib() {
    assert!(!starts_new_album(7, 29 << 20, 1 << 20));
    assert!(starts_new_album(8, 8 << 20, 1 << 20));
    assert!(starts_new_album(1, 15 << 20, (15 << 20) + 1));
}

fn nine_schedules() -> (FakePosters, FakeLookup) {
    let mut posters = FakePosters::default();
    let members: Vec<_> = (1..=9)
        .map(|id| {
            let channel = format!("UC{id}");
            posters
                .cards
                .insert(channel.clone(), Some(sample_schedule()));
            member(id, &channel, "member", "멤버")
        })
        .collect();
    let lookup = FakeLookup::new(members.clone()).with_group(
        "후와모코",
        Group {
            name: "후와모코".to_owned(),
            members,
        },
    );
    (posters, lookup)
}

#[tokio::test]
async fn schedule_poster_splits_albums_and_validates_empty_or_query_errors() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-sp-split");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let (posters, lookup) = nine_schedules();
    let handler = SchedulePosterHandler::new(
        posters,
        FakeCollected::default(),
        FakeRenderer::default(),
        lookup,
    );
    handler.execute(&ctx, "").await.expect("empty query");
    handler
        .execute(&ctx, "후와모코")
        .await
        .expect("split albums");
    assert_eq!(
        reply.messages()[0],
        formatter.resolve_error(ErrorKey::SchedulePosterNeedMemberName)
    );
    assert_eq!(reply.images().len(), 2);
    assert_eq!(reply.images()[0].images.len(), 8);
    assert_eq!(reply.images()[1].images.len(), 1);

    let failing_posters = FakePosters {
        fail: true,
        ..FakePosters::default()
    };
    SchedulePosterHandler::new(
        failing_posters,
        FakeCollected::default(),
        FakeRenderer::default(),
        group_poster_lookup(),
    )
    .execute(&ctx, "후와모코")
    .await
    .expect("query fail handled");
    assert_eq!(
        reply.messages()[1],
        formatter.resolve_error(ErrorKey::SchedulePosterQueryFailed)
    );
}

#[tokio::test]
async fn notifier_skips_missing_cases_and_sends_shifted_headline_and_text_identity() {
    let repo = FakeNoticeRepo::default();
    let reply = FakeReply::plain();
    let mut renderer = FakeRenderer::default();
    renderer
        .image_by_member
        .insert(1, Err(ScheduleError::Budget));
    let notifier = SchedulePosterNotifier::new(NoticeDeps {
        notices: repo.clone(),
        lookup: FakeLookup::new(vec![member(1, "UC1", "Pekora", "페코라")]),
        cards: renderer,
        rooms: FakeRooms {
            rooms: Ok(vec!["room-text".to_owned()]),
        },
        sink: reply.clone(),
    });
    repo.state.lock().expect("state").notice =
        Some(notice_fixture(60, NoticeKind::Changed, Some(123)));
    notifier.notify_next().await.expect("post_not_applied");
    repo.state.lock().expect("state").notice =
        Some(notice_fixture(61, NoticeKind::Published, None));
    notifier.notify_next().await.expect("poster_unavailable");

    let mut shifted = sample_schedule();
    shifted.rows_day_shift = 1;
    let headline = schedule_notice_headline(
        &notice_fixture(62, NoticeKind::Published, None),
        "페코라",
        &shifted,
    );
    assert!(headline.contains("(11/15 ~ 11/21)"));

    {
        let mut state = repo.state.lock().expect("state");
        state.notice = Some(notice_fixture(62, NoticeKind::Published, None));
        state.card = Some(shifted);
    }
    notifier.notify_next().await.expect("text fallback sent");
    assert_eq!(
        reply.text_files()[0].reply_identity.as_deref(),
        Some("schedule-notice:62:room-text")
    );
}

#[tokio::test]
async fn a_retried_notice_renders_the_day_it_was_created() {
    let repo = FakeNoticeRepo::default();
    {
        let mut state = repo.state.lock().expect("state");
        state.notice = Some(Notice {
            id: 43,
            kind: NoticeKind::Published,
            poster_id: 77,
            channel_id: "UC1".to_owned(),
            post_id: None,
            post_url: None,
            created_at: test_now() + time::Duration::minutes(170),
            claimed_at: test_now() + time::Duration::minutes(190),
            lease_until: test_now() + time::Duration::minutes(195),
        });
        state.card = Some(sample_schedule());
    }
    let notifier = SchedulePosterNotifier::new(NoticeDeps {
        notices: repo.clone(),
        lookup: FakeLookup::new(vec![member(1, "UC1", "Pekora", "페코라")]),
        cards: FakeRenderer::default(),
        rooms: FakeRooms {
            rooms: Ok(vec!["room-ok".to_owned()]),
        },
        sink: FakeReply::plain(),
    });
    notifier.notify_next().await.expect("notice");
    let days: Vec<_> = repo
        .state
        .lock()
        .expect("state")
        .card_requests
        .iter()
        .map(|request| request.on)
        .collect();
    assert_eq!(days, [date!(2026 - 11 - 14)]);
}

#[tokio::test]
async fn a_headline_that_diverged_still_stages_the_card_and_absorbs_nothing() {
    let repo = FakeNoticeRepo::default();
    {
        let mut state = repo.state.lock().expect("state");
        state.notice = Some(notice_fixture(44, NoticeKind::Published, None));
        state.card = Some(sample_schedule());
    }
    let reply = FakeReply::plain();
    reply.fail_next_message(SendError::Diverged("payload diverged".to_owned()));
    let notifier = SchedulePosterNotifier::new(NoticeDeps {
        notices: repo.clone(),
        lookup: FakeLookup::new(vec![member(1, "UC1", "Pekora", "페코라")]),
        cards: FakeRenderer::default(),
        rooms: FakeRooms {
            rooms: Ok(vec!["room-ok".to_owned()]),
        },
        sink: reply.clone(),
    });
    notifier.notify_next().await.expect("notice");
    let staged = reply.images().len() + reply.text_files().len();
    assert_eq!(staged, 1);
    let state = repo.state.lock().expect("state");
    assert_eq!(state.settled, vec![(NoticeStatus::Sent, 1)]);
    assert_eq!(state.absorbs, vec![false]);
}

fn sample_collected(channel_id: &str) -> CollectedSchedule {
    let mut row = Row::new(date!(2026 - 11 - 15), RowStatus::Planned, "src");
    row.start = "21:00".to_owned();
    row.title_ko = "수집 잡담 방송".to_owned();
    CollectedSchedule {
        channel_id: channel_id.to_owned(),
        week: Week::new(date!(2026 - 11 - 09), date!(2026 - 11 - 15)).expect("week"),
        collected_at: test_now(),
        rows: vec![row],
    }
}

const SOPIA_CHANNEL: &str = "UCROQtXcp2loQEmvpe5rhJzQ";
const MELA_CHANNEL: &str = "UC8eitCE9Z6EwUCs-VUi1blg";
const KOYORI_CHANNEL: &str = "UC6eWCld0KwmyHFbAqK3V-Rw";
const ASOBI_UNIT_CHANNEL: &str = "UCAHwWUotyS3l2qBetFDsjgQ";

fn custom_and_plain_lookup() -> FakeLookup {
    FakeLookup::new(vec![
        member(1, SOPIA_CHANNEL, "Sopia", "소피아"),
        member(2, KOYORI_CHANNEL, "Hakui Koyori", "코요리"),
        member(3, MELA_CHANNEL, "Mela", "메라"),
        member(4, "UC1", "Pekora", "페코라"),
        member(5, ASOBI_UNIT_CHANNEL, "ASOBI", "아소비"),
    ])
}

#[tokio::test]
async fn collected_fallback_applies_only_to_the_five_allowed_members_without_confirmed_poster() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-sp-collected");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let mut collected = FakeCollected::default();
    for ch in [
        SOPIA_CHANNEL,
        KOYORI_CHANNEL,
        MELA_CHANNEL,
        "UC1",
        ASOBI_UNIT_CHANNEL,
    ] {
        collected
            .schedules
            .insert(ch.to_owned(), Some(sample_collected(ch)));
    }
    let renderer = FakeRenderer::default();
    let handler = SchedulePosterHandler::new(
        FakePosters::default(),
        collected.clone(),
        renderer.clone(),
        custom_and_plain_lookup(),
    );

    for query in ["소피아", "코요리", "메라"] {
        handler.execute(&ctx, query).await.expect("allowed member");
    }
    assert_eq!(reply.images().len(), 3);
    assert_eq!(
        *renderer.seen_collected.lock().expect("collected"),
        vec![
            SOPIA_CHANNEL.to_owned(),
            KOYORI_CHANNEL.to_owned(),
            MELA_CHANNEL.to_owned(),
        ]
    );
    for query in ["페코라", "아소비"] {
        handler.execute(&ctx, query).await.expect("blocked member");
    }
    assert_eq!(reply.messages().len(), 2);
    assert_eq!(reply.messages()[0], formatter.schedule_poster_not_found());
    assert_eq!(reply.messages()[1], formatter.schedule_poster_not_found());
    assert_eq!(collected.seen_requests.lock().expect("req").len(), 3);
    assert!(collectedschedule::is_fallback_allowed(TSUZURI_CHANNEL));
    assert!(collectedschedule::is_fallback_allowed(KYOKO_CHANNEL));
    assert!(!collectedschedule::is_fallback_allowed(ASOBI_UNIT_CHANNEL));
}

#[tokio::test]
async fn confirmed_poster_takes_precedence_over_collected_fallback() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-sp-confirmed");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let mut posters = FakePosters::default();
    posters
        .cards
        .insert(SOPIA_CHANNEL.to_owned(), Some(sample_schedule()));
    let collected = FakeCollected::default();
    SchedulePosterHandler::new(
        posters,
        collected.clone(),
        FakeRenderer::default(),
        custom_and_plain_lookup(),
    )
    .execute(&ctx, "소피아")
    .await
    .expect("confirmed wins");
    assert!(collected.seen_requests.lock().expect("req").is_empty());
    assert_eq!(reply.images().len(), 1);
}

fn sopia_only_lookup() -> FakeLookup {
    FakeLookup::new(vec![member(1, SOPIA_CHANNEL, "Sopia", "소피아")])
}

#[tokio::test]
async fn collected_fallback_handles_budget_text() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-sp-collected-budget");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let mut collected = FakeCollected::default();
    collected.schedules.insert(
        SOPIA_CHANNEL.to_owned(),
        Some(sample_collected(SOPIA_CHANNEL)),
    );
    let mut renderer = FakeRenderer::default();
    renderer
        .image_by_member
        .insert(1, Err(ScheduleError::Budget));
    SchedulePosterHandler::new(
        FakePosters::default(),
        collected,
        renderer,
        sopia_only_lookup(),
    )
    .execute(&ctx, "소피아")
    .await
    .expect("budget text fallback");
    assert_eq!(reply.text_files().len(), 1);
    assert!(reply.text_files()[0].text.contains("소피아 수집 일정"));
    assert!(
        format_collected_schedule_text("소피아", &sample_collected(SOPIA_CHANNEL))
            .contains("확정 스케쥴표 미등록")
    );
}

#[tokio::test]
async fn collected_fallback_handles_empty_and_query_error() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-sp-collected-edge");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    SchedulePosterHandler::new(
        FakePosters::default(),
        FakeCollected::default(),
        FakeRenderer::default(),
        sopia_only_lookup(),
    )
    .execute(&ctx, "소피아")
    .await
    .expect("empty collected");
    assert_eq!(reply.messages()[0], formatter.schedule_poster_not_found());

    let failing = FakeCollected {
        fail: true,
        ..FakeCollected::default()
    };
    SchedulePosterHandler::new(
        FakePosters::default(),
        failing,
        FakeRenderer::default(),
        sopia_only_lookup(),
    )
    .execute(&ctx, "소피아")
    .await
    .expect("error handled");
    assert_eq!(
        reply.messages()[1],
        formatter.resolve_error(ErrorKey::SchedulePosterQueryFailed)
    );
}

const TSUZURI_CHANNEL: &str = "UCy9mgxB8pn2C4aNK_MPthDQ";
const KYOKO_CHANNEL: &str = "UCSjQDxud2HkAO2DVD3lwxmw";

fn mixed_group_lookup() -> FakeLookup {
    let members = vec![
        member(1, TSUZURI_CHANNEL, "Tsuzuri", "츠즈리"),
        member(2, SOPIA_CHANNEL, "Sopia", "소피아"),
        member(3, KYOKO_CHANNEL, "Kyoko", "쿄코"),
        member(4, "UC1", "Pekora", "페코라"),
    ];
    FakeLookup::new(members.clone()).with_group(
        "믹스그룹",
        Group {
            name: "믹스그룹".to_owned(),
            members,
        },
    )
}

fn mixed_group_deps() -> (FakePosters, FakeCollected, FakeRenderer) {
    let mut posters = FakePosters::default();
    posters
        .cards
        .insert(TSUZURI_CHANNEL.to_owned(), Some(sample_schedule()));
    let mut collected = FakeCollected::default();
    collected.schedules.insert(
        SOPIA_CHANNEL.to_owned(),
        Some(sample_collected(SOPIA_CHANNEL)),
    );
    collected
        .schedules
        .insert("UC1".to_owned(), Some(sample_collected("UC1")));
    let mut renderer = FakeRenderer::default();
    renderer
        .image_by_member
        .insert(1, Ok(Bytes::from_static(b"confirmed-tsuzuri")));
    renderer
        .image_by_member
        .insert(2, Ok(Bytes::from_static(b"collected-sopia")));
    (posters, collected, renderer)
}

#[tokio::test]
async fn schedule_poster_group_mixes_confirmed_collected_empty_and_plain_members() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-sp-mixed-group");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let (posters, collected, renderer) = mixed_group_deps();
    SchedulePosterHandler::new(
        posters,
        collected.clone(),
        renderer.clone(),
        mixed_group_lookup(),
    )
    .execute(&ctx, "믹스그룹")
    .await
    .expect("mixed group");

    assert_eq!(reply.images().len(), 1);
    assert_eq!(
        reply.images()[0].images,
        vec![b"confirmed-tsuzuri".to_vec(), b"collected-sopia".to_vec()]
    );
    let queried: Vec<_> = collected
        .seen_requests
        .lock()
        .expect("req")
        .iter()
        .map(|req| req.channel_id.clone())
        .collect();
    assert_eq!(
        queried,
        vec![SOPIA_CHANNEL.to_owned(), KYOKO_CHANNEL.to_owned()]
    );
    assert_eq!(
        *renderer.seen_collected.lock().expect("collected"),
        vec![SOPIA_CHANNEL.to_owned()]
    );
}
