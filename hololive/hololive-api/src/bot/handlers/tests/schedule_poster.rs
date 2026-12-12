use std::collections::HashMap;
use std::future::{self, Future};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use hololive_render::schedulecard::Template;
use hololive_shared::member::Member;
use hololive_shared::postgres::Error as PgError;
use time::macros::date;

use super::{FakeLookup, FakeReply, cmd, test_formatter, test_now};
use crate::alarmhttp;
use crate::bot::handlers::schedule_poster::{RenderTarget, render_schedule_reply};
use crate::bot::handlers::schedule_poster_notice::schedule_notice_headline;
use crate::bot::handlers::schedule_poster_text::format_schedule_text;
use crate::bot::handlers::{
    DispatchContext, HandlerError, LiveRoomLister, NoticeDeps, ScheduleCardRenderer,
    ScheduleNoticeRepo, SchedulePosterHandler, SchedulePosterNotifier, SchedulePosterReader,
    SendError,
};
use crate::bot::matcher::Group;
use crate::bot::messaging::ErrorKey;
use crate::bot::render::{ScheduleError, ScheduleRequest};
use crate::scheduleposter::{
    self, Card, CardRequest, Notice, NoticeKind, NoticeStatus, PublishedSchedule, Row, RowStatus,
    Settlement, Week,
};

#[derive(Clone, Default)]
struct FakePosters {
    cards: HashMap<i32, Option<Card>>,
    fail: bool,
    seen_requests: Arc<Mutex<Vec<CardRequest>>>,
}

impl SchedulePosterReader for FakePosters {
    fn published_member_rows(
        &self,
        request: &CardRequest,
    ) -> impl Future<Output = Result<Option<Card>, scheduleposter::Error>> + Send {
        self.seen_requests
            .lock()
            .expect("requests")
            .push(request.clone());
        let out = if self.fail {
            Err(scheduleposter::Error::NotFound)
        } else {
            Ok(self.cards.get(&request.member_id).cloned().flatten())
        };
        future::ready(out)
    }
}

type MemberPages = HashMap<i32, Result<Vec<Bytes>, ScheduleError>>;
type SeenHighlights = Arc<Mutex<Vec<Vec<i64>>>>;

#[derive(Clone)]
struct FakeRenderer {
    pages_by_member: MemberPages,
    seen_highlights: SeenHighlights,
    delay: Duration,
}

impl Default for FakeRenderer {
    fn default() -> Self {
        Self {
            pages_by_member: HashMap::new(),
            seen_highlights: Arc::new(Mutex::new(Vec::new())),
            delay: Duration::ZERO,
        }
    }
}

impl ScheduleCardRenderer for FakeRenderer {
    async fn render_schedule(
        &self,
        request: ScheduleRequest<'_>,
    ) -> Result<Vec<Bytes>, ScheduleError> {
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        self.pages_by_member
            .get(&request.member.id)
            .cloned()
            .unwrap_or_else(|| Ok(vec![Bytes::from_static(b"page")]))
    }

    fn render_changes(
        &self,
        request: ScheduleRequest<'_>,
        post_ids: &[i64],
    ) -> impl Future<Output = Result<Vec<Bytes>, ScheduleError>> + Send {
        self.seen_highlights
            .lock()
            .expect("highlights")
            .push(post_ids.to_vec());
        self.render_schedule(request)
    }
}

#[derive(Clone, Default)]
struct FakeNoticeState {
    notice: Option<Notice>,
    change_posts: Vec<i64>,
    card: Option<Card>,
    settled: Vec<(NoticeStatus, i32)>,
    absorbs: Vec<bool>,
    card_requests: Vec<CardRequest>,
}

#[derive(Clone, Default)]
struct FakeNoticeRepo {
    state: Arc<Mutex<FakeNoticeState>>,
}

impl ScheduleNoticeRepo for FakeNoticeRepo {
    async fn notice_card(
        &self,
        notice: &Notice,
        request: &CardRequest,
    ) -> Result<Option<scheduleposter::NoticeCard>, scheduleposter::Error> {
        let changed_posts = self.notice_change_posts(notice).await?;
        Ok(self
            .member_poster_rows(notice.poster_id, request)
            .await?
            .map(|card| scheduleposter::NoticeCard {
                card,
                changed_posts,
                revisions: serde_json::json!({}),
            }))
    }

    fn claim_notice(
        &self,
        _lease: Duration,
    ) -> impl Future<Output = Result<Option<Notice>, scheduleposter::Error>> + Send {
        let notice = self.state.lock().expect("notice").notice.take();
        future::ready(Ok(notice))
    }

    fn notice_change_posts(
        &self,
        _notice: &Notice,
    ) -> impl Future<Output = Result<Vec<i64>, scheduleposter::Error>> + Send {
        future::ready(Ok(self.state.lock().expect("notice").change_posts.clone()))
    }

