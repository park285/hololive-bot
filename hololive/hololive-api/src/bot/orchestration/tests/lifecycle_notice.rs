use std::collections::{HashMap, VecDeque};
use std::future::{self, Future};
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use hololive_render::schedulecard::Template;
use hololive_shared::member::{self, Member, Roster};
use hololive_shared::valkey::Error as ValkeyError;
use iris_client::Error as IrisError;
use tempfile::tempdir;
use time::macros::{date, datetime};
use tokio_util::sync::CancellationToken;

use super::support::{FakeRoomDir, MemoryOutbox, StubService};
use crate::alarmhttp;
use crate::bot::durability::{
    Error as DurabilityError, Invalid, ReplyInsertOutcome, ReplyOutboxEntry, ReplyOutboxRepository,
    ReplyPolicy, Store,
};
use crate::bot::handlers::{
    LiveRoomLister, MemberLookup, NoticeDeps, ScheduleCardRenderer, ScheduleNoticeRepo,
    SchedulePosterNotifier,
};
use crate::bot::matcher::{Group, Lookup};
use crate::bot::orchestration::lifecycle::{
    BotLifecycle, IrisReady, LifecycleConfig, LifecycleError, ReadyCache,
};
use crate::bot::orchestration::notice_runner::NoticeRunner;
use crate::bot::orchestration::transport::{NoticeReplySink, OutboxTransport, ReplyOutboxWriter};
use crate::bot::render::{ScheduleError, ScheduleRequest};
use crate::scheduleposter::{
    self, Card, CardRequest, Notice, NoticeKind, PublishedSchedule, Row, RowStatus, Settlement,
    Week,
};

type NoticeQueue = Mutex<VecDeque<Result<Option<Notice>, scheduleposter::Error>>>;

struct StubValkey(bool);

impl ReadyCache for StubValkey {
    fn ping(&self) -> impl Future<Output = Result<(), ValkeyError>> + Send {
        future::ready(if self.0 {
            Ok(())
        } else {
            Err(ValkeyError::NotReady)
        })
    }
}

struct StubIris {
    attempts_to_ready: Option<usize>,
    calls: AtomicUsize,
}

impl IrisReady for StubIris {
    fn ping(&self) -> impl Future<Output = Result<(), IrisError>> + Send {
        let count = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        future::ready(match self.attempts_to_ready {
            Some(target) if count >= target => Ok(()),
            _ => Err(IrisError::invalid_input("not ready")),
        })
    }
}

fn fast_config() -> LifecycleConfig {
    LifecycleConfig {
        valkey_timeout: Duration::from_millis(50),
        iris_wait_timeout: Duration::from_millis(80),
        iris_ping_interval: Duration::from_millis(10),
        iris_ping_timeout: Duration::from_millis(20),
    }
}

#[tokio::test]
async fn lifecycle_fails_fast_on_valkey_and_warns_through_iris_timeout() {
    let failing = BotLifecycle::with_config(
        StubValkey(false),
        StubIris {
            attempts_to_ready: Some(1),
            calls: AtomicUsize::new(0),
        },
        "http://iris",
        fast_config(),
    );
    let token = CancellationToken::new();
    let err = failing
        .start(&token)
        .await
        .expect_err("valkey fail must be fatal");
    assert!(matches!(err, LifecycleError::ValkeyNotReady(_)));

    let tolerant = BotLifecycle::with_config(
        StubValkey(true),
        StubIris {
            attempts_to_ready: None,
            calls: AtomicUsize::new(0),
        },
        "http://iris",
        fast_config(),
    );
    let token = CancellationToken::new();
    let cancel = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        cancel.cancel();
    });
    tolerant
        .start(&token)
        .await
        .expect("iris timeout must warn and continue until cancelled");
}

struct ScriptedNotices(NoticeQueue);

