use crate::youtube::store::connection::SETTLEMENT_DEADLINE;
use std::assert_matches;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

use hololive_db::postgres::{Querier, Statement};
use hololive_model::contracts::youtube::OutboxKind;

use super::{Fixture, HANDOFF, ROOM, SET_STATUS, admission, started};
use crate::youtube::store::apply::{Attempted, Plan, Transition, apply_rows};
use crate::youtube::store::claim::completion_transitions;
use crate::youtube::store::{
    AGGREGATE_FAILED_ERROR, ApplyError, ApplyOutcome, ApplyResult, CleanupCursor, CleanupGuard,
    CommitAdjudication, HandoffClaim, HandoffFailure, HandoffReason, Store, StoreError,
};

const DUE: Statement = Statement::asset(
    "UPDATE youtube_notification_send_request SET handoff_next_check_at = now() - INTERVAL '1 second' WHERE base_id = $1",
);
const AGGREGATE: Statement = Statement::asset(
    "SELECT status || ':' || COALESCE(error, '') || ':' || (terminal_at IS NOT NULL)
     FROM youtube_notification_outbox WHERE id = $1",
);
const PAUSED: Statement =
    Statement::asset("SELECT count(*) FROM kakao_room_delivery_pauses WHERE room_id = $1");
const RESUME: Statement =
    Statement::asset("DELETE FROM kakao_room_delivery_pauses WHERE room_id = $1");
const FAIL_WITH: Statement = Statement::asset(
    "UPDATE youtube_notification_delivery SET status = 'FAILED', error = $2 WHERE id = $1",
);
const OUTBOX_STATUS: Statement =
    Statement::asset("UPDATE youtube_notification_outbox SET status = $2 WHERE id = $1");
const LEDGER_ROWS: Statement =
    Statement::asset("SELECT count(*) FROM youtube_notification_delivery_ledger");
const LEDGER_STATUSES: Statement = Statement::asset(
    "SELECT COALESCE(string_agg(status, ',' ORDER BY status), '') FROM youtube_notification_delivery_ledger",
);
const BUMP_VERSION: Statement = Statement::asset(
    "UPDATE youtube_notification_delivery SET row_version = row_version + 1 WHERE id = $1",
);
const TRACK: Statement = Statement::asset(
    "INSERT INTO youtube_content_alarm_tracking
         (kind, content_id, channel_id, detected_at, canonical_content_id, alarm_latency_millis)
     VALUES ('NEW_SHORT', 'abcdefghijk', 'UCchannel', now(), 'short:abcdefghijk', 1500)",
);
const REASON: HandoffReason<'static> = HandoffReason {
    code: "ROOM_NOT_JOINED",
    detail: "bot left the room",
};

async fn aggregate(fx: &Fixture, outbox_id: i64) -> String {
    fx.scalar(&AGGREGATE, &[&outbox_id]).await
}

async fn handoff(fx: &Fixture, base: &str) -> (Option<String>, i32, bool) {
    let lease = fx.admin().acquire().await.expect("lease");
    let row = Querier::query_one(&lease, &HANDOFF, &[&base])
        .await
        .expect("handoff");
    (row.get(0), row.get(1), row.get(2))
}

async fn sent_claim(fx: &Fixture, content_id: &str) -> (HandoffClaim, i64, i64) {
    let base = format!("base-{content_id}");
    let (operation, frozen) = started(fx, content_id, &base).await;
    fx.store
        .complete_sent(&operation, &admission(&frozen))
        .await
        .expect("complete sent");
    let owner = operation.deliveries()[0].row.clone();
    fx.run(&DUE, &[&base]).await;
    let mut claims = fx
        .store
        .claim_handoff_due(8, Duration::from_secs(30))
        .await
        .expect("claim due");
    assert_eq!(claims.len(), 1);
    (claims.remove(0), owner.id, owner.outbox_id)
}

#[tokio::test]
async fn the_aggregate_projects_pending_then_failed_then_sent() {
    let fx = Fixture::new().await;
    let outbox = fx.outbox("video-0001", Duration::ZERO).await;
    let first = fx.delivery(outbox, ROOM).await;
    let second = fx.delivery(outbox, "room-2").await;
    fx.run(&SET_STATUS, &[&first, &"SENT"]).await;
    fx.run(&SET_STATUS, &[&second, &"SENT"]).await;
    assert_eq!(
        fx.store
            .pending_aggregate_outbox_ids(8)
            .await
            .expect("pending"),
        [outbox]
    );

    let failed = format!("FAILED:{AGGREGATE_FAILED_ERROR}:true");
    for (statuses, expected) in [
        (["SENT", "PENDING"], "PENDING::false"),
        (["SENT", "SENDING"], "PENDING::false"),
        (["SENT", "QUARANTINED"], failed.as_str()),
        (["FAILED", "SENT"], failed.as_str()),
        (["SENT", "SENT"], "SENT::true"),
    ] {
        fx.run(&SET_STATUS, &[&first, &statuses[0]]).await;
        fx.run(&SET_STATUS, &[&second, &statuses[1]]).await;
        fx.store
            .sync_outbox_aggregates(&[outbox, outbox])
            .await
            .expect("sync");
        assert_eq!(aggregate(&fx, outbox).await, expected, "{statuses:?}");
    }
    assert_eq!(
        fx.store
            .pending_aggregate_outbox_ids(8)
            .await
            .expect("pending"),
        Vec::<i64>::new()
    );
}

