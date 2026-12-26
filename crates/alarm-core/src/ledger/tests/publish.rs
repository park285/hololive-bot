use std::sync::Arc;
use std::time::Duration;

use hololive_shared::metrics::Families;
use tokio::sync::Notify;

use super::support::{Fixture, broadcast, delivery, live, simple};
use crate::ledger::{Error, Invalid, PUBLISH_CHUNK, PublishOutcome, Publisher, Status};
use crate::payload::Event;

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

#[tokio::test]
async fn a_collision_cannot_consume_the_first_matching_delivery_receipt() {
    let fixture = Fixture::new().await;
    fixture.publish(&[simple("room-a", "v1")]).await;
    let published = fixture
        .store
        .publish(&[
            delivery("room-b", broadcast("v1", 5, "conflict"), &["wrong"]),
            delivery("room-b", broadcast("v1", 5, "title"), &["first"]),
            delivery("room-b", broadcast("v1", 5, "title"), &["later"]),
        ])
        .await
        .expect("publish mixed batch");
    let receipts: Vec<_> = published
        .receipts
        .iter()
        .map(|receipt| (receipt.ordinal, receipt.outcome))
        .collect();
    assert_eq!(
        receipts,
        [
            (0, PublishOutcome::RejectedCollision),
            (1, PublishOutcome::Inserted),
            (2, PublishOutcome::DuplicateActive),
        ]
    );
    assert_eq!(published.counts.inserted_deliveries, 1);
    assert_eq!(published.counts.duplicate_deliveries, 1);
    assert_eq!(published.counts.hash_conflict_events, 1);
    let rows = fixture
        .rows(
            "SELECT claim_keys, delivery_context->'users'->>0 FROM alarm_dispatch_deliveries WHERE room_id = 'room-b'",
            &[],
        )
        .await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get::<_, Vec<String>>(0), ["first"]);
    assert_eq!(rows[0].get::<_, &str>(1), "user-1");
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
    let writer = Publisher::new(fixture.store.clone(), Arc::new(Notify::new()), 10);
    let published = writer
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
    let mut families = Families::default();
    writer.export(&mut families);
    let rendered = String::from_utf8(families.render()).expect("utf-8 exposition");
    assert!(
        rendered
            .lines()
            .any(|line| line == "alarm_dispatch_pg_paused_room_total 1"),
        "{rendered}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_stored_status_fails_the_publish() {
    let fixture = Fixture::new().await;
    outcome(&fixture, "room-a", "v1").await;
    fixture
        .exec(
            "ALTER TABLE alarm_dispatch_deliveries DROP CONSTRAINT alarm_dispatch_deliveries_status_check",
            &[],
        )
        .await;
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET status = 'parked'",
            &[],
        )
        .await;

    let republished = fixture.store.publish(&[simple("room-a", "v1")]).await;

    assert!(republished.is_err(), "{republished:?}");
}

