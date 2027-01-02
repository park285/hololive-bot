use std::assert_matches;
use std::time::{Duration, SystemTime};

use hololive_alarm_core::ledger::Reason;
use hololive_db::postgres::{AcquirePolicy, Pool, Querier, Statement, ToSql};
use hololive_dbtest::TestDatabase;
use hololive_model::contracts::youtube::OutboxKind;

use super::ledger::{LedgerWrite, record_ledger};
use super::{
    ApplyOutcome, Config, FailureCause, FrozenRequest, HandoffAdmission, LedgerRecord,
    RequestDraft, Route, Store, StoreError,
};
use crate::youtube::delivery::Delivery;
use crate::youtube::lifecycle::Failure;
use crate::youtube::resolver::InvariantReason;
use crate::youtube::{DeliveryStatus, LedgerStatus};

mod fanout;
mod handoff;
mod settlement;

const ROLE: &str = "hololive_alarm_worker";
const OWNER: &str = "worker-a";
const ROOM: &str = "room-1";
const LOCK_TIMEOUT: Duration = Duration::from_mins(1);

const OUTBOX: Statement = Statement::asset(
    "INSERT INTO youtube_notification_outbox (kind, channel_id, content_id, payload, created_at)
     VALUES ($1, 'UCchannel', $2, '{}'::jsonb, now() - $3::bigint * INTERVAL '1 millisecond')
     RETURNING id",
);
const DELIVERY: Statement = Statement::asset(
    "INSERT INTO youtube_notification_delivery (outbox_id, room_id) VALUES ($1, $2) RETURNING id",
);
const STATE: Statement = Statement::asset(
    "SELECT status, row_version, locked_by, COALESCE(error, ''), send_request_id
     FROM youtube_notification_delivery WHERE id = $1",
);
const BACKDATE_LOCK: Statement = Statement::asset(
    "UPDATE youtube_notification_delivery
     SET locked_at = locked_at - $2::bigint * INTERVAL '1 millisecond' WHERE id = $1",
);
const DELAY: Statement = Statement::asset(
    "UPDATE youtube_notification_delivery SET next_attempt_at = now() + INTERVAL '1 hour' WHERE id = $1",
);
const SET_STATUS: Statement =
    Statement::asset("UPDATE youtube_notification_delivery SET status = $2 WHERE id = $1");
const FAIL: Statement = Statement::asset(
    "UPDATE youtube_notification_delivery SET status = 'FAILED', error = $2,
     row_version = row_version + 1 WHERE id = $1",
);
const CORRUPT_MESSAGE: Statement = Statement::asset(
    "UPDATE youtube_notification_send_request SET message = message || '!' WHERE base_id = $1",
);
const HANDOFF: Statement = Statement::asset(
    "SELECT handoff_request_id, generation, handoff_next_check_at IS NOT NULL
     FROM youtube_notification_send_request WHERE base_id = $1",
);

#[derive(Debug, PartialEq, Eq)]
struct State {
    status: String,
    row_version: i64,
    locked_by: Option<String>,
    error: String,
    send_request_id: Option<String>,
}

fn config() -> Config {
    Config {
        owner: OWNER.to_owned(),
        max_retries: 2,
        retry_backoff: Duration::from_secs(1),
        lock_timeout: LOCK_TIMEOUT,
        claim_freshness: Duration::from_hours(1),
    }
}

struct Fixture {
    db: TestDatabase,
    store: Store,
}

impl Fixture {
    async fn new() -> Self {
        let db = TestDatabase::new().await;
        let store = Store::new(db.open_role_pool(ROLE).await, config()).expect("store");
        Self { db, store }
    }

    async fn reserving_one_connection() -> (Self, Pool) {
        let db = TestDatabase::new().await;
        let policy = AcquirePolicy {
            reserved_conns: 1,
            timeout: Duration::from_secs(5),
        };
        let pool = db.open_role_pool_with(ROLE, 2, Some(policy)).await;
        let store = Store::new(pool.clone(), config()).expect("store");
        (Self { db, store }, pool)
    }