#[tokio::test]
async fn a_handoff_check_is_fenced_by_its_claim_token() {
    let fx = Fixture::new().await;
    let (claim, owner, _) = sent_claim(&fx, "video-0001").await;
    assert_eq!(claim.iris_request_id, "iris-1");
    assert_eq!(claim.member_ids, [owner]);
    assert_eq!(claim.sent_members, BTreeMap::from([(owner, 3)]));

    let rescheduled = fx
        .store
        .reschedule_handoff(&claim, Duration::from_secs(1), Duration::from_mins(10))
        .await
        .expect("reschedule");
    assert_eq!(rescheduled.outcome, ApplyOutcome::Applied);
    let replay = fx
        .store
        .complete_handoff(&claim)
        .await
        .expect_err("old token");
    assert_eq!(replay.result.outcome, ApplyOutcome::Conflict);
    std::assert_matches!(replay.error, StoreError::Fence(_));
    assert_eq!(
        handoff(&fx, &claim.base_id).await,
        (Some("iris-1".to_owned()), 0, true)
    );

    fx.run(&DUE, &[&claim.base_id]).await;
    let fresh = fx
        .store
        .claim_handoff_due(8, Duration::from_secs(30))
        .await
        .expect("claim")
        .remove(0);
    let completed = fx.store.complete_handoff(&fresh).await.expect("complete");
    assert_eq!(completed.outcome, ApplyOutcome::Applied);
    assert_eq!(
        handoff(&fx, &claim.base_id).await,
        (Some("iris-1".to_owned()), 0, false)
    );
    assert_eq!(
        fx.store
            .claim_handoff_due(8, Duration::from_secs(30))
            .await
            .expect("none"),
        []
    );
}

#[tokio::test]
async fn reissuing_a_handoff_returns_the_rows_to_pending_under_the_next_generation() {
    let fx = Fixture::new().await;
    let (claim, owner, _) = sent_claim(&fx, "video-0001").await;
    let mut exhausted = claim.clone();
    exhausted.generation = 2;
    let refused = fx
        .store
        .settle_handoff(&exhausted, HandoffFailure::Reissue, REASON)
        .await
        .expect_err("exhausted");
    assert_matches!(refused.error, StoreError::GenerationExhausted);

    let applied = fx
        .store
        .settle_handoff(&claim, HandoffFailure::Reissue, REASON)
        .await
        .expect("reissue");

    assert_eq!(applied.outcome, ApplyOutcome::Applied);
    let state = fx.state(owner).await;
    assert_eq!(
        (state.status.as_str(), state.error.as_str()),
        ("PENDING", "ROOM_NOT_JOINED: bot left the room")
    );
    assert_eq!(handoff(&fx, &claim.base_id).await, (None, 1, false));
    assert_eq!(fx.scalar::<i64>(&LEDGER_ROWS, &[]).await, 0);
    let replay = fx
        .store
        .settle_handoff(&claim, HandoffFailure::Reissue, REASON)
        .await
        .expect_err("replayed claim");
    assert_eq!(replay.result.outcome, ApplyOutcome::Conflict);
}

#[tokio::test]
async fn a_room_pause_fails_the_rows_pauses_the_room_and_closes_the_check() {
    let fx = Fixture::new().await;
    let (claim, owner, outbox) = sent_claim(&fx, "video-0001").await;

    fx.store
        .settle_handoff(&claim, HandoffFailure::PauseRoom, REASON)
        .await
        .expect("pause");

    assert_eq!(fx.state(owner).await.status, "FAILED");
    assert_eq!(fx.scalar::<i64>(&PAUSED, &[&ROOM]).await, 1);
    assert_eq!(
        aggregate(&fx, outbox).await,
        format!("FAILED:{AGGREGATE_FAILED_ERROR}:true")
    );
    assert_eq!(
        handoff(&fx, &claim.base_id).await,
        (Some("iris-1".to_owned()), 0, false)
    );
}

