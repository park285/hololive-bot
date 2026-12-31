use std::assert_matches;
use std::time::{Duration, Instant};

use hololive_alarm_core::handoff::{Disposition, Ledger, LedgerError, Settlement};
use hololive_db::postgres::Statement;
use hololive_model::contracts::youtube::OutboxKind;
use hololive_store::iris::{Code, Decision};

use super::Fixture;
use crate::youtube::engine::{HandoffError, Handoffs};
use crate::youtube::fence;
use crate::youtube::store::{ApplyError, ApplyOutcome, ApplyResult, HandoffClaim, StoreError};

const DUE: Statement = Statement::asset(
    "UPDATE youtube_notification_send_request SET handoff_next_check_at = now() - INTERVAL '1 second'
     WHERE handoff_request_id IS NOT NULL AND handoff_checked_at IS NULL",
);

#[test]
fn a_closed_youtube_check_is_terminal_through_both_error_paths() {
    let miss = || fence::check("handoff_reissue", &[1], &[]).expect_err("missing member");
    let apply = |error| {
        HandoffError::Apply(ApplyError {
            error,
            result: ApplyResult {
                outcome: ApplyOutcome::Conflict,
                touched_outbox_ids: Vec::new(),
                rules: Vec::new(),
                commit: None,
            },
        })
    };
    let closed = HandoffError::Store(StoreError::HandoffClosed(miss()));
    assert_eq!(closed.disposition(), Disposition::CheckClosed);
    assert_eq!(
        apply(StoreError::HandoffClosed(miss())).disposition(),
        Disposition::CheckClosed
    );
    assert_eq!(
        apply(StoreError::Fence(miss())).disposition(),
        Disposition::Recheck
    );
    assert_eq!(
        apply(StoreError::GenerationExhausted).disposition(),
        Disposition::Failed
    );
    assert_eq!(
        HandoffError::NotApplied(ApplyOutcome::Indeterminate).disposition(),
        Disposition::Recheck
    );
}

async fn sent_outbox(fx: &Fixture, video_id: &str) -> i64 {
    fx.subscribe("room-a", OutboxKind::NewVideo).await;
    let outbox = fx.video(OutboxKind::NewVideo, video_id, "handoff").await;
    fx.process().await;
    assert_eq!(fx.deliveries(outbox).await, ["room-a:SENT"]);
    outbox
}

async fn sent_claim(fx: &Fixture, video_id: &str) -> (Handoffs, HandoffClaim, i64) {
    let outbox = sent_outbox(fx, video_id).await;
    fx.run(&DUE, &[]).await;
    let handoffs = fx.engine.handoffs();
    let mut claims = due_claims(&handoffs).await;
    assert_eq!(claims.len(), 1);
    (handoffs, claims.remove(0), outbox)
}

async fn due_claims(handoffs: &Handoffs) -> Vec<HandoffClaim> {
    handoffs
        .claim_due(
            8,
            Duration::from_secs(30),
            Instant::now() + Duration::from_secs(10),
        )
        .await
        .expect("claim due")
}

fn settlement(decision: &Decision) -> Settlement<'_> {
    Settlement {
        decision,
        step: Duration::from_secs(15),
        horizon: Duration::from_mins(10),
        deadline: Instant::now() + Duration::from_secs(10),
    }
}

#[tokio::test]
async fn a_due_check_names_the_iris_request_and_its_members() {
    let fx = Fixture::new().await;
    let (handoffs, claim, _) = sent_claim(&fx, "vidhand0001").await;

    let due = handoffs.due(&claim);

    assert_eq!(handoffs.name(), "youtube delivery");
    assert_eq!(due.request_id, "reply-1");
    assert_eq!(
        due.subject,
        format!(
            "delivery_ids.count=1 delivery_ids.first_id={}",
            claim.member_ids[0]
        )
    );
    assert_eq!(due.generation, 0);
    assert!(due.retry_budget_left);
}

