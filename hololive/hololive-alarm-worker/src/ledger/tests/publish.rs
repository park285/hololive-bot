use super::support::{Fixture, broadcast, delivery, simple};
use crate::ledger::{PublishOutcome, Status};

async fn outcome(fixture: &Fixture, room: &str, video: &str) -> (PublishOutcome, Option<Status>) {
    let published = fixture
        .store
        .publish(&[simple(room, video)])
        .await
        .expect("publish");
    let receipt = &published.receipts[0];
    (receipt.outcome, receipt.status)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn republishing_reports_the_existing_delivery_state() {
    let fixture = Fixture::new().await;
    assert_eq!(
        outcome(&fixture, "room-a", "v1").await,
        (PublishOutcome::Inserted, Some(Status::Pending))
    );
    assert_eq!(
        outcome(&fixture, "room-a", "v1").await,
        (PublishOutcome::DuplicateActive, Some(Status::Pending))
    );
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET status = 'sent', sent_at = now()",
            &[],
        )
        .await;
    assert_eq!(
        outcome(&fixture, "room-a", "v1").await,
        (PublishOutcome::DuplicateSent, Some(Status::Sent))
    );
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET status = 'dlq', dlq_at = now()",
            &[],
        )
        .await;
    assert_eq!(
        outcome(&fixture, "room-a", "v1").await,
        (PublishOutcome::RejectedTerminal, Some(Status::Dlq))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changed_payload_for_an_existing_event_key_is_rejected_and_recorded() {
    let fixture = Fixture::new().await;
    fixture
        .publish(&[delivery("room-a", broadcast("v1", 5, "first"), &[])])
        .await;
    let changed = broadcast("v1", 5, "second");
    let incoming = changed.payload().hash;
    let published = fixture
        .store
        .publish(&[delivery("room-b", changed, &[])])
        .await
        .expect("publish");
    assert_eq!(
        published.receipts[0].outcome,
        PublishOutcome::RejectedCollision
    );
    assert_eq!(published.counts.hash_conflict_events, 1);
    let collisions = fixture
        .rows(
            "SELECT incoming_payload_hash::text FROM alarm_dispatch_event_collisions",
            &[],
        )
        .await;
    let recorded: Vec<String> = collisions.iter().map(|row| row.get(0)).collect();
    assert_eq!(recorded, [incoming]);
    let deliveries = fixture
        .rows("SELECT room_id::text FROM alarm_dispatch_deliveries", &[])
        .await;
    let rooms: Vec<String> = deliveries.iter().map(|row| row.get(0)).collect();
    assert_eq!(rooms, ["room-a"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deliveries_for_a_paused_room_are_inserted_cancelled() {
    let fixture = Fixture::new().await;
    fixture
        .exec(
            "INSERT INTO kakao_room_delivery_pauses (room_id, reason, paused_at)
             VALUES ('room-paused', 'room_not_joined', now())",
            &[],
        )
        .await;
    let published = fixture
        .store
        .publish(&[simple("room-paused", "v1"), simple("room-open", "v1")])
        .await
        .expect("publish");
    let statuses: Vec<_> = published
        .receipts
        .iter()
        .map(|receipt| (receipt.outcome, receipt.status))
        .collect();
    assert_eq!(
        statuses,
        [
            (PublishOutcome::Inserted, Some(Status::Cancelled)),
            (PublishOutcome::Inserted, Some(Status::Pending)),
        ]
    );
    assert_eq!(published.counts.paused_room_deliveries, 1);
    assert_eq!(published.counts.inserted_deliveries, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn receipts_follow_input_order_across_chunks() {
    let fixture = Fixture::new().await;
    let deliveries: Vec<_> = (0..1001)
        .map(|index| simple(&format!("room-{index:04}"), "v1"))
        .collect();
    let published = fixture.store.publish(&deliveries).await.expect("publish");
    let ordinals: Vec<usize> = published
        .receipts
        .iter()
        .map(|receipt| receipt.ordinal)
        .collect();
    assert_eq!(ordinals, (0..1001).collect::<Vec<_>>());
    assert_eq!(published.counts.inserted_deliveries, 1001);
    assert_eq!(published.counts.inserted_events, 1);
}
