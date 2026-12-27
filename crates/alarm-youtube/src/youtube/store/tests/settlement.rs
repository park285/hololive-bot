use std::time::{Duration, Instant};

use hololive_db::postgres::{self, Querier, Statement};

use super::{ApplyOutcome, FailureCause, Fixture, StoreError, admission, started};
use crate::youtube::lifecycle::Failure;
use crate::youtube::store::apply::readback_until;
use crate::youtube::store::{ApplyError, CommitAdjudication, SETTLEMENT_DEADLINE};

const SETTLEMENT_LIMIT: Duration = Duration::from_secs(8);
const REJECTED: FailureCause<'static> = FailureCause {
    failure: Failure::Retryable {
        retry_after: Duration::ZERO,
    },
    reason: "provider_transport",
};
const LOCK_DELIVERY: Statement =
    Statement::asset("SELECT id FROM youtube_notification_delivery WHERE id = $1 FOR UPDATE");
const CANCEL_BLOCKED: Statement = Statement::asset(
    "SELECT pg_cancel_backend(pid) FROM pg_locks
     WHERE NOT granted AND pg_backend_pid() = ANY(pg_blocking_pids(pid))",
);

async fn while_locked<T>(fx: &Fixture, delivery: i64, settlement: impl Future<Output = T>) -> T {
    let mut lease = fx.admin().acquire().await.expect("blocker");
    let blocker = lease.transaction().await.expect("blocker transaction");
    blocker
        .query_one(&LOCK_DELIVERY, &[&delivery])
        .await
        .expect("row lock");
    let settled = tokio::time::timeout(SETTLEMENT_LIMIT, settlement)
        .await
        .expect("the settlement outlived its budget");
    blocker.rollback().await.expect("release the row lock");
    settled
}

#[tokio::test]
async fn a_blocked_completion_ends_within_its_budget_and_stays_sending() {
    let fx = Fixture::new().await;
    let (operation, frozen) = started(&fx, "video-0001", "base-request-1").await;
    let admitted = admission(&frozen);
    let owner = operation.groups()[0].owner.id;
    let sending = fx.state(owner).await;

    let miss = while_locked(
        &fx,
        owner,
        Box::pin(fx.store.complete_sent(&operation, &admitted)),
    )
    .await
    .expect_err("blocked completion");

    assert_eq!(miss.result.outcome, ApplyOutcome::Indeterminate, "{miss}");
    assert_eq!(sending.status, "SENDING");
    assert_eq!(fx.state(owner).await, sending);
    fx.store
        .complete_sent(&operation, &admitted)
        .await
        .expect("the fence still admits the completion");
}

#[tokio::test]
async fn a_blocked_started_failure_ends_within_its_budget_and_stays_sending() {
    let fx = Fixture::new().await;
    let (operation, _) = started(&fx, "video-0001", "base-request-1").await;
    let owner = operation.groups()[0].owner.id;
    let sending = fx.state(owner).await;

    let miss = while_locked(
        &fx,
        owner,
        Box::pin(fx.store.apply_started_failure(&operation, REJECTED)),
    )
    .await
    .expect_err("blocked failure");

    assert_eq!(miss.result.outcome, ApplyOutcome::Indeterminate, "{miss}");
    assert_eq!(sending.status, "SENDING");
    assert_eq!(fx.state(owner).await, sending);
    fx.store
        .apply_started_failure(&operation, REJECTED)
        .await
        .expect("the fence still admits the failure");
}

#[tokio::test]
async fn a_blocked_prepared_failure_ends_within_its_budget_and_keeps_the_claim() {
    let fx = Fixture::new().await;
    let delivery = fx.pending("video-0001").await;
    let (active, outboxes) = fx.prepared().await;
    let claimed = fx.state(delivery).await;

    let miss = while_locked(
        &fx,
        delivery,
        Box::pin(
            fx.store
                .apply_prepared_failure(&active, &outboxes, REJECTED),
        ),
    )
    .await
    .expect_err("blocked failure");

    assert_eq!(miss.result.outcome, ApplyOutcome::Indeterminate, "{miss}");
    assert_eq!(fx.state(delivery).await, claimed);
    fx.store
        .apply_prepared_failure(&active, &outboxes, REJECTED)
        .await
        .expect("the fence still admits the failure");
}

#[tokio::test]
async fn a_blocked_reissue_ends_within_its_budget_and_keeps_the_generation() {
    let fx = Fixture::new().await;
    let (operation, frozen) = started(&fx, "video-0001", "base-request-1").await;
    let owner = operation.groups()[0].owner.id;
    let sending = fx.state(owner).await;

    let miss = while_locked(
        &fx,
        owner,
        Box::pin(
            fx.store
                .advance_request_generation(&operation, frozen.clone()),
        ),
    )
    .await
    .expect_err("blocked reissue");

    std::assert_matches!(miss, StoreError::Db(_));
    assert_eq!(sending.status, "SENDING");
    assert_eq!(fx.state(owner).await, sending);
    let stored = fx
        .store
        .load_frozen_requests(&operation.owner_ids())
        .await
        .expect("frozen requests");
    assert_eq!(stored, [frozen]);
}

