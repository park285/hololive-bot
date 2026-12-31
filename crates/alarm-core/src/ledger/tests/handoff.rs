use std::assert_matches;
use std::time::Duration;

use super::support::{Fixture, LEASE, broadcast, delivery, simple};
use crate::ledger::{
    Admitted, Delivery, Draft, Error, HandoffClaim, Leased, PublishOutcome, Route, Status,
    StoredError, Worker,
};

const CLAIM_KEY: &str = "notified:claim:room-a:v1:0:live";

pub(super) async fn sent(fixture: &Fixture, worker: &Worker, leased: &Leased) {
    let unit = &leased.delivery.unit;
    let claimed = [leased.delivery.claim];
    let draft = Draft {
        body: "hello".to_owned(),
        route: Route::Text,
    };
    worker
        .pin_request(unit, &claimed, &draft)
        .await
        .expect("pin");
    worker
        .begin_request(unit, &claimed, LEASE)
        .await
        .expect("begin");
    let admitted = Admitted {
        iris_request_id: "iris-1".to_owned(),
        first_check: Duration::from_secs(60),
    };
    worker
        .mark_sent(unit.id, &claimed, &admitted)
        .await
        .expect("mark sent");
    assert_eq!(fixture.status(leased.delivery.claim.id).await, "sent");
}

async fn due(fixture: &Fixture) -> HandoffClaim {
    fixture
        .exec(
            "UPDATE alarm_dispatch_send_units SET handoff_next_check_at = now() - interval '1 second'
             WHERE handoff_next_check_at IS NOT NULL",
            &[],
        )
        .await;
    let mut claimed = fixture
        .store
        .claim_handoff_due(10, Duration::from_secs(30))
        .await
        .expect("claim handoff");
    assert_eq!(claimed.len(), 1);
    claimed.remove(0)
}

async fn handed_off(
    fixture: &Fixture,
    worker: &Worker,
    delivery: Delivery,
) -> (Leased, HandoffClaim) {
    let leased = fixture.lease_one(worker, delivery).await;
    sent(fixture, worker, &leased).await;
    let claim = due(fixture).await;
    (leased, claim)
}

