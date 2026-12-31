use std::assert_matches;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use thiserror::Error;

use hololive_shared::kakaobot::Receipt;
use hololive_shared::metrics::Families;
use hololive_store::iris::{Code, Decision};
use iris_client::{Error as IrisError, ReplyStatusSnapshot};
use tokio_util::sync::CancellationToken;

use super::{
    BATCH, Disposition, Due, Ledger, LedgerError, Reconciler, ReplyStatus, Settle, Settlement,
};

const HORIZON: Duration = Duration::from_mins(5);
const POLL: Duration = Duration::from_secs(2);

type Settled = (String, Decision, Duration);

#[derive(Debug, Error)]
#[error("claim lost")]
struct Lost;

impl LedgerError for Lost {
    fn disposition(&self) -> Disposition {
        Disposition::Recheck
    }
}

#[tokio::test(start_paused = true)]
async fn waiting_for_a_settlement_slot_does_not_close_the_check_on_timeout() {
    let book = Book::default();
    let reconciler = Reconciler::new(Arc::new(book), iris(&[]), HORIZON, POLL);
    let shared = &reconciler.shared;
    let slots = shared
        .settle_slots
        .acquire_many(u32::try_from(super::SETTLE_CONCURRENCY).expect("settlement concurrency"))
        .await
        .expect("all slots");
    let claim = due("a", "req-a", Duration::ZERO);
    let failed = shared
        .settle(&claim, &claim, &Decision::Complete)
        .await
        .expect_err("full");
    assert_matches!(failed, Settle::SlotTimeout);
    assert_eq!(failed.disposition(), Disposition::Recheck);
    assert_eq!(shared.ledger.settled(), Vec::<Settled>::new());
    drop(slots);
    shared
        .settle(&claim, &claim, &Decision::Complete)
        .await
        .expect("next check");
    assert_eq!(shared.ledger.settled().len(), 1);
}

#[derive(Default)]
struct Book {
    batches: Mutex<VecDeque<Vec<Due>>>,
    claimed_at: Mutex<Vec<tokio::time::Instant>>,
    settled: Mutex<Vec<Settled>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Ledger for Book {
    type Claim = Due;
    type Error = Lost;

    fn name(&self) -> &'static str {
        "test ledger"
    }

    fn claim_due(
        &self,
        limit: usize,
        _: Duration,
        _: Instant,
    ) -> impl Future<Output = Result<Vec<Due>, Lost>> + Send {
        lock(&self.claimed_at).push(tokio::time::Instant::now());
        let batch = lock(&self.batches).pop_front().unwrap_or_default();
        assert!(batch.len() <= limit);
        std::future::ready(Ok(batch))
    }

    fn due(&self, claim: &Due) -> Due {
        claim.clone()
    }

    fn settle(
        &self,
        claim: &Due,
        settlement: Settlement<'_>,
    ) -> impl Future<Output = Result<(), Lost>> + Send {
        assert_eq!(settlement.horizon, HORIZON);
        let entry = (
            claim.subject.clone(),
            settlement.decision.clone(),
            settlement.step,
        );
        lock(&self.settled).push(entry);
        std::future::ready(Ok(()))
    }
}

impl Book {
    fn with(batches: impl IntoIterator<Item = Vec<Due>>) -> Arc<Self> {
        Arc::new(Self {
            batches: Mutex::new(batches.into_iter().collect()),
            ..Self::default()
        })
    }

    fn settled(&self) -> Vec<Settled> {
        let mut settled = lock(&self.settled).clone();
        settled.sort_by(|left, right| left.0.cmp(&right.0));
        settled
    }
}