impl ScheduleNoticeRepo for ScriptedNotices {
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
        future::ready(
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front()
                .unwrap_or(Ok(None)),
        )
    }

    fn notice_change_posts(
        &self,
        _n: &Notice,
    ) -> impl Future<Output = Result<Vec<i64>, scheduleposter::Error>> + Send {
        future::ready(Ok(Vec::new()))
    }

    fn settle_notice(
        &self,
        _n: &Notice,
        _settlement: Settlement,
    ) -> impl Future<Output = Result<(), scheduleposter::Error>> + Send {
        future::ready(Ok(()))
    }

    fn member_poster_rows(
        &self,
        _poster_id: i64,
        _request: &CardRequest,
    ) -> impl Future<Output = Result<Option<Card>, scheduleposter::Error>> + Send {
        future::ready(Ok(None))
    }
}

#[tokio::test]
async fn notice_runner_drains_and_stops_on_cancellation() {
    let outbox = Arc::new(MemoryOutbox::default());
    let transport = Arc::new(OutboxTransport::new(outbox, None::<FakeRoomDir>, false));
    let notifier = SchedulePosterNotifier::new(NoticeDeps {
        notices: ScriptedNotices(Mutex::new(VecDeque::from([Ok(None)]))),
        lookup: StubService::default(),
        cards: StubService::default(),
        rooms: StubService::default(),
        sink: NoticeReplySink::new(transport),
    });
    let runner = NoticeRunner::with_interval(notifier, Duration::from_secs(60));
    let shutdown = CancellationToken::new();
    let trigger = shutdown.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        trigger.cancel();
    });
    runner.run(&shutdown).await;
}

struct StalledNotices;

impl ScheduleNoticeRepo for StalledNotices {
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
        future::pending()
    }

    fn notice_change_posts(
        &self,
        _n: &Notice,
    ) -> impl Future<Output = Result<Vec<i64>, scheduleposter::Error>> + Send {
        future::ready(Ok(Vec::new()))
    }

    fn settle_notice(
        &self,
        _n: &Notice,
        _settlement: Settlement,
    ) -> impl Future<Output = Result<(), scheduleposter::Error>> + Send {
        future::ready(Ok(()))
    }

    fn member_poster_rows(
        &self,
        _poster_id: i64,
        _request: &CardRequest,
    ) -> impl Future<Output = Result<Option<Card>, scheduleposter::Error>> + Send {
        future::ready(Ok(None))
    }
}

#[tokio::test]
async fn notice_runner_stops_on_cancellation_during_a_notice() {
    let outbox = Arc::new(MemoryOutbox::default());
    let transport = Arc::new(OutboxTransport::new(outbox, None::<FakeRoomDir>, false));
    let notifier = SchedulePosterNotifier::new(NoticeDeps {
        notices: StalledNotices,
        lookup: StubService::default(),
        cards: StubService::default(),
        rooms: StubService::default(),
        sink: NoticeReplySink::new(transport),
    });
    let runner = NoticeRunner::with_interval(notifier, Duration::from_millis(1));
    let shutdown = CancellationToken::new();
    let trigger = shutdown.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        trigger.cancel();
    });
    tokio::time::timeout(Duration::from_secs(2), runner.run(&shutdown))
        .await
        .expect("runner stops while a notice is in flight");
}

type OutcomeLog = Mutex<Vec<(String, u64, ReplyInsertOutcome)>>;

struct FailOnceOutboxWriter {
    repo: ReplyOutboxRepository,
    fail_room: Mutex<Option<String>>,
    outcomes: OutcomeLog,
}

impl ReplyOutboxWriter for Arc<FailOnceOutboxWriter> {
    async fn record_reply(
        &self,
        entry: &ReplyOutboxEntry,
    ) -> Result<ReplyInsertOutcome, DurabilityError> {
        let should_fail = {
            let mut target = self
                .fail_room
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            target.as_deref() == Some(entry.room_id.as_str()) && target.take().is_some()
        };
        if should_fail {
            return Err(DurabilityError::InvalidArgument(Invalid::EmptyPayload));
        }
        let outcome = self.repo.record_reply(entry).await?;
        self.outcomes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((entry.room_id.clone(), entry.ordinal, outcome));
        Ok(outcome)
    }
}

