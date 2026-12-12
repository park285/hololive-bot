use std::collections::{HashMap, VecDeque};
use std::future::{self, Future};
use std::num::NonZeroU32;
use std::path::Path;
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
    ReplyPolicy, Store,
};
use crate::bot::handlers::{
    LiveRoomLister, MemberLookup, NoticeDeps, ScheduleCardRenderer, ScheduleNoticeRepo,
    SchedulePosterNotifier, SendError,
};
use crate::bot::matcher::{Group, Lookup};
use crate::bot::orchestration::transport::outbox_sink::EmissionSpec;
use crate::bot::orchestration::transport::{
    NoticeReplySink, OutboxTransport, ReplyOutboxWriter, StoredReply, StoredReplyKind,
    reply_client_request_id,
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

#[derive(Clone, Copy)]
enum FailMode {
    FailOrdinal(u64),
    CommitThenDropOrdinal(u64),
}

struct RecordingWriter {
    repo: ReplyOutboxRepository,
    mode: Mutex<Option<FailMode>>,
    calls: Mutex<Vec<RecordedCall>>,
}

impl RecordingWriter {
    fn new(repo: ReplyOutboxRepository, mode: Option<FailMode>) -> Self {
        Self {
            repo,
            mode: Mutex::new(mode),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<RecordedCall> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl ReplyOutboxWriter for Arc<RecordingWriter> {
    async fn record_reply(
        &self,
        entry: &ReplyOutboxEntry,
    ) -> Result<ReplyInsertOutcome, DurabilityError> {
        let active = {
            let mut mode = self.mode.lock().unwrap_or_else(PoisonError::into_inner);
            match *mode {
                Some(FailMode::FailOrdinal(ord)) if entry.ordinal == ord => {
                    *mode = None;
                    Some(FailMode::FailOrdinal(ord))
                }
                Some(FailMode::CommitThenDropOrdinal(ord)) if entry.ordinal == ord => {
                    *mode = None;
                    Some(FailMode::CommitThenDropOrdinal(ord))
                }
                _ => None,
            }
        };
        if matches!(active, Some(FailMode::FailOrdinal(_))) {
            return Err(DurabilityError::InvalidArgument(Invalid::EmptyPayload));
        }
        let outcome = self.repo.insert(entry).await?;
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
        if matches!(active, Some(FailMode::CommitThenDropOrdinal(_))) {
            return Err(DurabilityError::InvalidArgument(Invalid::EmptyPayload));
        }
        Ok(outcome)
    }
}

type SettledLog = Mutex<Vec<(i64, NoticeStatus, i32)>>;

struct FixedNoticeRepo {
    queue: Mutex<VecDeque<Notice>>,
    settled: SettledLog,
    card: Card,
}

impl ScheduleNoticeRepo for Arc<FixedNoticeRepo> {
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
        future::ready(Ok(self
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()))
    }

    fn notice_change_posts(
        &self,
        _n: &Notice,
    ) -> impl Future<Output = Result<Vec<i64>, scheduleposter::Error>> + Send {
        future::ready(Ok(vec![77]))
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

    fn member_poster_rows(
        &self,
        _poster_id: i64,
        _request: &CardRequest,
    ) -> impl Future<Output = Result<Option<Card>, scheduleposter::Error>> + Send {
        future::ready(Ok(Some(self.card.clone())))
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
async fn headline_succeeds_image_fails_then_retry_preserves_ordinals_zero_and_one() {
    let dir = tempdir().expect("tempdir");
    let (store, repo) = open_repo(&dir.path().join("durable").join("bot.sqlite")).await;
    let writer = Arc::new(RecordingWriter::new(
        repo.clone(),
        Some(FailMode::FailOrdinal(1)),
    ));
    let notice = notice_with_id(42);
    let notifier = build_notifier(
        Arc::clone(&writer),
        vec![notice.clone(), notice],
        vec!["room-1".to_owned()],
    );

    assert!(notifier.notify_next().await.is_err());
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
    let writer = Arc::new(RecordingWriter::new(
        repo.clone(),
        Some(FailMode::CommitThenDropOrdinal(1)),
    ));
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
    assert!(
        err.is_outcome_unknown()
            || err.to_string().contains("unknown")
            || err.to_string().contains("notice")
    );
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
    let writer = Arc::new(RecordingWriter::new(repo.clone(), None));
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
        let writer = Arc::new(RecordingWriter::new(repo, None));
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
    let writer = Arc::new(RecordingWriter::new(repo, None));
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
    let writer = Arc::new(RecordingWriter::new(repo, None));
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
