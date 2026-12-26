use std::sync::Arc;
use std::time::Duration;

use hololive_alarm_core::ledger::{Notification, Publisher, Store};
use hololive_alarm_core::payload::{Broadcast, Stream};
use hololive_alarm_youtube::keys::{self, Category};
use hololive_db::postgres::{Querier, Statement};
use time::OffsetDateTime;
use tokio::sync::Notify;

use super::{Notifier, SendResult, validate};
use crate::dedup::Dedup;
use crate::policy::Policy;
use crate::testing::{Database, TestKv, at, stream, upcoming};
use crate::{Clock, Error};

const NOW: &str = "2026-05-24T10:00:00Z";
const START: &str = "2026-05-24T10:05:00Z";

fn notification(room: &str, stream: Stream, minutes: i64) -> Notification {
    Notification {
        room_id: room.to_owned(),
        users: Vec::new(),
        broadcast: Broadcast {
            channel: stream.channel.clone(),
            stream: Some(stream),
            minutes_until: minutes,
            ..Broadcast::default()
        },
    }
}

struct Harness {
    database: Database,
    kv: Arc<TestKv>,
    wake: Arc<Notify>,
}

impl Harness {
    async fn new() -> Self {
        Self {
            database: Database::new().await,
            kv: Arc::new(TestKv::default()),
            wake: Arc::new(Notify::new()),
        }
    }

    fn notifier(&self, now: OffsetDateTime) -> Notifier<TestKv> {
        let ledger = Store::new(self.database.pool.clone());
        let publisher = Publisher::new(ledger, Arc::clone(&self.wake), 100);
        Notifier::new(
            Dedup::new(Arc::clone(&self.kv)),
            publisher,
            Clock::paused(now),
        )
    }

    async fn claim_keys(&self) -> Vec<Vec<String>> {
        self.database
            .rows(
                "SELECT claim_keys FROM alarm_dispatch_deliveries ORDER BY id",
                &[],
            )
            .await
            .iter()
            .map(|row| row.get(0))
            .collect()
    }

    async fn woken(&self) -> bool {
        tokio::time::timeout(Duration::ZERO, self.wake.notified())
            .await
            .is_ok()
    }
}

fn expected_keys(room: &str, video: &str) -> Vec<String> {
    let start = at(START);
    let category = Category::before_start(&[5, 3, 1], 5);
    let event = keys::Event {
        room_id: room,
        channel_id: "UCchannel",
        stream_id: video,
        title: &format!("title {video}"),
    };
    vec![
        keys::claim(room, video, Some(start), category),
        event.claim(Some(start), category),
    ]
}