#[tokio::test]
async fn a_completed_check_keeps_the_row_sent_and_closes_the_check() {
    let fx = Fixture::new().await;
    let (handoffs, claim, outbox) = sent_claim(&fx, "vidhand0002").await;

    handoffs
        .settle(&claim, settlement(&Decision::Complete))
        .await
        .expect("complete");

    assert_eq!(fx.deliveries(outbox).await, ["room-a:SENT"]);
    fx.run(&DUE, &[]).await;
    assert_eq!(due_claims(&handoffs).await, Vec::<HandoffClaim>::new());
    let replay = handoffs
        .settle(&claim, settlement(&Decision::Complete))
        .await
        .expect_err("replayed claim");
    assert_eq!(replay.disposition(), Disposition::Recheck, "{replay}");
}

#[tokio::test]
async fn a_completed_check_with_a_newer_member_is_closed_not_confirmed() {
    const BUMP: Statement = Statement::asset(
        "UPDATE youtube_notification_delivery SET row_version = row_version + 1 WHERE id = $1",
    );
    let fx = Fixture::new().await;
    let (handoffs, claim, outbox) = sent_claim(&fx, "vidhand0007").await;
    fx.run(&BUMP, &[&claim.member_ids[0]]).await;
    let error = handoffs
        .settle(&claim, settlement(&Decision::Complete))
        .await
        .expect_err("changed member");
    assert_eq!(error.disposition(), Disposition::CheckClosed);
    assert_eq!(fx.deliveries(outbox).await, ["room-a:SENT"]);
    fx.run(&DUE, &[]).await;
    assert_eq!(due_claims(&handoffs).await, Vec::<HandoffClaim>::new());
    let stale = handoffs
        .settle(&claim, settlement(&Decision::Reschedule))
        .await
        .expect_err("closed claim");
    assert_eq!(stale.disposition(), Disposition::Recheck);
    assert_eq!(fx.iris.sent().len(), 1);
}

#[tokio::test]
async fn a_reissued_check_returns_the_row_to_pending_for_a_new_generation() {
    let fx = Fixture::new().await;
    let (handoffs, claim, outbox) = sent_claim(&fx, "vidhand0003").await;

    handoffs
        .settle(&claim, settlement(&Decision::Reissue))
        .await
        .expect("reissue");

    assert_eq!(fx.deliveries(outbox).await, ["room-a:PENDING"]);
    fx.retry_now(outbox).await;
    fx.process().await;
    assert_eq!(fx.deliveries(outbox).await, ["room-a:SENT"]);
    let sent = fx.iris.sent();
    assert_eq!(sent.len(), 2);
    assert_ne!(sent[0].client_request_id, sent[1].client_request_id);
}

#[tokio::test]
async fn an_exhausted_check_fails_the_row() {
    let fx = Fixture::new().await;
    let (handoffs, claim, outbox) = sent_claim(&fx, "vidhand0004").await;

    handoffs
        .settle(&claim, settlement(&Decision::Exhausted))
        .await
        .expect("exhausted");

    assert_eq!(fx.deliveries(outbox).await, ["room-a:FAILED"]);
    assert_eq!(fx.outbox_status(outbox).await, "FAILED");
}

#[tokio::test]
async fn a_quarantined_check_quarantines_the_row() {
    let fx = Fixture::new().await;
    let (handoffs, claim, outbox) = sent_claim(&fx, "vidhand0005").await;
    let decision = Decision::Quarantine {
        code: Code::OutcomeUnknown,
        detail: "iris lost the reply".to_owned(),
    };

    handoffs
        .settle(&claim, settlement(&decision))
        .await
        .expect("quarantine");

    assert_eq!(fx.deliveries(outbox).await, ["room-a:QUARANTINED"]);
}

#[tokio::test]
async fn a_settlement_past_its_deadline_is_not_applied() {
    let fx = Fixture::new().await;
    let (handoffs, claim, outbox) = sent_claim(&fx, "vidhand0006").await;
    let decision = Decision::Exhausted;
    let late = Settlement {
        deadline: Instant::now(),
        ..settlement(&decision)
    };

    let error = handoffs.settle(&claim, late).await.expect_err("late");

    assert_matches!(error, HandoffError::TimedOut, "{error}");
    assert_eq!(error.disposition(), Disposition::Recheck);
    assert_eq!(fx.deliveries(outbox).await, ["room-a:SENT"]);
}