type SettledLog = Mutex<Vec<(i64, Settlement)>>;

struct RetryNotices {
    queue: NoticeQueue,
    settled: SettledLog,
    changed_posts: Vec<i64>,
    card: Card,
}

impl ScheduleNoticeRepo for RetryNotices {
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
        future::ready(
            self.queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front()
                .unwrap_or(Ok(None)),
        )
    }

    fn notice_change_posts(
        &self,
        _n: &Notice,
    ) -> impl Future<Output = Result<Vec<i64>, scheduleposter::Error>> + Send {
        future::ready(Ok(self.changed_posts.clone()))
    }

    fn settle_notice(
        &self,
        notice: &Notice,
        settlement: Settlement,
    ) -> impl Future<Output = Result<(), scheduleposter::Error>> + Send {
        self.settled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((notice.id, settlement));
        future::ready(Ok(()))
    }

    fn member_poster_rows(
        &self,
        _poster_id: i64,
        _request: &CardRequest,
    ) -> impl Future<Output = Result<Option<Card>, scheduleposter::Error>> + Send {
        future::ready(Ok(Some(self.card.clone())))
    }
}

impl ScheduleNoticeRepo for Arc<RetryNotices> {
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
        lease: Duration,
    ) -> impl Future<Output = Result<Option<Notice>, scheduleposter::Error>> + Send {
        (**self).claim_notice(lease)
    }

    fn notice_change_posts(
        &self,
        notice: &Notice,
    ) -> impl Future<Output = Result<Vec<i64>, scheduleposter::Error>> + Send {
        (**self).notice_change_posts(notice)
    }

    fn settle_notice(
        &self,
        notice: &Notice,
        settlement: Settlement,
    ) -> impl Future<Output = Result<(), scheduleposter::Error>> + Send {
        (**self).settle_notice(notice, settlement)
    }

    fn member_poster_rows(
        &self,
        poster_id: i64,
        request: &CardRequest,
    ) -> impl Future<Output = Result<Option<Card>, scheduleposter::Error>> + Send {
        (**self).member_poster_rows(poster_id, request)
    }
}

struct FixedMember(Member);

impl MemberLookup for FixedMember {
    fn find_member_profile(
        &self,
        _query: &str,
    ) -> impl Future<Output = Result<Lookup<Member>, member::Error>> + Send {
        future::ready(Ok(Lookup::NotFound))
    }

    fn member_by_channel_id(
        &self,
        _channel_id: &str,
    ) -> impl Future<Output = Result<Option<Member>, member::Error>> + Send {
        future::ready(Ok(Some(self.0.clone())))
    }

    fn find_group(
        &self,
        _query: &str,
    ) -> impl Future<Output = Result<Option<Group>, member::Error>> + Send {
        future::ready(Ok(None))
    }

    fn member_display_names(
        &self,
        _channel_ids: &[String],
    ) -> impl Future<Output = Result<HashMap<String, String>, member::Error>> + Send {
        future::ready(Ok(HashMap::new()))
    }

    fn roster(&self) -> impl Future<Output = Result<Arc<Roster>, member::Error>> + Send {
        future::ready(Ok(Arc::new(Roster::default())))
    }
}

#[derive(Default)]
struct SeededCards {
    seeds: Mutex<Vec<Option<u64>>>,
}

impl ScheduleCardRenderer for SeededCards {
    fn render_schedule(
        &self,
        request: ScheduleRequest<'_>,
    ) -> impl Future<Output = Result<Vec<Bytes>, ScheduleError>> + Send {
        let seed = request.variant_seed;
        self.seeds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(seed);
        future::ready(Ok(vec![Bytes::from(
            format!("card-seed:{}", seed.unwrap_or(0)).into_bytes(),
        )]))
    }

