use std::assert_matches;
use std::time::Duration;

use super::support::{Fixture, LEASE, claims, simple};
use crate::ledger::{
    Admitted, Draft, Error, Leased, Reason, Route, SendRequest, Status, Unit, Worker,
    reissued_client_request_id,
};

fn draft() -> Draft {
    Draft {
        body: "hello".to_owned(),
        route: Route::Text,
    }
}

fn admitted() -> Admitted {
    Admitted {
        iris_request_id: "iris-1".to_owned(),
        first_check: Duration::from_secs(60),
    }
}

async fn pinned(worker: &Worker, leased: &Leased) -> SendRequest {
    worker
        .pin_request(&leased.delivery.unit, &claims(&[leased]), &draft())
        .await
        .expect("pin")
}

fn fence_reason(error: &Error) -> Vec<Reason> {
    let Error::Fence(miss) = error else {
        panic!("expected a fence miss, got {error}");
    };
    miss.rows.iter().map(|row| row.reason).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pin_begin_and_mark_sent_move_a_delivery_to_sent() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let leased = fixture.lease_one(&worker, simple("room-a", "v1")).await;
    let unit = &leased.delivery.unit;
    let claimed = claims(&[&leased]);
    assert!(leased.delivery.unpinned);
    assert_eq!(
        worker.load_request(unit, &claimed).await.expect("load"),
        None
    );
    let request = pinned(&worker, &leased).await;
    assert_eq!(request.delivery_ids, [leased.delivery.claim.id]);
    assert_eq!(request.generation, 0);
    assert_eq!(request.client_request_id, unit.client_request_id);
    assert_eq!(request.body_hash.len(), 64);
    let loaded = worker.load_request(unit, &claimed).await.expect("load");
    assert_eq!(loaded.as_ref(), Some(&request));
    worker
        .begin_request(unit, &claimed, LEASE)
        .await
        .expect("begin");
    assert_eq!(
        fixture.status(claimed[0].id).await,
        Status::Sending.into_str()
    );
    worker
        .mark_sent(unit.id, &claimed, &admitted())
        .await
        .expect("mark sent");
    assert_eq!(fixture.status(claimed[0].id).await, Status::Sent.into_str());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pinned_request_is_immutable() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let leased = fixture.lease_one(&worker, simple("room-a", "v1")).await;
    let first = pinned(&worker, &leased).await;
    let other = Draft {
        body: "changed".to_owned(),
        route: Route::RichText,
    };
    let again = worker
        .pin_request(&leased.delivery.unit, &claims(&[&leased]), &other)
        .await
        .expect("pin again");
    assert_eq!(again, first);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn official_cards_pin_under_their_own_route() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let leased = fixture
        .lease_one(&worker, simple("kakao:group-1", "v1"))
        .await;
    let card = Draft {
        body: r#"{"version":"2.0","template":{"outputs":[]}}"#.to_owned(),
        route: Route::KakaoCard,
    };
    let request = worker
        .pin_request(&leased.delivery.unit, &claims(&[&leased]), &card)
        .await
        .expect("pin card");
    assert_eq!(request.route, Route::KakaoCard);
    let loaded = worker
        .load_request(&leased.delivery.unit, &claims(&[&leased]))
        .await
        .expect("load card");
    assert_eq!(loaded, Some(request));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn begin_by_another_worker_misses_on_owner() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let leased = fixture.lease_one(&worker, simple("room-a", "v1")).await;
    pinned(&worker, &leased).await;
    let error = fixture
        .store
        .worker("worker-b")
        .begin_request(&leased.delivery.unit, &claims(&[&leased]), LEASE)
        .await
        .expect_err("foreign begin");
    assert_eq!(fence_reason(&error), [Reason::OwnerChanged]);
    assert_eq!(
        fixture.status(leased.delivery.claim.id).await,
        Status::Leased.into_str()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn begin_after_the_lease_expired_misses_on_lease() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let leased = fixture.lease_one(&worker, simple("room-a", "v1")).await;
    pinned(&worker, &leased).await;
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET lock_expires_at = now() - interval '1 second'",
            &[],
        )
        .await;
    let error = worker
        .begin_request(&leased.delivery.unit, &claims(&[&leased]), LEASE)
        .await
        .expect_err("expired begin");
    assert_eq!(fence_reason(&error), [Reason::LeaseExpired]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn begin_with_part_of_the_send_unit_misses_on_membership() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    fixture
        .publish(&[simple("room-a", "v1"), simple("room-a", "v2")])
        .await;
    let drained = fixture.drain(&worker).await;
    assert_eq!(drained.leased.len(), 2);
    let (one, two) = (&drained.leased[0], &drained.leased[1]);
    assert_eq!(one.delivery.unit, two.delivery.unit);
    let error = worker
        .begin_request(&one.delivery.unit, &claims(&[one]), LEASE)
        .await
        .expect_err("partial begin");
    let Error::Fence(miss) = &error else {
        panic!("expected fence miss, got {error}");
    };
    assert!(miss.has(Reason::MembershipChanged), "{miss}");
    assert_eq!(miss.applied, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mark_sent_by_another_worker_or_before_begin_is_fenced() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let leased = fixture.lease_one(&worker, simple("room-a", "v1")).await;
    let unit_id = leased.delivery.unit.id;
    let claimed = claims(&[&leased]);
    pinned(&worker, &leased).await;
    let early = worker
        .mark_sent(unit_id, &claimed, &admitted())
        .await
        .expect_err("mark before begin");
    assert_eq!(fence_reason(&early), [Reason::StatusChanged]);
    worker
        .begin_request(&leased.delivery.unit, &claimed, LEASE)
        .await
        .expect("begin");
    let foreign = fixture
        .store
        .worker("worker-b")
        .mark_sent(unit_id, &claimed, &admitted())
        .await
        .expect_err("foreign mark");
    assert_eq!(fence_reason(&foreign), [Reason::OwnerChanged]);
    assert_eq!(
        fixture.status(claimed[0].id).await,
        Status::Sending.into_str()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reissue_is_refused_once_the_generation_bound_is_reached() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let request = SendRequest {
        body: String::new(),
        route: Route::Text,
        body_hash: String::new(),
        room_id: "room-a".to_owned(),
        delivery_ids: vec![1],
        base_client_request_id: "alarm-base-0001".to_owned(),
        client_request_id: reissued_client_request_id("alarm-base-0001", 2).expect("id"),
        generation: 2,
    };
    let error = worker
        .reissue_request(1, &request, &[])
        .await
        .expect_err("third generation");
    assert_matches!(error, Error::GenerationExhausted, "{error}");
    let unit = Unit {
        id: 1,
        client_request_id: request.client_request_id,
    };
    assert_matches!(
        worker.begin_request(&unit, &[], LEASE).await,
        Err(Error::Invalid(_))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mark_sent_against_another_send_unit_misses_on_membership() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    fixture
        .publish(&[simple("room-a", "v1"), simple("room-b", "v1")])
        .await;
    let drained = fixture.drain(&worker).await;
    let (a, b) = (&drained.leased[0], &drained.leased[1]);
    pinned(&worker, a).await;
    let claimed = claims(&[a]);
    worker
        .begin_request(&a.delivery.unit, &claimed, LEASE)
        .await
        .expect("begin");
    let error = worker
        .mark_sent(b.delivery.unit.id, &claimed, &admitted())
        .await
        .expect_err("wrong unit");
    assert_eq!(fence_reason(&error), [Reason::MembershipChanged]);
    assert_eq!(
        fixture.status(claimed[0].id).await,
        Status::Sending.into_str()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_mark_sent_mismatch_leaves_all_rows_sending_and_handoff_unset() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    fixture
        .publish(&[simple("room-a", "v1"), simple("room-a", "v2")])
        .await;
    let drained = fixture.drain(&worker).await;
    assert_eq!(drained.leased.len(), 2);
    let unit = &drained.leased[0].delivery.unit;
    let all: Vec<_> = drained.leased.iter().collect();
    let claimed = claims(&all);
    worker
        .pin_request(unit, &claimed, &draft())
        .await
        .expect("pin");
    worker
        .begin_request(unit, &claimed, LEASE)
        .await
        .expect("begin");
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET attempt_count = attempt_count + 1 WHERE id = $1",
            &[&claimed[1].id],
        )
        .await;
    let error = worker
        .mark_sent(unit.id, &claimed, &admitted())
        .await
        .expect_err("partial mismatch must fail");
    assert_matches!(error, Error::Fence(_), "{error}");
    let error = worker
        .cancel_absent_room(unit.id, &claimed, None)
        .await
        .expect_err("changed member prevents room pause");
    assert_matches!(error, Error::Fence(_), "{error}");
    let rows = fixture
        .rows(
            "SELECT EXISTS(SELECT 1 FROM kakao_room_delivery_pauses WHERE room_id = 'room-a')",
            &[],
        )
        .await;
    assert!(!rows[0].get::<_, bool>(0));
    assert_eq!(
        fixture.status(claimed[0].id).await,
        Status::Sending.into_str()
    );
    assert_eq!(
        fixture.status(claimed[1].id).await,
        Status::Sending.into_str()
    );
    let rows = fixture
        .rows(
            "SELECT handoff_request_id IS NULL FROM alarm_dispatch_send_units WHERE id = $1",
            &[&unit.id],
        )
        .await;
    assert!(rows[0].get::<_, bool>(0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mark_sent_rejects_partial_unit_member_list_without_updating() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    fixture
        .publish(&[simple("room-a", "v1"), simple("room-a", "v2")])
        .await;
    let drained = fixture.drain(&worker).await;
    assert_eq!(drained.leased.len(), 2);
    let unit = &drained.leased[0].delivery.unit;
    let all: Vec<_> = drained.leased.iter().collect();
    let claimed = claims(&all);
    worker
        .pin_request(unit, &claimed, &draft())
        .await
        .expect("pin");
    worker
        .begin_request(unit, &claimed, LEASE)
        .await
        .expect("begin");
    let error = worker
        .mark_sent(unit.id, &claimed[..1], &admitted())
        .await
        .expect_err("partial member list must fail");
    assert_eq!(fence_reason(&error), [Reason::MembershipChanged]);
    assert_eq!(
        fixture.status(claimed[0].id).await,
        Status::Sending.into_str()
    );
    assert_eq!(
        fixture.status(claimed[1].id).await,
        Status::Sending.into_str()
    );
}