    fn admin(&self) -> &Pool {
        self.db.pool()
    }

    async fn run(&self, statement: &Statement, params: &[&(dyn ToSql + Sync)]) -> u64 {
        let lease = self.admin().acquire().await.expect("lease");
        lease
            .execute(statement, params)
            .await
            .expect("admin statement")
    }

    async fn outbox(&self, content_id: &str, age: Duration) -> i64 {
        self.outbox_of(OutboxKind::NewVideo, content_id, age).await
    }

    async fn outbox_of(&self, kind: OutboxKind, content_id: &str, age: Duration) -> i64 {
        let age = i64::try_from(age.as_millis()).expect("age");
        let lease = self.admin().acquire().await.expect("lease");
        lease
            .query_one(&OUTBOX, &[&kind.into_str(), &content_id, &age])
            .await
            .expect("outbox")
            .get(0)
    }

    async fn delivery(&self, outbox_id: i64, room: &str) -> i64 {
        let lease = self.admin().acquire().await.expect("lease");
        lease
            .query_one(&DELIVERY, &[&outbox_id, &room])
            .await
            .expect("delivery")
            .get(0)
    }

    async fn pending(&self, content_id: &str) -> i64 {
        let outbox = self.outbox(content_id, Duration::ZERO).await;
        self.delivery(outbox, ROOM).await
    }

    async fn scalar<T: for<'a> hololive_db::postgres::FromSql<'a>>(
        &self,
        statement: &Statement,
        params: &[&(dyn ToSql + Sync)],
    ) -> T {
        let lease = self.admin().acquire().await.expect("lease");
        lease
            .query_one(statement, params)
            .await
            .expect("admin query")
            .get(0)
    }

    async fn state(&self, id: i64) -> State {
        let lease = self.admin().acquire().await.expect("lease");
        let row = lease.query_one(&STATE, &[&id]).await.expect("state");
        State {
            status: row.get(0),
            row_version: row.get(1),
            locked_by: row.get(2),
            error: row.get(3),
            send_request_id: row.get(4),
        }
    }

    async fn claim(&self) -> Vec<Delivery> {
        self.store.claim_pending(16).await.expect("claim")
    }

    async fn prepared(&self) -> Vec<Delivery> {
        self.store
            .prepare_claimed(&self.claim().await)
            .await
            .expect("prepare")
            .active
    }

    async fn freeze(&self, rows: &[Delivery], base_id: &str) -> FrozenRequest {
        let draft = RequestDraft {
            base_id: base_id.to_owned(),
            room_id: ROOM.to_owned(),
            message: "hello".to_owned(),
            route: Route::Text,
            dedupe_keys: vec!["k".to_owned()],
        };
        self.store
            .freeze_request(rows, draft)
            .await
            .expect("freeze")
    }
}

fn ids(rows: &[Delivery]) -> Vec<i64> {
    rows.iter().map(|row| row.id).collect()
}

fn sorted(mut ids: Vec<i64>) -> Vec<i64> {
    ids.sort_unstable();
    ids
}

fn fence_reason(error: &StoreError) -> Option<Reason> {
    match error {
        StoreError::Fence(miss) => miss.rows.first().map(|row| row.reason),
        _ => None,
    }
}

#[tokio::test]
async fn claim_leases_due_rows_under_the_owner_and_bumps_the_version() {
    let fx = Fixture::new().await;
    let first = fx.pending("video-0001").await;
    let delayed = fx.pending("video-0002").await;
    fx.run(&DELAY, &[&delayed]).await;

    let claimed = fx.claim().await;

    assert_eq!(ids(&claimed), [first]);
    assert_eq!(claimed[0].locked_by.as_deref(), Some(OWNER));
    assert_eq!(claimed[0].row_version, 1);
    assert!(claimed[0].locked_at.is_some());
    assert_eq!(fx.claim().await, []);
}