    fn render_changes(
        &self,
        request: ScheduleRequest<'_>,
        _post_ids: &[i64],
    ) -> impl Future<Output = Result<Vec<Bytes>, ScheduleError>> + Send {
        self.render_schedule(request)
    }
}

impl ScheduleCardRenderer for Arc<SeededCards> {
    fn render_schedule(
        &self,
        request: ScheduleRequest<'_>,
    ) -> impl Future<Output = Result<Vec<Bytes>, ScheduleError>> + Send {
        (**self).render_schedule(request)
    }

    fn render_changes(
        &self,
        request: ScheduleRequest<'_>,
        post_ids: &[i64],
    ) -> impl Future<Output = Result<Vec<Bytes>, ScheduleError>> + Send {
        (**self).render_changes(request, post_ids)
    }
}

struct StaticRooms(Vec<String>);

impl LiveRoomLister for StaticRooms {
    fn live_rooms(
        &self,
        _channel_id: &str,
    ) -> impl Future<Output = Result<Vec<String>, alarmhttp::Error>> + Send {
        future::ready(Ok(self.0.clone()))
    }
}

fn sample_changed_notice() -> (Notice, Member, Card) {
    let now = datetime!(2026 - 11 - 14 12:00:00 UTC);
    let notice = Notice {
        id: 42,
        kind: NoticeKind::Changed,
        poster_id: 9,
        channel_id: "UC-7".to_owned(),
        post_id: Some(77),
        post_url: Some("https://x.com/i/status/77".to_owned()),
        created_at: now,
        claimed_at: now,
        lease_until: now + time::Duration::minutes(5),
    };
    let member = Member {
        id: 7,
        channel_id: "UC-7".to_owned(),
        name: "Pekora".to_owned(),
        ..Member::default()
    };
    let mut row = Row::new(date!(2026 - 11 - 09), RowStatus::Planned, "stream");
    row.ordinal = 1;
    row.start = "21:00".to_owned();
    let card = Card {
        schedule: PublishedSchedule {
            poster_id: 9,
            week: Week::new(date!(2026 - 11 - 09), date!(2026 - 11 - 15)).expect("week"),
            extracted_at: now,
            posted_at: now,
            rows_day_shift: 0,
            rows_pending: false,
            rows: vec![row],
            changes: Vec::new(),
        },
        template: Template::Classic,
    };
    (notice, member, card)
}

async fn retry_test_store() -> (tempfile::TempDir, Store, ReplyOutboxRepository) {
    let dir = tempdir().expect("tempdir");
    let store = Store::open(dir.path().join("durable").join("bot.sqlite"))
        .await
        .expect("open store");
    let policy = ReplyPolicy::new(
        NonZeroU32::new(5).expect("nonzero"),
        Duration::from_hours(144),
    )
    .expect("policy");
    let repo = ReplyOutboxRepository::new(store.clone(), policy);
    (dir, store, repo)
}

fn expected_retry_outcomes() -> Vec<(String, u64, ReplyInsertOutcome)> {
    vec![
        ("room-1".to_owned(), 0, ReplyInsertOutcome::Inserted),
        ("room-1".to_owned(), 1, ReplyInsertOutcome::Inserted),
        ("room-1".to_owned(), 0, ReplyInsertOutcome::AlreadyRecorded),
        ("room-1".to_owned(), 1, ReplyInsertOutcome::AlreadyRecorded),
        ("room-2".to_owned(), 0, ReplyInsertOutcome::Inserted),
        ("room-2".to_owned(), 1, ReplyInsertOutcome::Inserted),
    ]
}