#[tokio::test]
async fn cleanup_deletes_ledgered_terminal_outboxes_and_guards_unledgered_ones() {
    let fx = Fixture::new().await;
    let (_, _, ledgered) = sent_claim(&fx, "video-0001").await;
    let bare = fx.outbox("video-0002", Duration::ZERO).await;
    let child = fx.delivery(bare, ROOM).await;
    fx.run(&SET_STATUS, &[&child, &"SENT"]).await;
    fx.store
        .sync_outbox_aggregates(&[ledgered, bare])
        .await
        .expect("sync");

    let cutoff = SystemTime::now() + Duration::from_hours(1);
    let report = fx
        .store
        .cleanup_terminal_outboxes(cutoff, CleanupCursor::default(), 10)
        .await
        .expect("cleanup");

    assert_eq!((report.examined, report.deleted, report.guarded), (2, 1, 1));
    assert_eq!(
        report.guards,
        BTreeMap::from([(CleanupGuard::LedgerMissing, 1)])
    );
    assert_eq!(report.next.outbox_id, bare);
    assert_eq!(aggregate(&fx, bare).await, "SENT::true");
}

#[tokio::test]
async fn cleanup_keeps_an_outbox_whose_delivery_is_locked_by_another_writer() {
    const LOCK_DELIVERY: Statement =
        Statement::asset("SELECT id FROM youtube_notification_delivery WHERE id = $1 FOR UPDATE");
    let fx = Fixture::new().await;
    let (_, delivery, outbox) = sent_claim(&fx, "video-0001").await;
    fx.store
        .sync_outbox_aggregates(&[outbox])
        .await
        .expect("sync");
    let cutoff = SystemTime::now() + Duration::from_hours(1);
    let mut writer = fx.admin().acquire().await.expect("lease");
    let tx = writer.transaction().await.expect("transaction");
    tx.query(&LOCK_DELIVERY, &[&delivery]).await.expect("lock");

    let held = fx
        .store
        .cleanup_terminal_outboxes(cutoff, CleanupCursor::default(), 10)
        .await
        .expect("cleanup beside a writer");
    tx.rollback().await.expect("release");
    let released = fx
        .store
        .cleanup_terminal_outboxes(cutoff, CleanupCursor::default(), 10)
        .await
        .expect("cleanup");

    assert_eq!((held.deleted, held.guarded), (0, 1));
    assert_eq!(
        held.guards,
        BTreeMap::from([(CleanupGuard::IncompleteLogicalGroup, 1)])
    );
    assert_eq!((released.deleted, released.guarded), (1, 0));
}

#[tokio::test]
async fn terminal_short_results_count_rooms_and_join_failure_reasons() {
    let fx = Fixture::new().await;
    let outbox = fx
        .outbox_of(OutboxKind::NewShort, "abcdefghijk", Duration::ZERO)
        .await;
    let sent = fx.delivery(outbox, ROOM).await;
    let failed = fx.delivery(outbox, "room-2").await;
    let other = fx.delivery(outbox, "room-3").await;
    fx.run(&SET_STATUS, &[&sent, &"SENT"]).await;
    fx.run(&FAIL_WITH, &[&failed, &"boom"]).await;
    fx.run(&FAIL_WITH, &[&other, &"anvil"]).await;
    fx.run(&OUTBOX_STATUS, &[&outbox, &"FAILED"]).await;

    let mut results = fx
        .store
        .load_terminal_results(&[outbox, outbox])
        .await
        .expect("load");
    fx.store
        .attach_terminal_tracking(&mut results)
        .await
        .expect("tracking");

    assert_eq!(results.len(), 1);
    let result = &results[0];
    assert_eq!(
        (
            result.target_room_count,
            result.successful_room_count,
            result.failed_room_count
        ),
        (3, 1, 2)
    );
    assert_eq!(result.aggregated_fail_reason, "anvil | boom");
    assert_eq!(result.tracking, None);

    fx.run(&TRACK, &[]).await;
    fx.store
        .attach_terminal_tracking(&mut results)
        .await
        .expect("tracking");
    let tracking = results[0].tracking.as_ref().expect("tracked");
    assert_eq!(tracking.alarm_latency_millis, Some(1500));
}

#[tokio::test]
async fn the_queue_snapshot_counts_ready_rows() {
    let fx = Fixture::new().await;
    fx.pending("video-0001").await;

    let snapshot = fx.store.queue_snapshot(10).await.expect("snapshot");

    assert_eq!((snapshot.depth, snapshot.expired_pending), (1, 0));
}

#[tokio::test]
async fn a_quarantined_handoff_replaces_the_sent_ledger_row() {
    let fx = Fixture::new().await;
    let (claim, owner, _) = sent_claim(&fx, "video-0001").await;
    assert_eq!(fx.scalar::<String>(&LEDGER_STATUSES, &[]).await, "SENT");

    fx.store
        .settle_handoff(&claim, HandoffFailure::Quarantine, REASON)
        .await
        .expect("quarantine");

    assert_eq!(fx.state(owner).await.status, "QUARANTINED");
    assert_eq!(
        fx.scalar::<String>(&LEDGER_STATUSES, &[]).await,
        "QUARANTINED"
    );
    assert_eq!(
        handoff(&fx, &claim.base_id).await,
        (Some("iris-1".to_owned()), 0, false)
    );
}