#[tokio::test]
async fn a_frozen_request_is_claimed_whole_and_only_through_its_minimum_member() {
    let fx = Fixture::new().await;
    let low = fx.pending("video-0001").await;
    let high = fx.pending("video-0002").await;
    let active = fx.prepared().await;
    assert_eq!(sorted(ids(&active)), [low, high]);
    let frozen = fx.freeze(&active, "base-request-1").await;
    assert_eq!(frozen.member_ids, [low, high]);
    fx.run(&BACKDATE_LOCK, &[&low, &2_000_000_i64]).await;
    fx.run(&BACKDATE_LOCK, &[&high, &2_000_000_i64]).await;
    fx.run(&DELAY, &[&low]).await;

    assert_eq!(fx.claim().await, []);
    assert_eq!(fx.store.claim_pending(1).await.expect("claim"), []);

    fx.run(
        &Statement::asset(
            "UPDATE youtube_notification_delivery SET next_attempt_at = now() WHERE id = $1",
        ),
        &[&low],
    )
    .await;
    assert_eq!(fx.store.claim_pending(1).await.expect("claim"), []);
    assert_eq!(sorted(ids(&fx.claim().await)), [low, high]);
}

#[tokio::test]
async fn transitions_are_fenced_by_status_owner_version_and_lease() {
    let fx = Fixture::new().await;
    fx.pending("video-0001").await;
    let active = fx.prepared().await;
    let row = active[0].clone();
    let delay = Duration::from_secs(5);

    let mut outdated = row.clone();
    outdated.row_version += 1;
    let miss = fx
        .store
        .defer_follower(&outdated, delay)
        .await
        .expect_err("stale version");
    assert_eq!(miss.result.outcome, ApplyOutcome::Conflict);
    assert_eq!(
        fence_reason(&miss.error),
        Some(Reason::VersionChanged),
        "{}",
        miss.error
    );

    let mut foreign = row.clone();
    foreign.locked_by = Some("worker-b".to_owned());
    let miss = fx
        .store
        .defer_follower(&foreign, delay)
        .await
        .expect_err("foreign owner");
    assert_eq!(fence_reason(&miss.error), Some(Reason::OwnerChanged));

    fx.run(&SET_STATUS, &[&row.id, &"FAILED"]).await;
    let miss = fx
        .store
        .defer_follower(&row, delay)
        .await
        .expect_err("status");
    assert_eq!(fence_reason(&miss.error), Some(Reason::StatusChanged));
    fx.run(&SET_STATUS, &[&row.id, &"PENDING"]).await;

    let applied = fx
        .store
        .defer_follower(&row, delay)
        .await
        .expect("deferred");
    assert_eq!(applied.outcome, ApplyOutcome::Applied);
    let state = fx.state(row.id).await;
    assert_eq!(
        (state.status.as_str(), state.row_version, state.locked_by),
        ("PENDING", row.row_version + 1, None)
    );
}

#[tokio::test]
async fn an_expired_lease_fences_begin_sending() {
    let fx = Fixture::new().await;
    fx.pending("video-0001").await;
    let active = fx.prepared().await;
    let row = active[0].clone();
    let lease_ms = i64::try_from(LOCK_TIMEOUT.as_millis()).expect("ms") + 1_000;
    fx.run(&BACKDATE_LOCK, &[&row.id, &lease_ms]).await;

    let miss = fx
        .store
        .begin_sending(std::slice::from_ref(&row))
        .await
        .expect_err("expired lease");

    assert_eq!(fence_reason(&miss.error), Some(Reason::LeaseExpired));
    assert_eq!(fx.state(row.id).await.status, "PENDING");
}

#[tokio::test]
async fn begin_and_complete_use_the_reserved_connection_while_ordinary_capacity_is_held() {
    let (fx, pool) = Fixture::reserving_one_connection().await;
    fx.pending("video-0001").await;
    let active = fx.prepared().await;
    let frozen = fx.freeze(&active, "base-1").await;
    let held = pool.acquire().await.expect("ordinary capacity");

    let started = fx
        .store
        .begin_sending(&active)
        .await
        .expect("begin on the reserved connection");
    fx.store
        .complete_sent(&started.value, &admission(&frozen))
        .await
        .expect("complete on the reserved connection");

    drop(held);
    assert_eq!(fx.state(active[0].id).await.status, "SENT");
}