#[tokio::test]
async fn schedule_poster_notice_retry_dedupes_sent_room_without_payload_divergence() {
    let (_dir, store, repo) = retry_test_store().await;
    let writer = Arc::new(FailOnceOutboxWriter {
        repo: repo.clone(),
        fail_room: Mutex::new(Some("room-2".to_owned())),
        outcomes: Mutex::new(Vec::new()),
    });
    let (notice, member, card) = sample_changed_notice();
    let notices = Arc::new(RetryNotices {
        queue: Mutex::new(VecDeque::from([Ok(Some(notice.clone())), Ok(Some(notice))])),
        settled: Mutex::new(Vec::new()),
        changed_posts: vec![77],
        card,
    });
    let cards = Arc::new(SeededCards::default());
    let sink = NoticeReplySink::new(Arc::new(OutboxTransport::new(
        Arc::clone(&writer),
        None::<FakeRoomDir>,
        false,
    )));
    let notifier = SchedulePosterNotifier::new(NoticeDeps {
        notices: Arc::clone(&notices),
        lookup: FixedMember(member),
        cards: Arc::clone(&cards),
        rooms: StaticRooms(vec!["room-1".to_owned(), "room-2".to_owned()]),
        sink,
    });
    assert!(notifier.notify_next().await.is_err());
    assert_eq!(repo.ready_snapshot().await.expect("snap1").depth, 1);
    assert!(notifier.notify_next().await.expect("retry succeeds"));
    assert_eq!(repo.ready_snapshot().await.expect("snap2").depth, 2);
    store.close().await.expect("close");
    let outcomes = writer
        .outcomes
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    assert_eq!(*outcomes, expected_retry_outcomes());
    let settled = notices
        .settled
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    assert_eq!(
        *settled,
        vec![(42, expected_notice_settlement(&notices, true))]
    );
    let seeds = cards.seeds.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(*seeds, vec![Some(42), Some(42)]);
}

#[derive(Default)]
struct VaryingCards(AtomicUsize);

impl ScheduleCardRenderer for Arc<VaryingCards> {
    fn render_schedule(
        &self,
        _request: ScheduleRequest<'_>,
    ) -> impl Future<Output = Result<Vec<Bytes>, ScheduleError>> + Send {
        let version = self.0.fetch_add(1, Ordering::SeqCst);
        future::ready(Ok(vec![Bytes::from(
            format!("card-v{version}").into_bytes(),
        )]))
    }

    fn render_changes(
        &self,
        request: ScheduleRequest<'_>,
        _post_ids: &[i64],
    ) -> impl Future<Output = Result<Vec<Bytes>, ScheduleError>> + Send {
        self.render_schedule(request)
    }
}

#[tokio::test]
async fn a_retry_that_renders_a_different_card_keeps_the_staged_rooms_and_absorbs_nothing() {
    let (_dir, store, repo) = retry_test_store().await;
    let writer = Arc::new(FailOnceOutboxWriter {
        repo: repo.clone(),
        fail_room: Mutex::new(Some("room-2".to_owned())),
        outcomes: Mutex::new(Vec::new()),
    });
    let (notice, member, card) = sample_changed_notice();
    let notices = Arc::new(RetryNotices {
        queue: Mutex::new(VecDeque::from([Ok(Some(notice.clone())), Ok(Some(notice))])),
        settled: Mutex::new(Vec::new()),
        changed_posts: vec![77],
        card,
    });
    let notifier = SchedulePosterNotifier::new(NoticeDeps {
        notices: Arc::clone(&notices),
        lookup: FixedMember(member),
        cards: Arc::new(VaryingCards::default()),
        rooms: StaticRooms(vec!["room-1".to_owned(), "room-2".to_owned()]),
        sink: NoticeReplySink::new(Arc::new(OutboxTransport::new(
            Arc::clone(&writer),
            None::<FakeRoomDir>,
            false,
        ))),
    });
    assert!(notifier.notify_next().await.is_err());
    assert!(
        notifier
            .notify_next()
            .await
            .expect("a retry with a newer card settles")
    );
    assert_eq!(repo.ready_snapshot().await.expect("snapshot").depth, 2);
    store.close().await.expect("close");
    let outcomes = writer
        .outcomes
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    assert_eq!(
        outcomes[3],
        ("room-1".to_owned(), 1, ReplyInsertOutcome::PayloadDiverged)
    );
    let settled = notices
        .settled
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    assert_eq!(
        *settled,
        vec![(42, expected_notice_settlement(&notices, false))]
    );
}