#[tokio::test]
async fn a_member_changed_after_the_claim_closes_the_check_without_a_transition() {
    let fx = Fixture::new().await;
    let (claim, owner, _) = sent_claim(&fx, "video-0001").await;
    fx.run(&BUMP_VERSION, &[&owner]).await;

    let closed = fx
        .store
        .settle_handoff(&claim, HandoffFailure::Exhaust, REASON)
        .await
        .expect_err("closed");

    assert_eq!(closed.result.outcome, ApplyOutcome::Conflict);
    assert_matches!(
        closed.error,
        StoreError::HandoffClosed(_),
        "{}",
        closed.error
    );
    assert_eq!(fx.state(owner).await.status, "SENT");
    assert_eq!(fx.scalar::<String>(&LEDGER_STATUSES, &[]).await, "SENT");
    assert_eq!(
        handoff(&fx, &claim.base_id).await,
        (Some("iris-1".to_owned()), 0, false)
    );
}

async fn check_closed_proof(fx: &Fixture, claim: &HandoffClaim) {
    assert_eq!(
        handoff(fx, &claim.base_id).await,
        (Some(claim.iris_request_id.clone()), claim.generation, false)
    );
    let closed = fx
        .store
        .adjudicate_handoff_commit_for_test(claim, HandoffFailure::Exhaust, true)
        .await
        .expect_err("closed check");
    assert_eq!(
        closed.result.commit,
        Some(CommitAdjudication::ConfirmedPost)
    );
    std::assert_matches!(closed.error, StoreError::HandoffClosed(_));
    let wrong_action = fx
        .store
        .adjudicate_handoff_commit_for_test(claim, HandoffFailure::Exhaust, false)
        .await
        .expect_err("closure is not exhaustion");
    assert_eq!(
        wrong_action.result.commit,
        Some(CommitAdjudication::Conflict)
    );
    let stale = fx
        .store
        .complete_handoff(claim)
        .await
        .expect_err("stale caller");
    std::assert_matches!(stale.error, StoreError::Fence(_));
}

struct SentPair {
    claim: HandoffClaim,
    owner: i64,
    sibling: i64,
    owner_state: super::State,
    sibling_state: super::State,
}

impl SentPair {
    async fn new(fx: &Fixture) -> Self {
        let (claim, owner, _) = sent_claim(fx, "video-0001").await;
        let sibling = fx.pending("video-0002").await;
        fx.run(&SET_STATUS, &[&sibling, &"SENT"]).await;
        Self {
            claim,
            owner,
            sibling,
            owner_state: fx.state(owner).await,
            sibling_state: fx.state(sibling).await,
        }
    }

    async fn assert_closed(&self, fx: &Fixture, source: i64) {
        const SOURCE: Statement = Statement::asset(
            "SELECT source_delivery_id FROM youtube_notification_delivery_ledger WHERE status = 'SENT'",
        );
        assert_eq!(fx.state(self.owner).await, self.owner_state);
        assert_eq!(fx.state(self.sibling).await, self.sibling_state);
        assert_eq!(fx.scalar::<i64>(&SOURCE, &[]).await, source);
        check_closed_proof(fx, &self.claim).await;
    }
}

async fn foreign_source(reschedule: bool) {
    const REPLACE: Statement = Statement::asset(
        "UPDATE youtube_notification_delivery_ledger SET source_delivery_id = $2
         WHERE source_delivery_id = $1 AND status = 'SENT'",
    );
    let fx = Fixture::new().await;
    let pair = SentPair::new(&fx).await;
    assert_eq!(fx.run(&REPLACE, &[&pair.owner, &pair.sibling]).await, 1);
    let result = if reschedule {
        fx.store
            .reschedule_handoff(&pair.claim, Duration::from_secs(1), Duration::from_mins(10))
            .await
    } else {
        fx.store.complete_handoff(&pair.claim).await
    };
    let error = result.expect_err("ledger source changed");
    assert_eq!(error.result.outcome, ApplyOutcome::Conflict);
    std::assert_matches!(error.error, StoreError::HandoffClosed(miss)
        if miss.has(super::Reason::MembershipChanged));
    pair.assert_closed(&fx, pair.sibling).await;
}

#[tokio::test]
async fn completion_cannot_confirm_another_deliverys_ledger() {
    foreign_source(false).await;
}

#[tokio::test]
async fn reschedule_cannot_reopen_another_deliverys_ledger() {
    foreign_source(true).await;
}