async fn started(
    fx: &Fixture,
    content_id: &str,
    base: &str,
) -> (super::StartedOperation, FrozenRequest) {
    fx.pending(content_id).await;
    let active = fx.prepared().await;
    let frozen = fx.freeze(&active, base).await;
    let started = fx.store.begin_sending(&active).await.expect("begin");
    (started.value, frozen)
}

fn admission(frozen: &FrozenRequest) -> HandoffAdmission {
    HandoffAdmission {
        base_id: frozen.base_id.clone(),
        generation: frozen.generation,
        iris_request_id: "iris-1".to_owned(),
        horizon: Duration::from_mins(10),
    }
}

#[tokio::test]
async fn completing_a_send_records_the_ledger_and_admits_the_handoff() {
    let fx = Fixture::new().await;
    let (operation, frozen) = started(&fx, "video-0001", "base-request-1").await;
    let owner = operation.deliveries()[0].row.clone();
    assert_eq!(owner.status, DeliveryStatus::Sending);
    assert_eq!(fx.state(owner.id).await.status, "SENDING");

    let mut wrong = admission(&frozen);
    wrong.generation = 1;
    let miss = fx
        .store
        .complete_sent(&operation, &wrong)
        .await
        .expect_err("generation");
    assert_eq!(miss.result.outcome, ApplyOutcome::Conflict);

    let result = fx
        .store
        .complete_sent(&operation, &admission(&frozen))
        .await
        .expect("complete");
    assert_eq!(result.outcome, ApplyOutcome::Applied);
    let state = fx.state(owner.id).await;
    assert_eq!((state.status.as_str(), state.locked_by), ("SENT", None));
    let ledger = fx
        .store
        .ledger(&[operation.deliveries()[0].key.clone()])
        .await
        .expect("ledger");
    let record: &LedgerRecord = ledger.values().next().expect("ledger row");
    assert_eq!(record.status, LedgerStatus::Sent);
    assert_eq!(record.source_delivery_id, Some(owner.id));
    let lease = fx.admin().acquire().await.expect("lease");
    let row = lease
        .query_one(&HANDOFF, &[&frozen.base_id])
        .await
        .expect("handoff");
    assert_eq!(row.get::<_, Option<String>>(0).as_deref(), Some("iris-1"));
    assert!(row.get::<_, bool>(2));
}

#[tokio::test]
async fn request_generations_stop_at_two_and_reissue_suffixes_the_base_id() {
    let fx = Fixture::new().await;
    let (operation, frozen) = started(&fx, "video-0001", "base-request-1").await;
    assert_eq!(frozen.client_request_id().expect("id"), "base-request-1");

    let first = fx
        .store
        .advance_request_generation(&operation, frozen)
        .await
        .expect("advance");
    assert_eq!(first.generation, 1);
    assert_eq!(first.client_request_id().expect("id"), "base-request-1:r1");

    let mut exhausted = first.clone();
    exhausted.generation = 2;
    assert_eq!(
        exhausted.client_request_id().expect("id"),
        "base-request-1:r2"
    );
    assert_matches!(
        fx.store
            .advance_request_generation(&operation, exhausted)
            .await,
        Err(StoreError::GenerationExhausted),
    );
    let mut beyond = first.clone();
    beyond.generation = 3;
    assert_matches!(
        beyond.client_request_id(),
        Err(StoreError::GenerationExhausted)
    );
    let owner = operation.deliveries()[0].row.id;
    let state = fx.state(owner).await;
    assert_eq!(state.status, "PENDING");
    assert_eq!(state.send_request_id.as_deref(), Some("base-request-1"));
}