struct CountingNotices(AtomicUsize);

impl ScheduleNoticeRepo for CountingNotices {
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
        self.0.fetch_add(1, Ordering::SeqCst);
        future::ready(Ok(None))
    }

    fn notice_change_posts(
        &self,
        _n: &Notice,
    ) -> impl Future<Output = Result<Vec<i64>, scheduleposter::Error>> + Send {
        future::ready(Ok(Vec::new()))
    }

    fn settle_notice(
        &self,
        _n: &Notice,
        _settlement: Settlement,
    ) -> impl Future<Output = Result<(), scheduleposter::Error>> + Send {
        future::ready(Ok(()))
    }

    fn member_poster_rows(
        &self,
        _poster_id: i64,
        _request: &CardRequest,
    ) -> impl Future<Output = Result<Option<Card>, scheduleposter::Error>> + Send {
        future::ready(Ok(None))
    }
}

impl ScheduleNoticeRepo for Arc<CountingNotices> {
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
        lease: Duration,
    ) -> impl Future<Output = Result<Option<Notice>, scheduleposter::Error>> + Send {
        (**self).claim_notice(lease)
    }

    fn notice_change_posts(
        &self,
        notice: &Notice,
    ) -> impl Future<Output = Result<Vec<i64>, scheduleposter::Error>> + Send {
        (**self).notice_change_posts(notice)
    }

    fn settle_notice(
        &self,
        notice: &Notice,
        settlement: Settlement,
    ) -> impl Future<Output = Result<(), scheduleposter::Error>> + Send {
        (**self).settle_notice(notice, settlement)
    }

    fn member_poster_rows(
        &self,
        poster_id: i64,
        request: &CardRequest,
    ) -> impl Future<Output = Result<Option<Card>, scheduleposter::Error>> + Send {
        (**self).member_poster_rows(poster_id, request)
    }
}

#[tokio::test]
async fn notice_runner_avoids_back_to_back_startup_drain_and_clamps_zero_interval() {
    let outbox = Arc::new(MemoryOutbox::default());
    let transport = Arc::new(OutboxTransport::new(outbox, None::<FakeRoomDir>, false));
    let notices = Arc::new(CountingNotices(AtomicUsize::new(0)));
    let notifier = SchedulePosterNotifier::new(NoticeDeps {
        notices: Arc::clone(&notices),
        lookup: StubService::default(),
        cards: StubService::default(),
        rooms: StubService::default(),
        sink: NoticeReplySink::new(Arc::clone(&transport)),
    });
    let runner = NoticeRunner::with_interval(notifier, Duration::from_millis(80));
    let shutdown = CancellationToken::new();
    let trigger = shutdown.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(25)).await;
        trigger.cancel();
    });
    runner.run(&shutdown).await;
    assert_eq!(notices.0.load(Ordering::SeqCst), 1);

    let zero_notifier = SchedulePosterNotifier::new(NoticeDeps {
        notices: CountingNotices(AtomicUsize::new(0)),
        lookup: StubService::default(),
        cards: StubService::default(),
        rooms: StubService::default(),
        sink: NoticeReplySink::new(transport),
    });
    let zero_runner = NoticeRunner::with_interval(zero_notifier, Duration::ZERO);
    let zero_shutdown = CancellationToken::new();
    let zero_trigger = zero_shutdown.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(15)).await;
        zero_trigger.cancel();
    });
    zero_runner.run(&zero_shutdown).await;
}

fn expected_notice_settlement(notices: &RetryNotices, absorb_siblings: bool) -> Settlement {
    Settlement {
        status: scheduleposter::NoticeStatus::Sent,
        rooms: 2,
        absorb_siblings,
        rendered_extraction: Some(notices.card.schedule.extracted_at),
        rendered_posts: Some(Vec::new()),
        rendered_revisions: Some(serde_json::json!({})),
    }
}