    fn member_poster_rows(
        &self,
        _poster_id: i64,
        request: &CardRequest,
    ) -> impl Future<Output = Result<Option<Card>, scheduleposter::Error>> + Send {
        let mut state = self.state.lock().expect("notice");
        state.card_requests.push(request.clone());
        future::ready(Ok(state.card.clone()))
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

fn sample_card() -> Card {
    Card {
        schedule: sample_schedule(),
        template: Template::Classic,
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
    posters.cards.insert(1, Some(sample_card()));
    posters.cards.insert(2, Some(sample_card()));
    let mut renderer = FakeRenderer::default();
    renderer
        .pages_by_member
        .insert(1, Ok(vec![Bytes::from_static(b"p1")]));
    renderer
        .pages_by_member
        .insert(2, Err(ScheduleError::Budget));
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-sp-1");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };

    SchedulePosterHandler::new(posters.clone(), renderer, group_poster_lookup())
        .execute(&ctx, "후와모코")
        .await
        .expect("group poster");

    assert_eq!(
        posters.seen_requests.lock().expect("req")[0].on,
        date!(2026 - 11 - 14)
    );
    assert_eq!(reply.images().len(), 1);
    assert_eq!(
        reply.images()[0].content_type.as_deref(),
        Some("image/jpeg")
    );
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
    posters.cards.insert(1, Some(sample_card()));
    let mut renderer = FakeRenderer::default();
    renderer
        .pages_by_member
        .insert(1, Err(ScheduleError::Budget));
    let err = SchedulePosterHandler::new(
        posters,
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
    SchedulePosterHandler::new(FakePosters::default(), FakeRenderer::default(), lookup)
        .execute(&ctx, "페코라")
        .await
        .expect("not found");
    assert_eq!(reply.messages()[0], formatter.schedule_poster_not_found());

    let mut posters = FakePosters::default();
    posters.cards.insert(1, Some(sample_card()));
    let mut renderer = FakeRenderer::default();
    renderer
        .pages_by_member
        .insert(1, Err(ScheduleError::MissingPage));
    let err = SchedulePosterHandler::new(
        posters,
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
    let notice = Notice {
        id: 42,
        kind: NoticeKind::Changed,
        poster_id: 77,
        channel_id: "UC1".to_owned(),
        post_id: Some(9001),
        post_url: Some("https://x.com/i/status/9001".to_owned()),
        created_at: test_now(),
        claimed_at: test_now(),
        lease_until: test_now() + time::Duration::minutes(5),
    };
    let repo = FakeNoticeRepo::default();
    {
        let mut state = repo.state.lock().expect("state");
        state.notice = Some(notice);
        state.change_posts = vec![9001, 9002];
        state.card = Some(sample_card());
    }
    let reply = FakeReply::plain();
    reply.fail_room("room-fail", SendError::OutcomeUnknown("timeout".to_owned()));
    let renderer = FakeRenderer::default();
    let highlights = Arc::clone(&renderer.seen_highlights);
    let notifier = SchedulePosterNotifier::new(NoticeDeps {
        notices: repo.clone(),
        lookup: FakeLookup::new(vec![member(1, "UC1", "Pekora", "페코라")]),
        cards: renderer,
        rooms: FakeRooms {
            rooms: Ok(vec!["room-ok".to_owned(), "room-fail".to_owned()]),
        },
        sink: reply.clone(),
    });

    let err = notifier.notify_next().await.expect_err("partial failure");
    assert!(matches!(err, HandlerError::NoticeDelivery(msg) if !msg.contains("room-fail")));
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
    repo.state.lock().expect("state").card = Some(sample_card());
    assert!(notifier.notify_next().await.expect("zero rooms"));
    assert_eq!(
        repo.state.lock().expect("state").settled[1],
        (NoticeStatus::Sent, 0)
    );
}

#[test]
fn a_changed_notice_headline_links_the_post_source() {
    let mut notice = notice_for_skip(63, NoticeKind::Changed, Some(5));
    notice.post_url = Some("https://www.youtube.com/watch?v=VCUUUBdtlG4".to_owned());
    assert_eq!(
        schedule_notice_headline(&notice, "소피아", &sample_schedule()),
        "🔄 소피아 일정이 변경되었습니다.\nhttps://www.youtube.com/watch?v=VCUUUBdtlG4"
    );
}

fn notice_for_skip(id: i64, kind: NoticeKind, post_id: Option<i64>) -> Notice {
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
        template: Template::Classic,
        changed_posts: &[],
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
        .pages_by_member
        .insert(1, Err(ScheduleError::Budget));
    let expired = render_schedule_reply(
        &budget_renderer,
        RenderTarget {
            member: &pekora,
            schedule: &schedule,
            template: Template::Orbit,
            changed_posts: &[],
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
    let mut posters = FakePosters::default();
    posters.cards.insert(1, Some(sample_card()));
    posters.cards.insert(2, Some(sample_card()));
    let mut renderer = FakeRenderer::default();
    renderer
        .pages_by_member
        .insert(1, Ok(vec![Bytes::from(vec![b'a'; 64]); 6]));
    renderer
        .pages_by_member
        .insert(2, Ok(vec![Bytes::from(vec![b'b'; 64]); 6]));
    let handler = SchedulePosterHandler::new(posters, renderer, group_poster_lookup());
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
    assert_eq!(reply.images()[0].images.len(), 6);
    assert_eq!(reply.images()[1].images.len(), 6);

    let failing_posters = FakePosters {
        fail: true,
        ..FakePosters::default()
    };
    SchedulePosterHandler::new(
        failing_posters,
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
        .pages_by_member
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
        Some(notice_for_skip(60, NoticeKind::Changed, Some(123)));
    notifier.notify_next().await.expect("post_not_applied");
    repo.state.lock().expect("state").notice =
        Some(notice_for_skip(61, NoticeKind::Published, None));
    notifier.notify_next().await.expect("poster_unavailable");

    let mut shifted = sample_schedule();
    shifted.rows_day_shift = 1;
    let headline = schedule_notice_headline(
        &notice_for_skip(62, NoticeKind::Published, None),
        "페코라",
        &shifted,
    );
    assert!(headline.contains("(11/15 ~ 11/21)"));

    {
        let mut state = repo.state.lock().expect("state");
        state.notice = Some(notice_for_skip(62, NoticeKind::Published, None));
        state.card = Some(Card {
            schedule: shifted,
            template: Template::Classic,
        });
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
        state.card = Some(sample_card());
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
        state.notice = Some(notice_for_skip(44, NoticeKind::Published, None));
        state.card = Some(sample_card());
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