#[test]
fn a_reissue_rejects_a_corrupt_base_id_and_a_generation_out_of_range() {
    let request = |base_id: &str, generation| FrozenRequest {
        generation,
        ..FrozenRequest::from(RequestDraft {
            base_id: base_id.to_owned(),
            room_id: ROOM.to_owned(),
            message: "message".to_owned(),
            route: Route::Text,
            dedupe_keys: Vec::new(),
        })
    };
    let oversized = "b".repeat(158);
    for base_id in ["", "abc", "base-request-1:r1", &oversized] {
        std::assert_matches!(
            request(base_id, 1).client_request_id(),
            Err(StoreError::Invalid(_)),
            "{base_id:?}"
        );
    }
    for generation in [-1, 3] {
        std::assert_matches!(
            request("base-request-1", generation).client_request_id(),
            Err(StoreError::GenerationExhausted),
            "{generation}"
        );
    }
}

#[tokio::test]
async fn a_tampered_request_body_is_rejected_by_its_message_hash() {
    let fx = Fixture::new().await;
    let (operation, frozen) = started(&fx, "video-0001", "base-request-1").await;
    fx.run(&CORRUPT_MESSAGE, &[&frozen.base_id]).await;

    let loaded = fx
        .store
        .load_frozen_requests(&operation.delivery_ids())
        .await;

    assert_matches!(loaded, Err(StoreError::MessageHashMismatch(base)) if base == "base-request-1");
}

#[tokio::test]
async fn stale_sending_groups_are_quarantined_with_a_ledger_row() {
    let fx = Fixture::new().await;
    let (operation, _) = started(&fx, "video-0001", "base-request-1").await;
    let owner = operation.deliveries()[0].row.id;
    assert_eq!(
        fx.store
            .quarantine_stale(10)
            .await
            .expect("fresh")
            .quarantined,
        0
    );

    let lease_ms = i64::try_from(LOCK_TIMEOUT.as_millis()).expect("ms") + 1_000;
    fx.run(&BACKDATE_LOCK, &[&owner, &lease_ms]).await;
    let report = fx.store.quarantine_stale(10).await.expect("quarantine");

    assert_eq!(report.quarantined, 1);
    let state = fx.state(owner).await;
    assert_eq!(
        (state.status.as_str(), state.error.as_str()),
        ("QUARANTINED", super::STALE_SENDING_REASON)
    );
    let ledger = fx
        .store
        .ledger(&[operation.deliveries()[0].key.clone()])
        .await
        .expect("ledger");
    assert_eq!(
        ledger.values().next().map(|row| row.status),
        Some(LedgerStatus::Quarantined)
    );
}

#[tokio::test]
async fn a_permanent_failure_is_revived_but_an_expired_row_is_not() {
    let fx = Fixture::new().await;
    let (operation, _) = started(&fx, "video-0001", "base-request-1").await;
    let owner = operation.deliveries()[0].row.id;
    let cause = FailureCause {
        failure: Failure::Permanent,
        reason: "provider_rejected",
    };
    let failed = fx
        .store
        .apply_started_failure(&operation, cause)
        .await
        .expect("fail");
    assert_eq!(failed.outcome, ApplyOutcome::Applied);
    assert_eq!(fx.state(owner).await.status, "FAILED");

    let revived = fx
        .store
        .revive_failed(Duration::from_hours(1), 10)
        .await
        .expect("revive");
    assert_eq!(revived.revived, 1);
    assert_eq!(fx.state(owner).await.status, "PENDING");

    let old_outbox = fx.outbox("video-0002", Duration::from_hours(2)).await;
    let old = fx.delivery(old_outbox, ROOM).await;
    let expired = fx.store.expire_pending(0, 10).await.expect("expire");
    assert_eq!(expired.stale_expired, 1);
    let state = fx.state(old).await;
    assert_eq!(
        (state.status.as_str(), state.error.as_str()),
        ("FAILED", super::EXPIRED_REASON)
    );
    let revived = fx
        .store
        .revive_failed(Duration::from_hours(3), 10)
        .await
        .expect("revive");
    assert_eq!(revived.revived, 0);
    assert_eq!(fx.state(old).await.status, "FAILED");
}