async fn woken(wake: &Notify) -> bool {
    tokio::time::timeout(Duration::ZERO, wake.notified())
        .await
        .is_ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_publisher_keeps_ordinals_across_chunks_and_wakes_only_on_inserts() {
    let fixture = Fixture::new().await;
    let wake = Arc::new(Notify::new());
    let publisher = Publisher::new(fixture.store.clone(), Arc::clone(&wake), 1);
    let deliveries = [simple("room-a", "v1"), simple("room-b", "v1")];
    let first = publisher.publish(&deliveries).await.expect("publish");
    let ordinals: Vec<usize> = first
        .receipts
        .iter()
        .map(|receipt| receipt.ordinal)
        .collect();
    assert_eq!(ordinals, [0, 1]);
    assert_eq!(first.counts.inserted_deliveries, 2);
    assert!(woken(&wake).await);

    let again = publisher.publish(&deliveries).await.expect("republish");
    assert_eq!(again.counts.duplicate_deliveries, 2);
    assert!(!woken(&wake).await);

    let mut families = Families::default();
    publisher.export(&mut families);
    let rendered = String::from_utf8(families.render()).expect("utf-8 exposition");
    for line in [
        "alarm_dispatch_publish_requested_deliveries_total 4",
        "alarm_dispatch_publish_inserted_deliveries_total 2",
        "alarm_dispatch_publish_duplicate_deliveries_total 2",
        "alarm_dispatch_publish_batch_duration_seconds_count 2",
        "alarm_dispatch_wakeup_sent_total 1",
    ] {
        assert!(
            rendered.lines().any(|rendered| rendered == line),
            "missing {line}\n{rendered}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_later_chunk_failure_still_wakes_for_rows_already_committed() {
    let fixture = Fixture::new().await;
    let wake = Arc::new(Notify::new());
    let publisher = Publisher::new(fixture.store.clone(), Arc::clone(&wake), 1);
    let mut missing = live("v2", 5, "title");
    missing.stream = None;

    let failed = publisher
        .publish(&[
            simple("room-a", "v1"),
            delivery("room-a", Event::Broadcast(Box::new(missing)), &[]),
        ])
        .await
        .expect_err("the second chunk is not canonical");

    assert_eq!(failed.published.counts.inserted_deliveries, 1);
    assert!(woken(&wake).await);
    let mut families = Families::default();
    publisher.export(&mut families);
    let rendered = String::from_utf8(families.render()).expect("utf-8 exposition");
    assert!(
        rendered
            .lines()
            .any(|line| line == "alarm_dispatch_wakeup_sent_total 1"),
        "{rendered}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_publisher_reports_each_chunk_as_it_commits() {
    let fixture = Fixture::new().await;
    let publisher = Publisher::new(fixture.store.clone(), Arc::new(Notify::new()), 1);
    let deliveries = [simple("room-a", "v1"), simple("room-b", "v1")];
    let mut seen = Vec::new();

    publisher
        .publish_committed(&deliveries, |published| {
            seen.push(
                published
                    .receipts
                    .iter()
                    .map(|receipt| receipt.ordinal)
                    .collect::<Vec<_>>(),
            );
        })
        .await
        .expect("publish");

    assert_eq!(seen, [vec![0], vec![0, 1]]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_broadcast_without_a_stream_target_never_joins_a_send_unit() {
    let fixture = Fixture::new().await;
    let mut missing = live("v1", 5, "title");
    missing.stream = None;
    let mut blank = live("v2", 5, "title");
    if let Some(stream) = blank.stream.as_mut() {
        stream.id.clear();
    }
    for broadcast in [missing, blank] {
        let rejected = fixture
            .store
            .publish(&[
                simple("room-a", "v0"),
                delivery("room-a", Event::Broadcast(Box::new(broadcast)), &[]),
            ])
            .await
            .expect_err("a broadcast without a stream target is not canonical");
        assert!(
            matches!(
                rejected.cause,
                Error::Invalid(Invalid::Event { ordinal: 1 })
            ),
            "{:?}",
            rejected.cause
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_publisher_batch_larger_than_a_store_chunk_still_reports_each_commit() {
    let fixture = Fixture::new().await;
    let publisher = Publisher::new(
        fixture.store.clone(),
        Arc::new(Notify::new()),
        PUBLISH_CHUNK * 2,
    );
    let rooms: Vec<String> = (0..=PUBLISH_CHUNK).map(|i| format!("room-{i}")).collect();
    let deliveries: Vec<_> = rooms.iter().map(|room| simple(room, "v1")).collect();
    let mut seen = Vec::new();

    let total = publisher
        .publish_committed(&deliveries, |published| seen.push(published.receipts.len()))
        .await
        .expect("publish");

    assert_eq!(seen, [PUBLISH_CHUNK, PUBLISH_CHUNK + 1]);
    let ordinals: Vec<usize> = total
        .receipts
        .iter()
        .map(|receipt| receipt.ordinal)
        .collect();
    assert_eq!(ordinals, (0..=PUBLISH_CHUNK).collect::<Vec<_>>());
    assert_eq!(total.counts.inserted_deliveries, PUBLISH_CHUNK + 1);
    assert_eq!(total.counts.inserted_events, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_publisher_with_wakeup_disabled_neither_wakes_nor_counts_wakeups() {
    let fixture = Fixture::new().await;
    let wake = Arc::new(Notify::new());
    let publisher = Publisher::new(fixture.store.clone(), Arc::clone(&wake), 10).wakeup(false);

    let outcome = publisher
        .publish(&[simple("room-a", "v1")])
        .await
        .expect("publish");

    assert_eq!(outcome.counts.inserted_deliveries, 1);
    assert!(!woken(&wake).await);
    let mut families = Families::default();
    publisher.export(&mut families);
    let rendered = String::from_utf8(families.render()).expect("utf-8 exposition");
    for line in [
        "alarm_dispatch_publish_inserted_deliveries_total 1",
        "alarm_dispatch_wakeup_sent_total 0",
    ] {
        assert!(
            rendered.lines().any(|rendered| rendered == line),
            "missing {line}\n{rendered}"
        );
    }
}
