use std::time::Duration;

use super::support::{Fixture, LEASE, broadcast, claims, delivery, simple};
use crate::ledger::{
    Admitted, Disposition, Draft, Error, Failure, Leased, Reason, Reissue, Requeue, Route, Status,
    StoredError, Terminal, Worker,
};

fn failure(id: i64, attempt: i32, disposition: Disposition, keys: &[&str]) -> Failure {
    Failure {
        id,
        next_attempt: attempt,
        disposition,
        error: StoredError::new("iris", "boom"),
        claim_keys: keys.iter().map(|key| (*key).to_owned()).collect(),
    }
}

fn admitted() -> Admitted {
    Admitted {
        iris_request_id: "iris-1".to_owned(),
        first_check: Duration::from_secs(60),
    }
}

const CLAIM_KEY: &str = "notified:claim:room-b:v1:0:live";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn route_failures_retries_or_dead_letters_and_releases_only_dead_letter_keys() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    fixture
        .publish(&[
            delivery(
                "room-a",
                broadcast("v1", 5, "t"),
                &["notified:claim:room-a:v1:0:live"],
            ),
            delivery("room-b", broadcast("v1", 5, "t"), &[CLAIM_KEY, "unrelated"]),
        ])
        .await;
    let drained = fixture.drain(&worker).await;
    let (a, b) = (&drained.leased[0].delivery, &drained.leased[1].delivery);
    let released = worker
        .route_failures(&[
            failure(
                a.claim.id,
                1,
                Disposition::Retry(Duration::from_secs(60)),
                &a.claim_keys.iter().map(String::as_str).collect::<Vec<_>>(),
            ),
            failure(b.claim.id, 1, Disposition::Dlq, &[CLAIM_KEY, "unrelated"]),
        ])
        .await
        .expect("route");
    assert_eq!(released, [CLAIM_KEY]);
    assert_eq!(fixture.status(a.claim.id).await, Status::Retry.into_str());
    assert_eq!(fixture.status(b.claim.id).await, Status::Dlq.into_str());
    let rows = fixture
        .rows(
            "SELECT attempt_count, last_error_code, next_attempt_at > now() + interval '30 seconds'
             FROM alarm_dispatch_deliveries WHERE id = $1",
            &[&a.claim.id],
        )
        .await;
    let (attempt, code, deferred): (i32, String, bool) =
        (rows[0].get(0), rows[0].get(1), rows[0].get(2));
    assert_eq!((attempt, code.as_str(), deferred), (1, "iris", true));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn route_failures_by_a_foreign_worker_misses_and_releases_nothing() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let leased = fixture
        .lease_one(
            &worker,
            delivery("room-b", broadcast("v1", 5, "t"), &[CLAIM_KEY]),
        )
        .await;
    let error = fixture
        .store
        .worker("worker-b")
        .route_failures(&[failure(
            leased.delivery.claim.id,
            1,
            Disposition::Dlq,
            &[CLAIM_KEY],
        )])
        .await
        .expect_err("foreign route");
    let miss = error.miss().expect("fence miss");
    assert!(miss.has(Reason::OwnerChanged));
    assert_eq!(miss.release.len(), 0);
    assert_eq!(
        fixture.status(leased.delivery.claim.id).await,
        Status::Leased.into_str()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicate_failures_are_rejected_before_touching_the_database() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let twice = [
        failure(7, 1, Disposition::Dlq, &[]),
        failure(7, 1, Disposition::Dlq, &[]),
    ];
    assert!(matches!(
        worker.route_failures(&twice).await,
        Err(Error::Invalid(_))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn release_and_terminal_transitions_apply_only_to_the_owner() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    fixture
        .publish(&[simple("room-a", "v1"), simple("room-b", "v1")])
        .await;
    let drained = fixture.drain(&worker).await;
    let (a, b) = (
        drained.leased[0].delivery.claim,
        drained.leased[1].delivery.claim,
    );
    worker.release_leased(&[a]).await.expect("release");
    assert_eq!(fixture.status(a.id).await, Status::Retry.into_str());
    let terminal = Terminal {
        claim: b,
        error: StoredError::new("manual", "stop"),
    };
    let foreign = fixture
        .store
        .worker("worker-b")
        .quarantine(std::slice::from_ref(&terminal))
        .await;
    assert!(foreign.is_err());
    worker.quarantine(&[terminal]).await.expect("quarantine");
    assert_eq!(fixture.status(b.id).await, Status::Quarantined.into_str());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expired_leases_are_recovered_for_retry() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    fixture
        .publish(&[simple("room-a", "v1"), simple("room-b", "v1")])
        .await;
    let drained = fixture.drain(&worker).await;
    let expired = drained.leased[0].delivery.claim.id;
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET lock_expires_at = now() - interval '1 second'
             WHERE id = $1",
            &[&expired],
        )
        .await;
    assert_eq!(
        fixture
            .store
            .recover_expired_leased(10)
            .await
            .expect("recover"),
        1
    );
    assert_eq!(fixture.status(expired).await, Status::Retry.into_str());
    assert_eq!(
        fixture.status(drained.leased[1].delivery.claim.id).await,
        Status::Leased.into_str()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_sending_is_quarantined() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let leased = fixture.lease_one(&worker, simple("room-a", "v1")).await;
    let claimed = claims(&[&leased]);
    let draft = Draft {
        body: "hello".to_owned(),
        route: Route::Text,
    };
    worker
        .pin_request(&leased.delivery.unit, &claimed, &draft)
        .await
        .expect("pin");
    worker
        .begin_request(&leased.delivery.unit, &claimed, LEASE)
        .await
        .expect("begin");
    let window = Duration::from_secs(600);
    assert_eq!(
        fixture
            .store
            .quarantine_stale_sending(window, 10)
            .await
            .expect("fresh"),
        0
    );
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET sending_started_at = now() - interval '1 hour'",
            &[],
        )
        .await;
    assert_eq!(
        fixture
            .store
            .quarantine_stale_sending(window, 10)
            .await
            .expect("stale"),
        1
    );
    assert_eq!(
        fixture.status(claimed[0].id).await,
        Status::Quarantined.into_str()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quarantine_stale_sending_quarantines_entire_multi_member_unit() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    fixture
        .publish(&[simple("room-a", "v1"), simple("room-a", "v2")])
        .await;
    let drained = fixture.drain(&worker).await;
    assert_eq!(drained.leased.len(), 2);
    let claimed = claims(&[&drained.leased[0], &drained.leased[1]]);
    let draft = Draft {
        body: "hello".to_owned(),
        route: Route::Text,
    };
    worker
        .pin_request(&drained.leased[0].delivery.unit, &claimed, &draft)
        .await
        .expect("pin");
    worker
        .begin_request(&drained.leased[0].delivery.unit, &claimed, LEASE)
        .await
        .expect("begin");
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries
             SET sending_started_at = now() - interval '1 hour'
             WHERE id = $1",
            &[&claimed[0].id],
        )
        .await;
    assert_eq!(
        fixture
            .store
            .quarantine_stale_sending(Duration::from_secs(600), 10)
            .await
            .expect("quarantine entire unit"),
        2
    );
    assert_eq!(
        fixture.status(claimed[0].id).await,
        Status::Quarantined.into_str()
    );
    assert_eq!(
        fixture.status(claimed[1].id).await,
        Status::Quarantined.into_str()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reissue_moves_sending_back_to_retry_under_the_next_request_id() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let leased = fixture.lease_one(&worker, simple("room-a", "v1")).await;
    let claimed = claims(&[&leased]);
    let draft = Draft {
        body: "hello".to_owned(),
        route: Route::Text,
    };
    let request = worker
        .pin_request(&leased.delivery.unit, &claimed, &draft)
        .await
        .expect("pin");
    worker
        .begin_request(&leased.delivery.unit, &claimed, LEASE)
        .await
        .expect("begin");
    let reissue = Reissue {
        id: claimed[0].id,
        next_attempt: 1,
        after: Duration::from_millis(1),
        error: StoredError::new("client_request_id", "reissue"),
    };
    worker
        .reissue_request(leased.delivery.unit.id, &request, &[reissue])
        .await
        .expect("reissue");
    assert_eq!(
        fixture.status(claimed[0].id).await,
        Status::Retry.into_str()
    );
    let units = fixture
        .rows(
            "SELECT client_request_id, request_generation FROM alarm_dispatch_send_units",
            &[],
        )
        .await;
    let (client, generation): (String, i32) = (units[0].get(0), units[0].get(1));
    assert_eq!(client, format!("{}:r1", request.base_client_request_id));
    assert_eq!(generation, 1);
}

fn draft() -> Draft {
    Draft {
        body: "hello".to_owned(),
        route: Route::Text,
    }
}

async fn sending(worker: &Worker, leased: &Leased) {
    let claimed = claims(&[leased]);
    worker
        .pin_request(&leased.delivery.unit, &claimed, &draft())
        .await
        .expect("pin");
    worker
        .begin_request(&leased.delivery.unit, &claimed, LEASE)
        .await
        .expect("begin");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn route_sending_failures_settles_owned_deliveries_and_misses_released_ones() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    fixture
        .publish(&[
            simple("room-a", "v1"),
            delivery("room-b", broadcast("v1", 5, "title"), &[CLAIM_KEY]),
            simple("room-c", "v1"),
        ])
        .await;
    let drained = fixture.drain(&worker).await;
    let [a, b, c] = [&drained.leased[0], &drained.leased[1], &drained.leased[2]];
    sending(&worker, a).await;
    sending(&worker, b).await;
    let released = worker
        .route_sending_failures(&[
            failure(
                a.delivery.claim.id,
                1,
                Disposition::Retry(Duration::from_secs(60)),
                &[],
            ),
            failure(b.delivery.claim.id, 1, Disposition::Dlq, &[CLAIM_KEY]),
        ])
        .await
        .expect("route sending");
    assert_eq!(released, [CLAIM_KEY]);
    assert_eq!(
        fixture.status(a.delivery.claim.id).await,
        Status::Retry.into_str()
    );
    assert_eq!(
        fixture.status(b.delivery.claim.id).await,
        Status::Dlq.into_str()
    );
    worker
        .release_leased(&[c.delivery.claim])
        .await
        .expect("release");
    let error = worker
        .route_sending_failures(&[failure(c.delivery.claim.id, 1, Disposition::Dlq, &[])])
        .await
        .expect_err("released delivery is no longer owned");
    assert!(
        error.miss().expect("miss").has(Reason::StatusChanged),
        "{error}"
    );
    assert_eq!(
        fixture.status(c.delivery.claim.id).await,
        Status::Retry.into_str()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requeue_pre_send_returns_a_lease_to_retry_for_its_owner_only() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let leased = fixture.lease_one(&worker, simple("room-a", "v1")).await;
    let requeue = Requeue {
        claim: leased.delivery.claim,
        after: Duration::from_secs(60),
        error: StoredError::new("render", "not ready"),
    };
    let foreign = fixture
        .store
        .worker("worker-b")
        .requeue_pre_send(std::slice::from_ref(&requeue))
        .await
        .expect_err("foreign requeue");
    assert!(
        foreign.miss().expect("miss").has(Reason::OwnerChanged),
        "{foreign}"
    );
    worker.requeue_pre_send(&[requeue]).await.expect("requeue");
    assert_eq!(
        fixture.status(leased.delivery.claim.id).await,
        Status::Retry.into_str()
    );
    let rows = fixture
        .rows(
            "SELECT attempt_count, last_error_code, next_attempt_at > now() + interval '30 seconds'
             FROM alarm_dispatch_deliveries",
            &[],
        )
        .await;
    let (attempt, code, deferred): (i32, String, bool) =
        (rows[0].get(0), rows[0].get(1), rows[0].get(2));
    assert_eq!((attempt, code.as_str(), deferred), (0, "render", true));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_dlq_is_all_or_nothing_when_any_member_fails_fence() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    fixture
        .publish(&[simple("room-a", "v1"), simple("room-a", "v2")])
        .await;
    let drained = fixture.drain(&worker).await;
    assert_eq!(drained.leased.len(), 2);
    let mut bad_claim = drained.leased[1].delivery.claim;
    bad_claim.attempt += 1;
    let error = worker
        .move_to_dlq(&[
            Terminal {
                claim: drained.leased[0].delivery.claim,
                error: StoredError::new("iris", "bad"),
            },
            Terminal {
                claim: bad_claim,
                error: StoredError::new("iris", "bad"),
            },
        ])
        .await
        .expect_err("partial dlq mismatch must fail");
    assert!(matches!(error, Error::Fence(_)), "{error}");
    assert_eq!(
        fixture.status(drained.leased[0].delivery.claim.id).await,
        Status::Leased.into_str()
    );
    assert_eq!(
        fixture.status(drained.leased[1].delivery.claim.id).await,
        Status::Leased.into_str()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn release_leased_rejects_duplicate_delivery_ids_without_updating() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let leased = fixture.lease_one(&worker, simple("room-a", "v1")).await;
    let valid = leased.delivery.claim;
    let mut mismatch = valid;
    mismatch.attempt += 99;
    let error = worker
        .release_leased(&[valid, mismatch])
        .await
        .expect_err("duplicate delivery id must be rejected");
    assert!(
        matches!(
            error,
            Error::Invalid(crate::ledger::Invalid::DuplicateDelivery(id)) if id == valid.id
        ),
        "{error}"
    );
    assert_eq!(fixture.status(valid.id).await, Status::Leased.into_str());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settlements_use_the_reserved_connection_while_ordinary_capacity_is_held() {
    let (fixture, pool) = Fixture::reserving_one_connection().await;
    let worker = fixture.store.worker("worker-a");
    fixture
        .publish(&[
            simple("room-a", "v1"),
            simple("room-b", "v1"),
            simple("room-c", "v1"),
        ])
        .await;
    let drained = fixture.drain(&worker).await;
    let (sent, routed, released) = (
        &drained.leased[0],
        drained.leased[1].delivery.claim,
        drained.leased[2].delivery.claim,
    );
    let claimed = claims(&[sent]);
    worker
        .pin_request(&sent.delivery.unit, &claimed, &draft())
        .await
        .expect("pin");
    let held = pool.acquire().await.expect("ordinary capacity");

    worker
        .begin_request(&sent.delivery.unit, &claimed, LEASE)
        .await
        .expect("begin on the reserved connection");
    worker
        .mark_sent(sent.delivery.unit.id, &claimed, &admitted())
        .await
        .expect("mark sent on the reserved connection");
    worker
        .route_failures(&[failure(routed.id, 1, Disposition::Dlq, &[])])
        .await
        .expect("route on the reserved connection");
    worker
        .release_leased(&[released])
        .await
        .expect("release on the reserved connection");

    drop(held);
    assert_eq!(
        fixture.status(sent.delivery.claim.id).await,
        Status::Sent.into_str()
    );
    assert_eq!(fixture.status(routed.id).await, Status::Dlq.into_str());
    assert_eq!(fixture.status(released.id).await, Status::Retry.into_str());
}