#[tokio::test]
async fn a_failed_row_with_a_sent_ledger_is_never_revived() {
    let fx = Fixture::new().await;
    let (operation, _) = started(&fx, "video-0001", "base-request-1").await;
    let delivery = &operation.deliveries()[0];
    let cause = FailureCause {
        failure: Failure::Permanent,
        reason: "provider_rejected",
    };
    fx.store
        .apply_started_failure(&operation, cause)
        .await
        .expect("fail");
    let lease = fx.admin().acquire().await.expect("lease");
    let write = LedgerWrite {
        key: delivery.key.clone(),
        observed_at: SystemTime::now(),
        source_delivery_id: delivery.row.id,
    };
    record_ledger(&lease, LedgerStatus::Sent, &[write])
        .await
        .expect("record ledger");

    let report = fx
        .store
        .revive_failed(Duration::from_hours(1), 10)
        .await
        .expect("revive");

    assert_eq!(report.revived, 0);
    assert_eq!(report.blocked, []);
    assert_eq!(fx.state(delivery.row.id).await.status, "FAILED");
}

#[tokio::test]
async fn a_row_stored_under_a_non_canonical_identity_is_blocked_without_holding_back_the_batch() {
    let fx = Fixture::new().await;
    let canonical = fx.pending("video-0001").await;
    let alias = fx.pending(" video-0001 ").await;
    let claimed = fx.claim().await;
    assert_eq!(sorted(ids(&claimed)), [canonical, alias]);
    let before = fx.state(alias).await;

    let prepared = fx.store.prepare_claimed(&claimed).await.expect("prepare");

    assert_eq!(ids(&prepared.active), [canonical]);
    let reasons: Vec<InvariantReason> = prepared.blocked.iter().map(|entry| entry.reason).collect();
    assert_eq!(reasons, [InvariantReason::NonCanonicalIdentity]);
    let refused = fx
        .store
        .begin_sending(&claimed)
        .await
        .expect_err("a blocked row never reaches the provider");
    assert_eq!(refused.result.outcome, ApplyOutcome::Conflict);
    assert_eq!(fx.state(alias).await, before);
    assert_eq!(fx.state(canonical).await.status, "PENDING");
}

#[tokio::test]
async fn a_non_canonical_row_is_neither_expired_nor_quarantined() {
    let fx = Fixture::new().await;
    let expired_outbox = fx.outbox(" video-0001 ", Duration::from_hours(2)).await;
    let expired = fx.delivery(expired_outbox, ROOM).await;
    let stuck = fx.pending(" video-0002 ").await;
    assert_eq!(ids(&fx.claim().await), [stuck]);
    fx.run(&SET_STATUS, &[&stuck, &"SENDING"]).await;
    let lease_ms = i64::try_from(LOCK_TIMEOUT.as_millis()).expect("ms") + 1_000;
    fx.run(&BACKDATE_LOCK, &[&stuck, &lease_ms]).await;
    let before = (fx.state(expired).await, fx.state(stuck).await);

    let expiry = fx.store.expire_pending(0, 10).await.expect("expire");
    let quarantine = fx.store.quarantine_stale(10).await.expect("quarantine");

    assert_eq!((expiry.expired, quarantine.quarantined), (0, 0));
    for blocked in [expiry.blocked, quarantine.blocked] {
        let reasons: Vec<InvariantReason> = blocked.iter().map(|entry| entry.reason).collect();
        assert_eq!(reasons, [InvariantReason::NonCanonicalIdentity]);
    }
    assert_eq!((fx.state(expired).await, fx.state(stuck).await), before);
}

#[tokio::test]
async fn a_store_requires_a_positive_lock_timeout() {
    let fx = Fixture::new().await;
    let invalid = Config {
        lock_timeout: Duration::ZERO,
        ..config()
    };
    std::assert_matches!(
        Store::new(fx.admin().clone(), invalid),
        Err(StoreError::Config("lock timeout must be positive"))
    );
}