fn closed() -> StoredError {
    StoredError::new("iris", "closed")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claimed_check_completes_once_and_stale_tokens_miss() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let (leased, stale) = handed_off(&fixture, &worker, simple("room-a", "v1")).await;
    assert_eq!(stale.delivery_ids, [leased.delivery.claim.id]);
    assert_eq!(stale.iris_request_id, "iris-1");
    assert_eq!(stale.generation, 0);
    assert_eq!(
        fixture
            .store
            .claim_handoff_due(10, Duration::from_secs(30))
            .await
            .expect("claim")
            .len(),
        0
    );
    let current = due(&fixture).await;
    assert_matches!(
        fixture.store.complete_handoff(&stale).await,
        Err(Error::Fence(_))
    );
    fixture
        .store
        .complete_handoff(&current)
        .await
        .expect("complete");
    assert_matches!(
        fixture.store.complete_handoff(&current).await,
        Err(Error::Fence(_))
    );
    let checked = fixture
        .rows(
            "SELECT handoff_checked_at IS NOT NULL, handoff_next_check_at IS NULL FROM alarm_dispatch_send_units",
            &[],
        )
        .await;
    assert_eq!(
        (checked[0].get::<_, bool>(0), checked[0].get::<_, bool>(1)),
        (true, true)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_member_that_left_sent_closes_the_check_without_transition() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let (leased, claim) = handed_off(&fixture, &worker, simple("room-a", "v1")).await;
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET status = 'quarantined', quarantined_at = now()",
            &[],
        )
        .await;
    let error = fixture
        .store
        .complete_handoff(&claim)
        .await
        .expect_err("closed check");
    assert_matches!(error, Error::CheckClosed(_), "{error}");
    assert_eq!(
        fixture.status(leased.delivery.claim.id).await,
        Status::Quarantined.into_str()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reschedule_keeps_the_delivery_sent_and_defers_the_check() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let (leased, claim) = handed_off(&fixture, &worker, simple("room-a", "v1")).await;
    fixture
        .store
        .reschedule_handoff(&claim, Duration::from_secs(60), Duration::from_secs(3600))
        .await
        .expect("reschedule");
    assert_eq!(
        fixture.status(leased.delivery.claim.id).await,
        Status::Sent.into_str()
    );
    let deferred = fixture
        .rows(
            "SELECT handoff_next_check_at > now() + interval '30 seconds' FROM alarm_dispatch_send_units",
            &[],
        )
        .await;
    assert!(deferred[0].get::<_, bool>(0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reissue_after_handoff_stops_at_generation_two() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let (_, mut claim) = handed_off(&fixture, &worker, simple("room-a", "v1")).await;
    let base = claim.client_request_id.clone();
    for generation in 1..=2 {
        fixture
            .store
            .reissue_after_handoff(&claim, Duration::from_millis(1), &closed())
            .await
            .expect("reissue");
        fixture
            .exec(
                "UPDATE alarm_dispatch_deliveries SET next_attempt_at = now() - interval '1 second'",
                &[],
            )
            .await;
        let mut drained = fixture.drain(&worker).await;
        let leased = drained.leased.remove(0);
        assert_eq!(
            leased.delivery.unit.client_request_id,
            format!("{base}:r{generation}")
        );
        let request = worker
            .load_request(&leased.delivery.unit, &[leased.delivery.claim])
            .await
            .expect("load")
            .expect("still pinned");
        assert_eq!(request.generation, generation);
        sent(&fixture, &worker, &leased).await;
        claim = due(&fixture).await;
    }
    let error = fixture
        .store
        .reissue_after_handoff(&claim, Duration::from_millis(1), &closed())
        .await
        .expect_err("third reissue");
    assert_matches!(error, Error::GenerationExhausted, "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_not_joined_cancels_and_pauses_the_room() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let (leased, claim) = handed_off(&fixture, &worker, simple("room-a", "v1")).await;
    fixture
        .store
        .room_not_joined_after_handoff(&claim, &closed())
        .await
        .expect("room not joined");
    assert_eq!(
        fixture.status(leased.delivery.claim.id).await,
        Status::Cancelled.into_str()
    );
    let paused = fixture
        .rows("SELECT room_id::text FROM kakao_room_delivery_pauses", &[])
        .await;
    assert_eq!(paused[0].get::<_, String>(0), "room-a");
    let next = fixture
        .store
        .publish(&[simple("room-a", "v2")])
        .await
        .expect("publish");
    assert_eq!(next.receipts[0].outcome, PublishOutcome::Inserted);
    assert_eq!(next.receipts[0].status, Some(Status::Cancelled));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dead_letter_after_handoff_releases_claim_keys_and_quarantine_holds_them() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let keyed = delivery("room-a", broadcast("v1", 5, "t"), &[CLAIM_KEY, "other"]);
    let (leased, claim) = handed_off(&fixture, &worker, keyed).await;
    assert_eq!(claim.claim_keys, [CLAIM_KEY, "other"]);
    let released = fixture
        .store
        .dlq_after_handoff(&claim, &closed())
        .await
        .expect("dlq");
    assert_eq!(released, [CLAIM_KEY]);
    assert_eq!(
        fixture.status(leased.delivery.claim.id).await,
        Status::Dlq.into_str()
    );
    let (other, claim) = handed_off(&fixture, &worker, simple("room-b", "v2")).await;
    fixture
        .store
        .quarantine_after_handoff(&claim, &closed())
        .await
        .expect("quarantine");
    assert_eq!(
        fixture.status(other.delivery.claim.id).await,
        Status::Quarantined.into_str()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handoff_claim_due_skips_units_with_zero_sent_members() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let leased = fixture.lease_one(&worker, simple("room-a", "v1")).await;
    sent(&fixture, &worker, &leased).await;
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries
             SET status = 'cancelled', cancelled_at = now(), sent_at = NULL
             WHERE id = $1",
            &[&leased.delivery.claim.id],
        )
        .await;
    fixture
        .exec(
            "UPDATE alarm_dispatch_send_units
             SET handoff_next_check_at = now() - interval '1 minute'
             WHERE id = $1",
            &[&leased.delivery.unit.id],
        )
        .await;
    let claims = fixture
        .store
        .claim_handoff_due(10, Duration::from_secs(30))
        .await
        .expect("claim handoff due");
    assert_eq!(claims, Vec::new());
    let after = fixture
        .rows(
            "SELECT handoff_request_id IS NOT NULL, handoff_next_check_at, handoff_checked_at IS NOT NULL
             FROM alarm_dispatch_send_units
             WHERE id = $1",
            &[&leased.delivery.unit.id],
        )
        .await;
    assert!(after[0].get::<_, bool>(0));
    assert_eq!(after[0].get::<_, Option<std::time::SystemTime>>(1), None);
    assert!(after[0].get::<_, bool>(2));
}