async fn ready_at_cutoff(evidence: Result<(), StoreError>) -> ApplyError {
    let budget = Duration::from_secs(1);
    let deadline = tokio::time::Instant::now() + budget;
    let (send, receive) = tokio::sync::oneshot::channel();
    let mut read = std::pin::pin!(readback_until(deadline.into_std(), async {
        receive.await.expect("evidence")
    }));
    tokio::select! {
        biased;
        result = &mut read => panic!("completed before evidence: {result:?}"),
        () = std::future::ready(()) => {}
    }
    tokio::time::advance(budget).await;
    send.send(evidence).expect("reader");
    read.await
        .map_err(ApplyError::unconfirmed)
        .expect_err("expired readback")
}

#[tokio::test(start_paused = true)]
async fn a_mismatch_first_observed_at_the_cutoff_is_not_proof_of_mixed_state() {
    let missing = StoreError::Atomicity {
        action: "complete sent",
        detail: "SENT ledger is absent".to_owned(),
    };
    let miss = ready_at_cutoff(Err(missing)).await;
    assert_eq!(miss.result.outcome, ApplyOutcome::Indeterminate);
    assert_eq!(miss.result.commit, Some(CommitAdjudication::Indeterminate));
    std::assert_matches!(
        miss.error,
        StoreError::Db(postgres::Error::DeadlineExceeded)
    );
}

#[tokio::test(start_paused = true)]
async fn the_cutoff_rejects_late_success_but_preserves_a_database_failure() {
    let miss = ready_at_cutoff(Ok(())).await;
    assert_eq!(miss.result.commit, Some(CommitAdjudication::Indeterminate));
    std::assert_matches!(
        miss.error,
        StoreError::Db(postgres::Error::DeadlineExceeded)
    );

    let failure = ready_at_cutoff(Err(StoreError::Db(postgres::Error::Discarded))).await;
    assert_eq!(
        failure.result.commit,
        Some(CommitAdjudication::Indeterminate)
    );
    std::assert_matches!(failure.error, StoreError::Db(postgres::Error::Discarded));
}

#[tokio::test]
async fn a_completion_that_cannot_be_read_back_is_not_reported_as_mixed() {
    let fx = Fixture::new().await;
    let (operation, frozen) = started(&fx, "video-0001", "base-request-1").await;
    let admitted = admission(&frozen);

    let breach = fx
        .store
        .confirm_sent(&operation, &admitted, Instant::now() + SETTLEMENT_DEADLINE)
        .await
        .expect_err("the ledger holds no SENT row");
    std::assert_matches!(breach.error, StoreError::Atomicity { .. });
    assert_eq!(breach.result.outcome, ApplyOutcome::Indeterminate);
    assert_eq!(breach.result.commit, Some(CommitAdjudication::Mixed));

    fx.store
        .complete_sent(&operation, &admitted)
        .await
        .expect("completion");
    let unread = fx
        .store
        .confirm_sent(&operation, &admitted, Instant::now())
        .await
        .expect_err("no budget is left for the read-back");
    std::assert_matches!(unread.error, StoreError::Db(_));
    assert_eq!(unread.result.outcome, ApplyOutcome::Indeterminate);
    assert_eq!(
        unread.result.commit,
        Some(CommitAdjudication::Indeterminate)
    );
}

#[tokio::test]
async fn a_quarantine_that_cannot_be_read_back_is_not_reported_as_mixed() {
    let (fx, pool) = Fixture::reserving_one_connection().await;
    let (operation, _) = started(&fx, "video-0001", "base-request-1").await;
    let keys = [operation.groups()[0].key.clone()];

    let breach = fx
        .store
        .confirm_quarantine(&keys)
        .await
        .expect_err("the ledger holds no QUARANTINED row");
    std::assert_matches!(breach.error, StoreError::Atomicity { .. });
    assert_eq!(breach.result.outcome, ApplyOutcome::Indeterminate);
    assert_eq!(breach.result.commit, Some(CommitAdjudication::Mixed));

    pool.close();
    let unread = fx
        .store
        .confirm_quarantine(&keys)
        .await
        .expect_err("a closed pool cannot serve the read-back");
    std::assert_matches!(unread.error, StoreError::Db(_));
    assert_eq!(unread.result.outcome, ApplyOutcome::Indeterminate);
    assert_eq!(
        unread.result.commit,
        Some(CommitAdjudication::Indeterminate)
    );
}

#[tokio::test]
async fn an_interrupted_completion_is_read_back_and_retried_on_the_reserved_connection() {
    let (fx, pool) = Fixture::reserving_one_connection().await;
    let (operation, frozen) = started(&fx, "video-0001", "base-request-1").await;
    let admitted = admission(&frozen);
    let owner = operation.groups()[0].owner.id;
    let held = pool.acquire().await.expect("ordinary capacity");
    let mut lease = fx.admin().acquire().await.expect("blocker");
    let blocker = lease.transaction().await.expect("blocker transaction");
    blocker
        .query_one(&LOCK_DELIVERY, &[&owner])
        .await
        .expect("row lock");

    let interrupt = async {
        while blocker
            .query_opt(&CANCEL_BLOCKED, &[])
            .await
            .expect("cancel the blocked statement")
            .is_none()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        blocker.rollback().await.expect("release the row lock");
    };
    let (settled, ()) = tokio::time::timeout(SETTLEMENT_LIMIT, async {
        tokio::join!(
            Box::pin(fx.store.complete_sent(&operation, &admitted)),
            interrupt
        )
    })
    .await
    .expect("the settlement outlived its budget");

    drop(held);
    let result = settled.expect("completion after the interruption");
    assert_eq!(result.outcome, ApplyOutcome::Applied);
    assert_eq!(fx.state(owner).await.status, "SENT");
}