async fn wait_for_blocked_reader(blocker: &impl Querier) {
    const WAITING: Statement = Statement::asset(
        "SELECT EXISTS (SELECT 1 FROM pg_locks
         WHERE NOT granted AND pg_backend_pid() = ANY(pg_blocking_pids(pid)))",
    );
    tokio::time::timeout(SETTLEMENT_DEADLINE, async {
        while !blocker
            .query_one(&WAITING, &[])
            .await
            .expect("lock wait")
            .get::<_, bool>(0)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the reader took the row lock");
}

async fn changed_owner(change: &Statement, unbound: bool) {
    let fx = Fixture::new().await;
    let mut pair = SentPair::new(&fx).await;
    if unbound {
        pair.owner_state.send_request_id = None;
    }
    let mut admin = fx.admin().acquire().await.expect("blocker");
    let tx = admin.transaction().await.expect("transaction");
    assert_eq!(
        tx.execute(change, &[&pair.owner])
            .await
            .expect("move owner"),
        1
    );
    let settle = fx
        .store
        .settle_handoff(&pair.claim, HandoffFailure::Exhaust, REASON);
    let unlock = async {
        wait_for_blocked_reader(&tx).await;
        tx.commit().await.expect("release row");
    };
    let (result, ()) = tokio::join!(settle, unlock);
    let error = result.expect_err("detached owner");
    std::assert_matches!(error.error, StoreError::HandoffClosed(_));
    pair.assert_closed(&fx, pair.owner).await;
}

#[tokio::test]
async fn a_changed_request_binding_while_locking_the_members_cannot_exhaust_the_delivery() {
    const UNBIND: Statement = Statement::asset(
        "UPDATE youtube_notification_delivery SET send_request_id = NULL WHERE id = $1",
    );
    changed_owner(&UNBIND, true).await;
}

#[tokio::test]
async fn a_changed_owner_key_while_locking_the_members_cannot_clear_the_old_ledger() {
    const MOVE: Statement = Statement::asset(
        "UPDATE youtube_notification_delivery SET room_id = 'room-2' WHERE id = $1",
    );
    changed_owner(&MOVE, false).await;
}

#[tokio::test]
async fn unknown_commit_waits_for_the_original_request_writer_before_reporting_pre_state() {
    const CLOSE_CHECK: Statement = Statement::asset(
        "UPDATE youtube_notification_send_request
         SET handoff_next_check_at = NULL, handoff_checked_at = clock_timestamp(),
             handoff_settled_action = 'closed', handoff_settled_claim_xid = xmin::text
         WHERE base_id = $1",
    );
    for commit in [true, false] {
        let fx = Fixture::new().await;
        let (claim, _, _) = sent_claim(&fx, "video-0001").await;
        let mut admin = fx.admin().acquire().await.expect("writer");
        let writer = admin.transaction().await.expect("transaction");
        assert_eq!(
            writer
                .execute(&CLOSE_CHECK, &[&claim.base_id])
                .await
                .expect("close"),
            1
        );
        let mut proof = std::pin::pin!(fx.store.adjudicate_handoff_commit_for_test(
            &claim,
            HandoffFailure::Exhaust,
            true
        ));
        tokio::select! {
            result = &mut proof => panic!("reported before the writer settled: {result:?}"),
            () = wait_for_blocked_reader(&writer) => {}
        }
        let expected = if commit {
            writer.commit().await.expect("commit");
            CommitAdjudication::ConfirmedPost
        } else {
            writer.rollback().await.expect("rollback");
            CommitAdjudication::ConfirmedPre
        };
        let result = proof.await.expect_err("not an applied exhaustion");
        assert_eq!(result.result.commit, Some(expected));
        assert_eq!(matches!(result.error, StoreError::HandoffClosed(_)), commit);
    }
}

async fn lost_commit(
    store: &Store,
    transitions: &[Transition],
    deadline: Instant,
    calls: &AtomicUsize,
) -> Result<ApplyResult, ApplyError> {
    const PLAN: Plan = Plan {
        action: "delivery readback",
        mixed: "mixed delivery states",
    };
    store
        .drive(&PLAN, Some(deadline), || async {
            calls.fetch_add(1, Ordering::Relaxed);
            Attempted {
                value: Some(()),
                transitions: transitions.to_vec(),
                rules: Vec::new(),
                outcome: Err(StoreError::Commit(
                    hololive_db::postgres::Error::DeadlineExceeded,
                )),
            }
        })
        .await
        .map(|driven| driven.result)
}

#[tokio::test]
async fn delivery_readback_does_not_retry_an_unresolved_completion() {
    for commit in [true, false] {
        let fx = Fixture::new().await;
        fx.pending("video-0002").await;
        let (operation, _) = started(&fx, "video-0001", "base-1").await;
        let transitions = completion_transitions(&operation).expect("envelope");
        assert_eq!(transitions.len(), 2);
        let mut admin = fx.admin().acquire().await.expect("writer");
        let writer = admin.transaction().await.expect("transaction");
        apply_rows(&writer, "complete sent", &transitions, None)
            .await
            .expect("stage completion");
        let calls = AtomicUsize::new(0);
        let deadline = Instant::now() + SETTLEMENT_DEADLINE;
        let mut proof = std::pin::pin!(lost_commit(&fx.store, &transitions, deadline, &calls));
        tokio::select! {
            result = &mut proof => panic!("premature verdict: {result:?}"),
            () = wait_for_blocked_reader(&writer) => {}
        }
        if commit {
            writer.commit().await.expect("commit");
            let result = proof.await.expect("confirmed");
            assert_eq!(result.outcome, ApplyOutcome::Applied);
            assert_eq!(result.commit, Some(CommitAdjudication::ConfirmedPost));
            assert_eq!(calls.load(Ordering::Relaxed), 1);
        } else {
            writer.rollback().await.expect("rollback");
            let error = proof.await.expect_err("no write committed");
            assert_eq!(error.result.commit, Some(CommitAdjudication::ConfirmedPre));
            assert_eq!(calls.load(Ordering::Relaxed), 2);
        }
    }
}

#[tokio::test]
async fn delivery_readback_does_not_block_revival_of_the_same_request() {
    use crate::youtube::lifecycle::Failure;
    use crate::youtube::store::failure::failure_transitions;

    const CANDIDATE: Statement = Statement::asset(
        "SELECT d.id FROM youtube_notification_delivery d
         JOIN youtube_notification_outbox o ON o.id = d.outbox_id
         WHERE d.status = 'FAILED' AND o.created_at >= now() - INTERVAL '10 minutes'
         FOR UPDATE OF d SKIP LOCKED",
    );
    const FIRST: Statement = Statement::asset(
        "SELECT id FROM youtube_notification_delivery WHERE id = $1 FOR UPDATE SKIP LOCKED",
    );
    let fx = Fixture::new().await;
    let stale = fx.outbox("video-0001", Duration::from_mins(20)).await;
    let first = fx.delivery(stale, ROOM).await;
    let (operation, _) = started(&fx, "video-0002", "base-1").await;
    let plan = failure_transitions(
        fx.store.retry,
        &operation,
        Failure::Permanent,
        "provider_rejected",
    )
    .expect("plan");
    assert_eq!(plan.transitions.len(), 2);
    let mut admin = fx.admin().acquire().await.expect("writer");
    apply_rows(&admin, "permanent failure", &plan.transitions, None)
        .await
        .expect("commit failure");
    let revival = admin.transaction().await.expect("revival");
    let fresh: i64 = revival
        .query_one(&CANDIDATE, &[])
        .await
        .expect("one fresh candidate")
        .get(0);
    assert!(first < fresh);
    let calls = AtomicUsize::new(0);
    let deadline = Instant::now() + SETTLEMENT_DEADLINE;
    let mut proof = std::pin::pin!(lost_commit(&fx.store, &plan.transitions, deadline, &calls));
    let result = tokio::select! {
        result = &mut proof => result,
        () = wait_for_blocked_reader(&revival) => {
            let available = revival.query_opt(&FIRST, &[&first]).await.expect("lock first row");
            revival.rollback().await.expect("release candidate");
            assert!(available.is_some(), "readback holds the first row while waiting for the second");
            proof.await
        }
    };
    assert_eq!(
        result.expect("committed failure").commit,
        Some(CommitAdjudication::ConfirmedPost)
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

async fn store_with_cancel_grace(fx: &Fixture) -> Store {
    use hololive_db::postgres::{CancelPolicy, Pool, fixture};

    let mut options = fixture::options();
    options.cancel = Some(CancelPolicy {
        cancel_delay: Duration::from_secs(10),
        deadline_delay: Duration::from_secs(11),
    });
    let pool = Pool::open(&fx.db.config(), &options)
        .await
        .expect("open pool");
    Store::new(pool, super::config()).expect("store")
}

async fn expect_readback_timeout<T: std::fmt::Debug>(
    writer: &impl Querier,
    deadline: Instant,
    mut proof: impl Future<Output = Result<T, ApplyError>> + Unpin,
) {
    tokio::select! {
        result = &mut proof => panic!("premature verdict: {result:?}"),
        () = wait_for_blocked_reader(writer) => {}
    }
    let limit = deadline + Duration::from_secs(1);
    let miss = tokio::time::timeout_at(limit.into(), proof)
        .await
        .expect("readback waited for cancellation grace")
        .expect_err("unknown");
    assert_eq!(miss.result.outcome, ApplyOutcome::Indeterminate);
    assert_eq!(miss.result.commit, Some(CommitAdjudication::Indeterminate));
}

#[tokio::test]
async fn delivery_readback_cannot_use_the_connection_cancel_grace_as_extra_budget() {
    let fx = Fixture::new().await;
    let (operation, _) = started(&fx, "video-0001", "base-1").await;
    let transitions = completion_transitions(&operation).expect("envelope");
    let store = store_with_cancel_grace(&fx).await;
    let mut admin = fx.admin().acquire().await.expect("writer");
    let writer = admin.transaction().await.expect("transaction");
    apply_rows(&writer, "complete sent", &transitions, None)
        .await
        .expect("stage completion");
    let calls = AtomicUsize::new(0);
    let deadline = Instant::now() + Duration::from_secs(2);
    let proof = lost_commit(&store, &transitions, deadline, &calls);
    expect_readback_timeout(&writer, deadline, std::pin::pin!(proof)).await;
    writer.rollback().await.expect("release writer");
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn admission_readback_cannot_use_the_connection_cancel_grace_as_extra_budget() {
    const HOLD: Statement = Statement::asset(
        "SELECT base_id FROM youtube_notification_send_request WHERE base_id = $1 FOR UPDATE",
    );
    let fx = Fixture::new().await;
    let (operation, frozen) = started(&fx, "video-0001", "base-1").await;
    let admitted = admission(&frozen);
    fx.store
        .complete_sent(&operation, &admitted)
        .await
        .expect("sent");
    let store = store_with_cancel_grace(&fx).await;
    let mut admin = fx.admin().acquire().await.expect("writer");
    let writer = admin.transaction().await.expect("transaction");
    writer
        .query_one(&HOLD, &[&frozen.base_id])
        .await
        .expect("hold request");
    let deadline = Instant::now() + Duration::from_secs(2);
    let proof = store.confirm_sent(&operation, &admitted, deadline);
    expect_readback_timeout(&writer, deadline, std::pin::pin!(proof)).await;
    writer.rollback().await.expect("release writer");
}

#[tokio::test]
async fn sent_confirmation_holds_the_request_until_ledger_readback_finishes() {
    const HOLD_LEDGER: Statement = Statement::asset(
        "SELECT source_delivery_id FROM youtube_notification_delivery_ledger FOR UPDATE",
    );
    const AVAILABLE: Statement = Statement::asset(
        "SELECT base_id FROM youtube_notification_send_request WHERE base_id = $1 FOR UPDATE SKIP LOCKED",
    );
    let fx = Fixture::new().await;
    let (operation, frozen) = started(&fx, "video-0001", "base-1").await;
    let admitted = admission(&frozen);
    fx.store
        .complete_sent(&operation, &admitted)
        .await
        .expect("sent");
    let mut admin = fx.admin().acquire().await.expect("blocker");
    let tx = admin.transaction().await.expect("transaction");
    tx.query_one(&HOLD_LEDGER, &[]).await.expect("hold ledger");
    let proof = fx
        .store
        .confirm_sent(&operation, &admitted, Instant::now() + SETTLEMENT_DEADLINE);
    let inspect = async {
        wait_for_blocked_reader(&tx).await;
        let unlocked = tx
            .query_opt(&AVAILABLE, &[&frozen.base_id])
            .await
            .expect("request lock");
        tx.rollback().await.expect("release ledger");
        unlocked.is_some()
    };
    let (result, available) = tokio::join!(proof, inspect);
    result.expect("confirmed admission");
    assert!(
        !available,
        "the handoff could change before the ledger read"
    );
}

#[tokio::test]
async fn reschedule_uses_the_earliest_pinned_send_without_rounding_to_milliseconds() {
    const STAGGER: Statement = Statement::asset(
        "UPDATE youtube_notification_delivery
         SET sent_at = TIMESTAMPTZ '2020-01-01 00:00:00.123456+00'
                       + CASE WHEN id = $1 THEN INTERVAL '1 microsecond' ELSE INTERVAL '0' END",
    );
    const CAPPED: Statement = Statement::asset(
        "SELECT handoff_next_check_at = TIMESTAMPTZ '2020-01-01 00:05:00.123456+00'
                AND handoff_checked_at IS NULL AND handoff_settled_action IS NULL
                AND handoff_settled_claim_xid IS NULL
         FROM youtube_notification_send_request WHERE base_id = $1",
    );
    let fx = Fixture::new().await;
    let first = fx.pending("video-0001").await;
    let (operation, frozen) = started(&fx, "video-0002", "base-1").await;
    fx.store
        .complete_sent(&operation, &admission(&frozen))
        .await
        .expect("sent");
    assert_eq!(fx.run(&STAGGER, &[&first]).await, 2);
    fx.run(&DUE, &[&frozen.base_id]).await;
    let claim = fx
        .store
        .claim_handoff_due(1, Duration::from_secs(30))
        .await
        .expect("claim")
        .remove(0);
    assert_eq!(claim.member_ids, frozen.member_ids);
    assert_eq!(claim.member_ids.len(), 2);
    fx.store
        .reschedule_handoff(&claim, Duration::from_secs(5), Duration::from_mins(5))
        .await
        .expect("reschedule");
    assert!(fx.scalar::<bool>(&CAPPED, &[&frozen.base_id]).await);
    let again = fx
        .store
        .claim_handoff_due(1, Duration::from_secs(30))
        .await
        .expect("due again");
    assert_eq!(again[0].sent_members, claim.sent_members);
}

#[tokio::test]
async fn settle_unknown_requires_matching_action_and_claim_xid() {
    let fx = Fixture::new().await;
    let (exhaust_claim, _, _) = sent_claim(&fx, "video-injective-1").await;
    fx.store
        .settle_handoff(&exhaust_claim, HandoffFailure::PauseRoom, REASON)
        .await
        .expect("pause room");
    let mismatched_action = fx
        .store
        .adjudicate_handoff_commit_for_test(&exhaust_claim, HandoffFailure::Exhaust, false)
        .await
        .expect_err("exhaust must not confirm pause_room");
    assert_eq!(
        mismatched_action.result.outcome,
        ApplyOutcome::Indeterminate
    );
    fx.run(&RESUME, &[&ROOM]).await;

    let (quarantine_claim, _, _) = sent_claim(&fx, "video-injective-2").await;
    fx.store
        .settle_handoff(&quarantine_claim, HandoffFailure::Quarantine, REASON)
        .await
        .expect("quarantine");
    let wrong_xid = quarantine_claim.clone().with_claim_xid("999999999");
    let mismatched_owner = fx
        .store
        .adjudicate_handoff_commit_for_test(&wrong_xid, HandoffFailure::Quarantine, false)
        .await
        .expect_err("wrong claim_xid must not confirm");
    assert_eq!(mismatched_owner.result.outcome, ApplyOutcome::Indeterminate);

    let confirmed = fx
        .store
        .adjudicate_handoff_commit_for_test(&quarantine_claim, HandoffFailure::Quarantine, false)
        .await
        .expect("matching action and claim_xid confirms");
    assert_eq!(confirmed.outcome, ApplyOutcome::Applied);

    let (complete_claim, _, _) = sent_claim(&fx, "video-injective-3").await;
    fx.store
        .complete_handoff(&complete_claim)
        .await
        .expect("complete handoff");
    let closed_vs_complete = fx
        .store
        .adjudicate_handoff_commit_for_test(&complete_claim, HandoffFailure::Exhaust, true)
        .await
        .expect_err("closed branch must not confirm complete");
    assert_eq!(
        closed_vs_complete.result.outcome,
        ApplyOutcome::Indeterminate
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baseline_detects_missing_settlement_proof_before_admitting_writers() {
    let files = hololive_dbtest::read_migrations(&hololive_dbtest::migrations_dir())
        .expect("migration files");
    let head = files.last().expect("latest migration");
    let fx = Fixture::new().await;
    let mut lease = fx.admin().acquire().await.expect("admin lease");
    for defect in [
        "DROP CONSTRAINT chk_youtube_send_request_handoff_settled",
        "DROP COLUMN handoff_settled_claim_xid",
        "DROP COLUMN handoff_settled_action",
    ] {
        let tx = lease.transaction().await.expect("begin");
        head.verify(&tx).await.expect("intact head schema");
        tx.batch_execute(&format!(
            "ALTER TABLE public.youtube_notification_send_request {defect}"
        ))
        .await
        .expect("remove settlement proof");
        let error = head.verify(&tx).await.expect_err(defect).to_string();
        assert!(
            error.ends_with("is not satisfied: youtube_delivery.settlement_proof"),
            "{defect}: {error}"
        );
        tx.rollback().await.expect("restore");
    }
}

#[tokio::test]
async fn a_completion_settled_by_a_later_handoff_check_is_still_confirmed() {
    for failure in [
        HandoffFailure::Quarantine,
        HandoffFailure::Exhaust,
        HandoffFailure::Reissue,
    ] {
        let fx = Fixture::new().await;
        let (operation, frozen) = started(&fx, "video-0001", "base-video-0001").await;
        let admitted = admission(&frozen);
        fx.store
            .complete_sent(&operation, &admitted)
            .await
            .expect("complete sent");
        fx.run(&DUE, &[&"base-video-0001"]).await;
        let claim = fx
            .store
            .claim_handoff_due(8, Duration::from_secs(30))
            .await
            .expect("claim due")
            .remove(0);
        fx.store
            .settle_handoff(&claim, failure, REASON)
            .await
            .expect("settle");

        fx.store
            .confirm_sent(&operation, &admitted, Instant::now() + SETTLEMENT_DEADLINE)
            .await
            .unwrap_or_else(|error| panic!("{failure:?}: {error}"));
    }
}

#[tokio::test]
async fn a_delivery_cancelled_by_a_room_pause_is_not_revived_after_the_resume() {
    let fx = Fixture::new().await;
    let (claim, owner, _) = sent_claim(&fx, "video-0001").await;
    let decision = hololive_store::iris::Decision::RoomNotJoined;
    let reason = HandoffReason {
        code: decision.code().map_or("", |code| code.as_str()),
        detail: decision.detail(),
    };
    fx.store
        .settle_handoff(&claim, HandoffFailure::PauseRoom, reason)
        .await
        .expect("pause");
    fx.run(&RESUME, &[&ROOM]).await;

    let revived = fx
        .store
        .revive_failed(Duration::from_hours(1), 10)
        .await
        .expect("revive");

    assert_eq!(revived.revived, 0);
    assert_eq!(fx.state(owner).await.status, "FAILED");
}
