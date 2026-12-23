use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime};

use hololive_db::postgres::{Querier, Statement};
use hololive_model::contracts::youtube::OutboxKind;

use super::{Fixture, HANDOFF, ROOM, SET_STATUS, admission, started};
use crate::youtube::store::{
    AGGREGATE_FAILED_ERROR, ApplyOutcome, CleanupCursor, CleanupGuard, HandoffClaim,
    HandoffFailure, HandoffReason, SETTLEMENT_DEADLINE, StoreError,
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
    let owner = operation.groups()[0].owner.clone();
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
    assert!(matches!(refused.error, StoreError::GenerationExhausted));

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
    assert!(
        matches!(closed.error, StoreError::HandoffClosed(_)),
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
async fn migration_019_contract_revert_and_reapply_pass_on_postgres19() {
    const CONTRACT_019: Statement = Statement::asset(include_str!(
        "../../../../../../hololive/hololive-api/scripts/migrations/contracts/019_epoch4_handoff_settlement_proof.sql"
    ));
    const REVERT_019: &str = include_str!(
        "../../../../../../hololive/hololive-api/scripts/migrations/revert/019_epoch4_handoff_settlement_proof.sql"
    );
    const APPLY_019: &str = include_str!(
        "../../../../../../hololive/hololive-api/scripts/migrations/019_epoch4_handoff_settlement_proof.sql"
    );
    const REVERT_020: &str = include_str!(
        "../../../../../../hololive/hololive-api/scripts/migrations/revert/020_epoch4_drop_notification_template_go_backup.sql"
    );
    const REVERT_021: &str = include_str!(
        "../../../../../../hololive/hololive-api/scripts/migrations/revert/021_epoch4_alarm_kakao_card_route.sql"
    );

    let fx = Fixture::new().await;
    let lease = fx.admin().acquire().await.expect("admin lease");
    lease.batch_execute(REVERT_021).await.expect("revert 021");
    lease.batch_execute(REVERT_020).await.expect("revert 020");
    let before: bool = lease
        .query_one(&CONTRACT_019, &[])
        .await
        .expect("contract 019 before revert")
        .get(0);
    assert!(before, "expected 019 contract to pass after bootstrap");

    lease.batch_execute(REVERT_019).await.expect("revert 019");
    let reverted: bool = lease
        .query_one(&CONTRACT_019, &[])
        .await
        .expect("contract 019 after revert")
        .get(0);
    assert!(!reverted, "expected 019 contract to fail after revert");

    lease.batch_execute(APPLY_019).await.expect("reapply 019");
    let reapplied: bool = lease
        .query_one(&CONTRACT_019, &[])
        .await
        .expect("contract 019 after reapply")
        .get(0);
    assert!(reapplied, "expected 019 contract to pass after reapply");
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

    assert_eq!(revived.revived_deliveries, 0);
    assert_eq!(fx.state(owner).await.status, "FAILED");
}