async fn expect_released(kv: &TestKv, claimed: &[String]) {
    for _ in 0..100 {
        if claimed.iter().all(|key| kv.value(key).is_none()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    for key in claimed {
        assert_eq!(kv.value(key), None, "{key}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claims_held_by_a_cancelled_send_are_released() {
    let harness = Harness::new().await;
    let notifier = harness.notifier(at(NOW));
    let mut lease = harness
        .database
        .db
        .pool()
        .acquire()
        .await
        .expect("admin lease");
    let tx = lease.transaction().await.expect("transaction");
    tx.execute(
        &Statement::asset("LOCK TABLE alarm_dispatch_events IN ACCESS EXCLUSIVE MODE"),
        &[],
    )
    .await
    .expect("lock");
    let item = notification("room-a", upcoming("v1", at(START)), 5);
    let sent = tokio::time::timeout(
        Duration::from_millis(500),
        notifier.send(vec![item], &Policy::default()),
    )
    .await;
    assert!(sent.is_err(), "publish must still be blocked: {sent:?}");
    tx.rollback().await.expect("rollback");
    expect_released(&harness.kv, &expected_keys("room-a", "v1")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claimed_notification_is_published_once_with_its_claim_keys() {
    let harness = Harness::new().await;
    let notifier = harness.notifier(at(NOW));
    let policy = Policy::default();
    let item = notification("room-a", upcoming("v1", at(START)), 5);
    let (result, error) = notifier.send(vec![item.clone()], &policy).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(
        result,
        SendResult {
            sent: 1,
            skipped: 0,
            failed: 0
        }
    );
    assert!(harness.woken().await);
    let claimed = expected_keys("room-a", "v1");
    assert_eq!(harness.claim_keys().await, vec![claimed.clone()]);
    for key in &claimed {
        assert_eq!(harness.kv.value(key).as_deref(), Some("1"));
    }
    assert_eq!(
        harness
            .kv
            .hash(&keys::notified("v1"))
            .get("5")
            .map(String::as_str),
        Some("1")
    );
    let (again, error) = notifier.send(vec![item], &policy).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(
        again,
        SendResult {
            sent: 0,
            skipped: 1,
            failed: 0
        }
    );
    assert_eq!(harness.claim_keys().await.len(), 1);
    assert!(!harness.woken().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_checkers_racing_on_the_same_notification_publish_it_once() {
    let harness = Harness::new().await;
    let (first, second) = (harness.notifier(at(NOW)), harness.notifier(at(NOW)));
    let policy = Policy::default();
    let item = notification("room-a", upcoming("v1", at(START)), 5);
    let ((left, left_error), (right, right_error)) = tokio::join!(
        first.send(vec![item.clone()], &policy),
        second.send(vec![item], &policy)
    );
    assert!(left_error.is_none() && right_error.is_none());
    assert_eq!(
        (left.sent + right.sent, left.skipped + right.skipped),
        (1, 1)
    );
    assert_eq!(harness.claim_keys().await.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn started_upcoming_and_invalid_notifications_are_not_published() {
    let harness = Harness::new().await;
    let notifier = harness.notifier(at(NOW));
    let started = notification("room-a", upcoming("v-old", at("2026-05-24T09:59:00Z")), 5);
    let blank_room = notification(" ", upcoming("v2", at(START)), 5);
    let (result, error) = notifier
        .send(vec![started, blank_room], &Policy::default())
        .await;
    assert_eq!(
        result,
        SendResult {
            sent: 0,
            skipped: 1,
            failed: 1
        }
    );
    assert!(
        matches!(
            error,
            Some(Error::Identity {
                field: "room id",
                problem: "is empty"
            })
        ),
        "{error:?}"
    );
    assert_eq!(harness.claim_keys().await, Vec::<Vec<String>>::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_send_cancelled_after_publish_keeps_the_published_claims() {
    let harness = Harness::new().await;
    let notifier = harness.notifier(at(NOW));
    harness.kv.stall_hashes(true);
    let item = notification("room-a", upcoming("v1", at(START)), 5);

    let sent = tokio::time::timeout(
        Duration::from_millis(500),
        notifier.send(vec![item], &Policy::default()),
    )
    .await;
    assert!(sent.is_err(), "mark must still be blocked: {sent:?}");
    tokio::time::sleep(Duration::from_millis(100)).await;

    let claimed = expected_keys("room-a", "v1");
    assert_eq!(harness.claim_keys().await, vec![claimed.clone()]);
    for key in &claimed {
        assert_eq!(harness.kv.value(key).as_deref(), Some("1"), "{key}");
    }
}

#[tokio::test]
async fn cancellation_after_multiple_commits_releases_only_rejected_claims() {
    let harness = Harness::new().await;
    let mut notifier = harness.notifier(at(NOW));
    notifier.publisher = Publisher::new(
        Store::new(harness.database.pool.clone()),
        Arc::clone(&harness.wake),
        1,
    );
    let policy = Policy::default();
    let mut original = upcoming("v3", at(START));
    original.title.push_str(" original");
    let (result, error) = notifier
        .send(vec![notification("seed", original, 5)], &policy)
        .await;
    assert_eq!(result.sent, 1, "{error:?}");
    assert!(harness.woken().await);
    harness.kv.stall_hashes(true);
    let notifications =
        ["v1", "v3", "v2"].map(|video| notification("room-a", upcoming(video, at(START)), 5));
    tokio::select! {
        result = notifier.send(Vec::from(notifications), &policy) => panic!("mark should block: {result:?}"),
        ready = tokio::time::timeout(Duration::from_secs(5), harness.wake.notified()) => {
            ready.expect("committed chunks");
        }
    }
    expect_released(&harness.kv, &expected_keys("room-a", "v3")).await;
    for video in ["v1", "v2"] {
        for key in expected_keys("room-a", video) {
            assert_eq!(harness.kv.value(&key).as_deref(), Some("1"), "{key}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_send_cancelled_between_its_claims_releases_the_first_pair() {
    let harness = Harness::new().await;
    let notifier = harness.notifier(at(NOW));
    harness.kv.stall_hashes(true);
    let mut item = notification("room-a", upcoming("v1", at(START)), 5);
    item.broadcast.schedule_change_message = "moved".to_owned();

    let sent = tokio::time::timeout(
        Duration::from_millis(500),
        notifier.send(vec![item], &Policy::default()),
    )
    .await;
    assert!(
        sent.is_err(),
        "schedule claim must still be blocked: {sent:?}"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;

    for key in &expected_keys("room-a", "v1") {
        assert_eq!(harness.kv.value(key), None, "{key}");
    }
}

async fn cancel_send_awaiting_a_claim_reply(earlier_claims: usize) {
    let harness = Harness::new().await;
    let notifier = harness.notifier(at(NOW));
    let reply = harness.kv.delay_claim_reply(earlier_claims);
    let item = notification("room-a", upcoming("v1", at(START)), 5);

    let sent = tokio::time::timeout(
        Duration::from_millis(500),
        notifier.send(vec![item], &Policy::default()),
    )
    .await;
    assert!(sent.is_err(), "claim reply must still be pending: {sent:?}");
    let claimed = expected_keys("room-a", "v1");
    assert_eq!(
        harness.kv.value(&claimed[earlier_claims]).as_deref(),
        Some("1")
    );

    reply.notify_one();
    expect_released(&harness.kv, &claimed).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_send_cancelled_while_the_first_claim_reply_is_in_flight_releases_it() {
    cancel_send_awaiting_a_claim_reply(0).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_send_cancelled_while_a_claim_reply_is_in_flight_releases_both_keys() {
    cancel_send_awaiting_a_claim_reply(1).await;
}

#[test]
fn validation_rejects_disagreeing_and_oversized_identities() {
    let problem = |item: &Notification| match validate(item) {
        Ok(()) => None,
        Err(Error::Identity { field, problem }) => Some((field, problem)),
        Err(other) => panic!("unexpected {other}"),
    };
    let mut item = notification("room-a", stream("v1", "live", at(START)), 5);
    assert_eq!(problem(&item), None);
    if let Some(channel) = item.broadcast.channel.as_mut() {
        channel.id = "UCother".to_owned();
    }
    assert_eq!(problem(&item), Some(("channel ids", "disagree")));
    let long = notification(&"r".repeat(101), upcoming("v1", at(START)), 5);
    assert_eq!(problem(&long), Some(("room id", "is too long")));
    let hangul = notification(&"방".repeat(100), upcoming("v1", at(START)), 5);
    assert_eq!(problem(&hangul), None);
    let mut padded = notification("room-a", upcoming("v1", at(START)), 5);
    if let Some(stream) = padded.broadcast.stream.as_mut() {
        stream.id = " v1".to_owned();
    }
    assert_eq!(
        problem(&padded),
        Some(("stream id", "has surrounding whitespace"))
    );
}