#[tokio::test]
async fn a_terminal_kakao_failure_is_not_revived_while_other_rooms_are() {
    let fx = Fixture::new().await;
    let outbox = fx.outbox("video-0001", Duration::ZERO).await;
    let kakao = fx.delivery(outbox, "kakao:group").await;
    let other = fx.delivery(outbox, ROOM).await;
    for id in [kakao, other] {
        assert_eq!(fx.run(&FAIL, &[&id, &"provider_permanent"]).await, 1);
    }
    let before = fx.state(kakao).await;

    let report = fx
        .store
        .revive_failed(Duration::from_hours(1), 10)
        .await
        .expect("revive");

    assert_eq!((report.revived, report.blocked), (1, Vec::new()));
    assert_eq!(fx.state(kakao).await, before);
    assert_eq!(fx.state(other).await.status, "PENDING");
}

#[tokio::test]
async fn revival_resumes_before_the_cursor_after_wrap_and_only_advances_on_commit() {
    const REJECT: Statement = Statement::asset(
        "ALTER TABLE youtube_notification_delivery ADD CONSTRAINT reject_revival
         CHECK (status <> 'PENDING') NOT VALID",
    );
    const ALLOW: Statement = Statement::asset(
        "ALTER TABLE youtube_notification_delivery DROP CONSTRAINT reject_revival",
    );
    let fx = Fixture::new().await;
    let earlier = fx.pending("video-0001").await;
    let later = fx.pending("video-0002").await;
    fx.run(&SET_STATUS, &[&later, &"FAILED"]).await;
    let mut cursor = super::ReviveCursor::default();
    let freshness = Duration::from_hours(1);
    fx.store
        .revive_failed_page(freshness, 1, &mut cursor)
        .await
        .expect("later row");
    assert_eq!(fx.state(later).await.status, "PENDING");
    assert_ne!(cursor, super::ReviveCursor::default());

    fx.run(&SET_STATUS, &[&earlier, &"FAILED"]).await;
    let saved = cursor;
    let before = fx.state(earlier).await;
    fx.run(&REJECT, &[]).await;
    fx.store
        .revive_failed_page(freshness, 1, &mut cursor)
        .await
        .expect_err("injected refusal");
    assert_eq!(cursor, saved);
    assert_eq!(fx.state(earlier).await, before);
    fx.run(&ALLOW, &[]).await;
    fx.store
        .revive_failed_page(freshness, 1, &mut cursor)
        .await
        .expect("wrap and retry");
    assert_eq!(fx.state(earlier).await.status, "PENDING");
    assert_ne!(cursor, saved);
}

#[tokio::test]
async fn a_failure_in_a_paused_room_is_revived_only_after_the_room_resumes() {
    const PAUSE: Statement = Statement::asset(
        "INSERT INTO kakao_room_delivery_pauses (room_id, reason, paused_at) VALUES ($1, 'room_not_joined', now())",
    );
    const RESUME: Statement =
        Statement::asset("DELETE FROM kakao_room_delivery_pauses WHERE room_id = $1");
    let fx = Fixture::new().await;
    let (operation, _) = started(&fx, "video-0001", "base-request-1").await;
    let owner = operation.deliveries()[0].row.id;
    let cause = FailureCause {
        failure: Failure::Permanent,
        reason: "provider_rejected",
    };
    fx.store
        .apply_started_failure(&operation, cause)
        .await
        .expect("fail");
    fx.run(&PAUSE, &[&ROOM]).await;

    let paused = fx
        .store
        .revive_failed(Duration::from_hours(1), 10)
        .await
        .expect("revive");
    assert_eq!(paused.revived, 0);
    assert_eq!(fx.state(owner).await.status, "FAILED");

    fx.run(&RESUME, &[&ROOM]).await;
    let resumed = fx
        .store
        .revive_failed(Duration::from_hours(1), 10)
        .await
        .expect("revive");
    assert_eq!(resumed.revived, 1);
    assert_eq!(fx.state(owner).await.status, "PENDING");
}