struct Iris(HashMap<&'static str, ReplyStatusSnapshot>);

impl ReplyStatus for Iris {
    async fn reply_status(&self, request_id: &str) -> Result<ReplyStatusSnapshot, IrisError> {
        match self.0.get(request_id) {
            Some(snapshot) => Ok(snapshot.clone()),
            None => std::future::pending().await,
        }
    }
}

type State = (&'static str, &'static str, Option<&'static str>);

fn iris(states: &[State]) -> Arc<Iris> {
    let snapshot = |request_id: &str, state: &str, reason: Option<&str>| {
        let mut snapshot = ReplyStatusSnapshot::default();
        snapshot.request_id = request_id.to_owned();
        snapshot.state = state.into();
        snapshot.reason = reason.map(str::to_owned);
        snapshot
    };
    Arc::new(Iris(
        states
            .iter()
            .map(|(id, state, reason)| (*id, snapshot(id, state, *reason)))
            .collect(),
    ))
}

fn due(subject: &str, request_id: &str, elapsed: Duration) -> Due {
    Due {
        request_id: request_id.to_owned(),
        subject: subject.to_owned(),
        elapsed,
        generation: 0,
        retry_budget_left: true,
    }
}

#[tokio::test]
async fn each_claim_settles_by_its_reply_status() {
    let early = Duration::from_secs(30);
    let book = Book::with([vec![
        due("a", "req-a", early),
        due("b", "req-b", early),
        due("c", "req-c", early),
        due("d", "req-d", early),
    ]]);
    let status = iris(&[
        ("req-a", "handoff_completed", None),
        ("req-b", "failed", None),
        ("req-c", "failed", Some("room_not_joined")),
        ("req-d", "sending", None),
    ]);
    let reconciler = Reconciler::new(Arc::clone(&book), status, HORIZON, POLL);
    let claimed = reconciler.run_once(&CancellationToken::new()).await;
    assert_eq!(claimed.ok(), Some(4));
    let step = Duration::from_mins(1);
    assert_eq!(
        book.settled(),
        [
            ("a".to_owned(), Decision::Complete, step),
            ("b".to_owned(), Decision::Reissue, step),
            ("c".to_owned(), Decision::RoomNotJoined, step),
            ("d".to_owned(), Decision::Reschedule, step),
        ]
    );
    let mut families = Families::default();
    reconciler.export(&mut families);
    let rendered = String::from_utf8(families.render()).expect("utf-8 exposition");
    assert!(
        rendered.contains("alarm_handoff_room_not_joined_total{ledger=\"test ledger\"} 1"),
        "{rendered}"
    );
}

#[tokio::test(start_paused = true)]
async fn kakao_official_receipts_settle_without_an_iris_lookup() {
    let early = Duration::from_secs(30);
    let book = Book::with([vec![
        due("sent", &Receipt::Delivered.request_id("crid-sent"), early),
        due(
            "absent",
            &Receipt::BotNotInRoom.request_id("crid-absent"),
            early,
        ),
        due(
            "stored-sent",
            "kakao-official:delivered:hololive-alarm:abc",
            early,
        ),
        due(
            "stored-absent",
            "kakao-official:absent:hololive-alarm:def",
            early,
        ),
    ]]);
    let reconciler = Reconciler::new(Arc::clone(&book), iris(&[]), HORIZON, POLL);
    assert_eq!(
        reconciler.run_once(&CancellationToken::new()).await.ok(),
        Some(4)
    );
    let step = Duration::from_mins(1);
    assert_eq!(
        book.settled(),
        [
            ("absent".to_owned(), Decision::RoomNotJoined, step),
            ("sent".to_owned(), Decision::Complete, step),
            ("stored-absent".to_owned(), Decision::RoomNotJoined, step),
            ("stored-sent".to_owned(), Decision::Complete, step),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn unanswered_status_lookups_time_out_into_the_pending_path() {
    let book = Book::with([vec![
        due("early", "req-silent", Duration::ZERO),
        due("late", "req-silent", HORIZON),
    ]]);
    let reconciler = Reconciler::new(Arc::clone(&book), iris(&[]), HORIZON, POLL);
    assert_eq!(
        reconciler.run_once(&CancellationToken::new()).await.ok(),
        Some(2)
    );
    let unconfirmed = Decision::Quarantine {
        code: Code::Unconfirmed,
        detail: "iris handoff unconfirmed at horizon: iris reply status query failed".to_owned(),
    };
    assert_eq!(
        book.settled(),
        [
            (
                "early".to_owned(),
                Decision::Reschedule,
                Duration::from_secs(15)
            ),
            ("late".to_owned(), unconfirmed, Duration::from_mins(5)),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn shutdown_abandons_checks_without_settling() {
    let book = Book::with([vec![due("a", "req-silent", Duration::ZERO)]]);
    let reconciler = Reconciler::new(Arc::clone(&book), iris(&[]), HORIZON, POLL);
    let shutdown = CancellationToken::new();
    shutdown.cancel();
    assert_eq!(reconciler.run_once(&shutdown).await.ok(), Some(1));
    assert_eq!(book.settled(), Vec::<Settled>::new());
}

#[tokio::test(start_paused = true)]
async fn a_full_batch_is_followed_by_an_immediate_claim() {
    let full = (0..BATCH)
        .map(|index| due(&format!("s{index:02}"), "req-done", Duration::ZERO))
        .collect();
    let book = Book::with([full, vec![due("tail", "req-done", Duration::ZERO)]]);
    let status = iris(&[("req-done", "handoff_completed", None)]);
    let reconciler = Arc::new(Reconciler::new(Arc::clone(&book), status, HORIZON, POLL));
    let shutdown = CancellationToken::new();
    let running = tokio::spawn({
        let reconciler = Arc::clone(&reconciler);
        let shutdown = shutdown.clone();
        async move { reconciler.run(&shutdown).await }
    });
    tokio::time::sleep(POLL + POLL / 2).await;
    shutdown.cancel();
    running.await.expect("reconciler stops on shutdown");
    let claimed_at = lock(&book.claimed_at).clone();
    assert_eq!(claimed_at.len(), 3, "{claimed_at:?}");
    assert_eq!(claimed_at[1] - claimed_at[0], Duration::ZERO);
    assert_eq!(claimed_at[2] - claimed_at[1], POLL);
    assert_eq!(book.settled().len(), BATCH + 1);
}
