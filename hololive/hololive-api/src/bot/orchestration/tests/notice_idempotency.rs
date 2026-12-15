use std::collections::{HashMap, VecDeque};
use std::future::{self, Future};
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use hololive_render::schedulecard::Template;
use hololive_shared::member::{self, Member, Roster};
use hololive_shared::template::Format;
use tempfile::tempdir;
use time::macros::{date, datetime};

use super::support::FakeRoomDir;
use crate::alarmhttp;
use crate::bot::durability::{
    Error as DurabilityError, Invalid, ReplyInsertOutcome, ReplyOutboxEntry, ReplyOutboxRepository,
    ReplyPolicy, Store, TxError,
};
use crate::bot::handlers::{
    LiveRoomLister, MemberLookup, NoticeDeps, ReplySink, ScheduleCardRenderer, ScheduleNoticeRepo,
    SchedulePosterNotifier, ScopedReplySink, SendError,
};
use crate::bot::matcher::{Group, Lookup};
use crate::bot::orchestration::transport::outbox_sink::EmissionSpec;
use crate::bot::orchestration::transport::{
    NoticeOutboxWriter, NoticeReplySink, OutboxTransport, ReplyOutboxWriter, StoredReply,
    StoredReplyKind, reply_client_request_id,
};
use crate::bot::render::{ScheduleError, ScheduleRequest};
use crate::scheduleposter::{
    self, Card, CardRequest, Notice, NoticeKind, NoticeStatus, PublishedSchedule, Row, RowStatus,
    Settlement, Week,
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct RecordedCall {
    message_id: String,
    phase: String,
    ordinal: u64,
    client_request_id: String,
    outcome: ReplyInsertOutcome,
}

struct RecordingWriter {
    repo: ReplyOutboxRepository,
    drop_next_ack: AtomicBool,
    calls: Mutex<Vec<RecordedCall>>,
}

impl RecordingWriter {
    fn new(repo: ReplyOutboxRepository) -> Self {
        Self {
            repo,
            drop_next_ack: AtomicBool::new(false),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<RecordedCall> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn record(&self, entry: &ReplyOutboxEntry, outcome: ReplyInsertOutcome) {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(RecordedCall {
                message_id: entry.message_id.clone(),
                phase: entry.phase.clone(),
                ordinal: entry.ordinal,
                client_request_id: entry.client_request_id.clone(),
                outcome,
            });
    }
}

impl ReplyOutboxWriter for Arc<RecordingWriter> {
    async fn record_reply(
        &self,
        entry: &ReplyOutboxEntry,
    ) -> Result<ReplyInsertOutcome, DurabilityError> {
        let outcome = self.repo.insert(entry).await?;
        self.record(entry, outcome);
        Ok(outcome)
    }
}

impl NoticeOutboxWriter for Arc<RecordingWriter> {
    async fn record_pair(
        &self,
        entries: &[ReplyOutboxEntry; 2],
    ) -> Result<[ReplyInsertOutcome; 2], DurabilityError> {
        let outcomes = self.repo.insert_pair(entries).await?;
        for (entry, result) in entries.iter().zip(outcomes) {
            self.record(entry, result);
        }
        if self.drop_next_ack.swap(false, Ordering::SeqCst) {
            return Err(DurabilityError::InvalidArgument(Invalid::EmptyPayload));
        }
        Ok(outcomes)
    }
}

type SettledLog = Mutex<Vec<(i64, NoticeStatus, i32)>>;

struct FixedNoticeRepo {
    queue: Mutex<VecDeque<Notice>>,
    settled: SettledLog,
    card: Card,
}

impl ScheduleNoticeRepo for Arc<FixedNoticeRepo> {
    fn notice_card(
        &self,
        _notice: &Notice,
        _request: &CardRequest,
    ) -> impl Future<Output = Result<Option<scheduleposter::NoticeCard>, scheduleposter::Error>> + Send
    {
        future::ready(Ok(Some(scheduleposter::NoticeCard {
            card: self.card.clone(),
            changed_posts: vec![77],
            revisions: serde_json::json!({}),
        })))
    }

    fn claim_notice(
        &self,
        _lease: Duration,
    ) -> impl Future<Output = Result<Option<Notice>, scheduleposter::Error>> + Send {
        future::ready(Ok(self
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()))
    }

    fn settle_notice(
        &self,
        notice: &Notice,
        settlement: Settlement,
    ) -> impl Future<Output = Result<(), scheduleposter::Error>> + Send {
        self.settled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((notice.id, settlement.status, settlement.rooms));
        future::ready(Ok(()))
    }
}

struct StaticMember(Member);

impl MemberLookup for StaticMember {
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

struct DeterministicCard;

impl ScheduleCardRenderer for DeterministicCard {
    fn render_schedule(
        &self,
        request: ScheduleRequest<'_>,
    ) -> impl Future<Output = Result<Vec<Bytes>, ScheduleError>> + Send {
        future::ready(Ok(vec![Bytes::from(
            format!("card-seed:{}", request.variant_seed.unwrap_or(0)).into_bytes(),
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

struct OneRoom(Vec<String>);

impl LiveRoomLister for OneRoom {
    fn live_rooms(
        &self,
        _channel_id: &str,
    ) -> impl Future<Output = Result<Vec<String>, alarmhttp::Error>> + Send {
        future::ready(Ok(self.0.clone()))
    }
}

fn notice_with_id(id: i64) -> Notice {
    let now = datetime!(2026 - 11 - 14 12:00:00 UTC);
    Notice {
        id,
        kind: NoticeKind::Changed,
        poster_id: 9,
        channel_id: "UC-7".to_owned(),
        post_id: Some(77),
        post_url: Some("https://x.com/i/status/77".to_owned()),
        created_at: now,
        claimed_at: now,
        lease_until: now + time::Duration::minutes(5),
    }
}

fn fixture_member_and_card() -> (Member, Card) {
    let now = datetime!(2026 - 11 - 14 12:00:00 UTC);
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
    (member, card)
}

async fn open_repo(path: &Path) -> (Store, ReplyOutboxRepository) {
    let store = Store::open(path.to_path_buf()).await.expect("open store");
    let policy = ReplyPolicy::new(
        NonZeroU32::new(5).expect("nonzero"),
        Duration::from_hours(144),
    )
    .expect("policy");
    let repo = ReplyOutboxRepository::new(store.clone(), policy);
    (store, repo)
}

type TestNotifier = SchedulePosterNotifier<
    Arc<FixedNoticeRepo>,
    StaticMember,
    DeterministicCard,
    OneRoom,
    NoticeReplySink<Arc<RecordingWriter>, FakeRoomDir>,
>;

fn build_notifier(
    writer: Arc<RecordingWriter>,
    notices: Vec<Notice>,
    rooms: Vec<String>,
) -> TestNotifier {
    let (member, card) = fixture_member_and_card();
    let repo = Arc::new(FixedNoticeRepo {
        queue: Mutex::new(VecDeque::from(notices)),
        settled: Mutex::new(Vec::new()),
        card,
    });
    let transport = Arc::new(OutboxTransport::new(writer, None::<FakeRoomDir>, false));
    SchedulePosterNotifier::new(NoticeDeps {
        notices: repo,
        lookup: StaticMember(member),
        cards: DeterministicCard,
        rooms: OneRoom(rooms),
        sink: NoticeReplySink::new(transport),
    })
}

async fn outbox_row_count(store: &Store) -> i64 {
    store
        .read(|conn, _| {
            conn.query_row("SELECT count(*) FROM bot_reply_outbox", [], |row| {
                row.get(0)
            })
        })
        .await
        .expect("count outbox rows")
}

#[tokio::test]
async fn missing_official_image_host_leaves_no_headline_and_other_rooms_still_commit() {
    let dir = tempdir().expect("tempdir");
    let (store, repo) = open_repo(&dir.path().join("durable").join("bot.sqlite")).await;
    let writer = Arc::new(RecordingWriter::new(repo));
    let notifier = build_notifier(
        Arc::clone(&writer),
        vec![notice_with_id(42)],
        vec!["kakao:group".to_owned(), "room-1".to_owned()],
    );
    let error = notifier.notify_next().await.expect_err("no image host");
    assert!(!error.to_string().contains("kakao:group"));
    assert_eq!(outbox_row_count(&store).await, 2);
    assert!(
        writer
            .calls()
            .iter()
            .all(|call| call.message_id == "schedule-notice:42:room-1")
    );
    store.close().await.expect("close");
}

#[tokio::test]
async fn rejecting_the_second_outbox_insert_rolls_back_both_parts_then_retry_recovers() {
    let dir = tempdir().expect("tempdir");
    let (store, repo) = open_repo(&dir.path().join("durable").join("bot.sqlite")).await;
    store
        .write(|tx, _| {
            tx.execute(
                "CREATE TRIGGER reject_card BEFORE INSERT ON bot_reply_outbox
         WHEN NEW.ordinal = 1 BEGIN SELECT RAISE(ABORT, 'reject second part'); END",
                [],
            )
            .map_err(TxError::from)
        })
        .await
        .expect("reject card");
    let writer = Arc::new(RecordingWriter::new(repo));
    let notifier = build_notifier(
        writer,
        vec![notice_with_id(42), notice_with_id(42)],
        vec!["room-1".to_owned()],
    );
    assert!(notifier.notify_next().await.is_err());
    assert_eq!(outbox_row_count(&store).await, 0);
    store
        .write(|tx, _| {
            tx.execute("DROP TRIGGER reject_card", [])
                .map_err(TxError::from)
        })
        .await
        .expect("allow card");
    assert!(notifier.notify_next().await.expect("retry"));
    assert_eq!(outbox_row_count(&store).await, 2);
    store.close().await.expect("close");
}

#[tokio::test]
async fn a_legacy_headline_without_a_card_recovers_ordinals_zero_and_one() {
    let dir = tempdir().expect("tempdir");
    let (store, repo) = open_repo(&dir.path().join("durable").join("bot.sqlite")).await;
    let writer = Arc::new(RecordingWriter::new(repo));
    let notice = notice_with_id(42);
    let (member, card) = fixture_member_and_card();
    let headline = crate::bot::handlers::schedule_poster_notice::schedule_notice_headline(
        &notice,
        crate::bot::matcher::display_name(&member),
        &card.schedule,
    );
    let sink = NoticeReplySink::new(Arc::new(OutboxTransport::new(
        Arc::clone(&writer),
        None::<FakeRoomDir>,
        false,
    )));
    sink.delivery_scope()
        .send_message_with_identity("room-1", &headline, Some("schedule-notice:42:room-1"))
        .await
        .expect("seed legacy headline");
    let notifier = build_notifier(Arc::clone(&writer), vec![notice], vec!["room-1".to_owned()]);

    assert_eq!(outbox_row_count(&store).await, 1);
    assert!(notifier.notify_next().await.expect("retry succeeds"));
    assert_eq!(outbox_row_count(&store).await, 2);

    let calls = writer.calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(
        (calls[0].ordinal, calls[0].outcome),
        (0, ReplyInsertOutcome::Inserted)
    );
    assert_eq!(
        (calls[1].ordinal, calls[1].outcome),
        (0, ReplyInsertOutcome::AlreadyRecorded)
    );
    assert_eq!(
        (calls[2].ordinal, calls[2].outcome),
        (1, ReplyInsertOutcome::Inserted)
    );
    assert_eq!(calls[0].client_request_id, calls[1].client_request_id);
    store.close().await.expect("close");
}

#[tokio::test]
async fn db_commit_succeeds_then_response_lost_dedupes_with_identical_client_request_id() {
    let dir = tempdir().expect("tempdir");
    let (store, repo) = open_repo(&dir.path().join("durable").join("bot.sqlite")).await;
    let writer = Arc::new(RecordingWriter::new(repo));
    writer.drop_next_ack.store(true, Ordering::SeqCst);
    let notice = notice_with_id(55);
    let notifier = build_notifier(
        Arc::clone(&writer),
        vec![notice.clone(), notice],
        vec!["room-1".to_owned()],
    );

    let err = notifier
        .notify_next()
        .await
        .expect_err("response lost surfaces");
    assert!(err.is_outcome_unknown());
    assert_eq!(outbox_row_count(&store).await, 2);
    assert!(
        notifier
            .notify_next()
            .await
            .expect("retry succeeds cleanly")
    );
    assert_eq!(outbox_row_count(&store).await, 2);

    let calls = writer.calls();
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[2].outcome, ReplyInsertOutcome::AlreadyRecorded);
    assert_eq!(calls[3].outcome, ReplyInsertOutcome::AlreadyRecorded);
    assert_eq!(calls[0].client_request_id, calls[2].client_request_id);
    assert_eq!(calls[1].client_request_id, calls[3].client_request_id);
    store.close().await.expect("close");
}

#[tokio::test]
async fn repeated_notice_dedupes_and_payload_divergence_stays_outcome_unknown() {
    let dir = tempdir().expect("tempdir");
    let (store, repo) = open_repo(&dir.path().join("durable").join("bot.sqlite")).await;
    let writer = Arc::new(RecordingWriter::new(repo.clone()));
    let notice = notice_with_id(77);
    let notifier = build_notifier(
        Arc::clone(&writer),
        vec![notice.clone(), notice],
        vec!["room-1".to_owned()],
    );

    assert!(notifier.notify_next().await.expect("first"));
    assert!(notifier.notify_next().await.expect("repeat"));
    assert_eq!(outbox_row_count(&store).await, 2);

    let calls = writer.calls();
    let expected_id = reply_client_request_id("schedule-notice:77:room-1", 0);
    assert_eq!(calls[0].client_request_id, expected_id);
    assert_eq!(calls[2].client_request_id, expected_id);

    let transport = OutboxTransport::new(writer, None::<FakeRoomDir>, false);
    let err = transport
        .stage_text(EmissionSpec {
            room: "room-1",
            identity: "schedule-notice:77:room-1",
            ordinal: 0,
            format: Format::Plain,
            reply: StoredReply {
                file_name: String::new(),
                kind: StoredReplyKind::Text,
                message: "mutated payload".to_owned(),
                image: Vec::new(),
                images: Vec::new(),
                thread_id: String::new(),
                image_content_type: String::new(),
            },
        })
        .await
        .expect_err("payload divergence must surface OutcomeUnknown");
    assert!(matches!(err, SendError::Diverged(ref m) if m.contains("diverged")));
    assert!(err.is_outcome_unknown());
    store.close().await.expect("close");
}

#[tokio::test]
async fn reprocessing_after_simulated_restart_keeps_outbox_key_and_client_request_id() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("durable").join("restart.sqlite");

    {
        let (store, repo) = open_repo(&db_path).await;
        let writer = Arc::new(RecordingWriter::new(repo));
        let notifier = build_notifier(
            Arc::clone(&writer),
            vec![notice_with_id(88)],
            vec!["room-1".to_owned()],
        );
        assert!(notifier.notify_next().await.expect("before restart"));
        assert_eq!(outbox_row_count(&store).await, 2);
        store.close().await.expect("close before restart");
    }

    let (store, repo) = open_repo(&db_path).await;
    let writer = Arc::new(RecordingWriter::new(repo));
    let notifier = build_notifier(
        Arc::clone(&writer),
        vec![notice_with_id(88)],
        vec!["room-1".to_owned()],
    );
    assert!(notifier.notify_next().await.expect("after restart"));
    assert_eq!(outbox_row_count(&store).await, 2);
    let calls = writer.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        (calls[0].ordinal, calls[0].outcome),
        (0, ReplyInsertOutcome::AlreadyRecorded)
    );
    assert_eq!(
        (calls[1].ordinal, calls[1].outcome),
        (1, ReplyInsertOutcome::AlreadyRecorded)
    );
    store.close().await.expect("close after restart");
}

#[tokio::test]
async fn retry_after_more_than_512_identities_still_uses_ordinals_zero_and_one() {
    let dir = tempdir().expect("tempdir");
    let (store, repo) = open_repo(&dir.path().join("durable").join("bot.sqlite")).await;
    let writer = Arc::new(RecordingWriter::new(repo));
    let mut queue = Vec::with_capacity(523);
    queue.push(notice_with_id(1));
    for id in 2..=522 {
        queue.push(notice_with_id(id));
    }
    queue.push(notice_with_id(1));

    let notifier = build_notifier(Arc::clone(&writer), queue, vec!["room-1".to_owned()]);
    for _ in 0..522 {
        assert!(notifier.notify_next().await.expect("deliver notice"));
    }
    assert_eq!(outbox_row_count(&store).await, 522 * 2);

    assert!(
        notifier
            .notify_next()
            .await
            .expect("retry notice 1 after 521 others")
    );
    assert_eq!(outbox_row_count(&store).await, 522 * 2);
    let calls = writer.calls();
    let tail = &calls[calls.len() - 2..];
    assert_eq!(tail[0].message_id, "schedule-notice:1:room-1");
    assert_eq!(
        (tail[0].ordinal, tail[0].outcome),
        (0, ReplyInsertOutcome::AlreadyRecorded)
    );
    assert_eq!(
        (tail[1].ordinal, tail[1].outcome),
        (1, ReplyInsertOutcome::AlreadyRecorded)
    );
    store.close().await.expect("close");
}
