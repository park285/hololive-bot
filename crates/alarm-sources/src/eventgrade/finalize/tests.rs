use hololive_alarm_core::ledger::{Publisher, Store};
use hololive_alarm_core::payload::{EventGrade, Outcome, Region};
use hololive_model::contracts::alarm::GradeRegion;
use time::Duration;

use super::{Pending, Rejection, decide, pending, publish, settle};
use crate::eventgrade::consume;
use crate::eventgrade::testsupport::{Fixture, LADDER, catalog, chapter, cutoff, now};

const IN_FLIGHT: &str = "INSERT INTO event_grade_collection_leases(job_key,region,kind,event_id,chapter_id,fence_epoch,owner_instance,claimed_at,lease_expires_at)
     VALUES ('cutoff:test','jp','cutoff',$1,$2,1,'collector-c:test',statement_timestamp(),statement_timestamp()+interval '1 minute')";
const RELEASE: &str = "UPDATE event_grade_collection_leases SET owner_instance = NULL, claimed_at = NULL, lease_expires_at = NULL";

async fn consumed(fixture: &Fixture) {
    let consumed = consume(&fixture.worker, GradeRegion::Jp, 10)
        .await
        .expect("consume");
    assert!(consumed.stopped.is_none(), "{:?}", consumed.stopped);
}

async fn decided(fixture: &Fixture, region: GradeRegion) -> bool {
    decide(&fixture.worker, region).await.expect("decide")
}

fn unavailable(request_id: i64) -> EventGrade {
    EventGrade {
        request_id,
        region: Region::Jp,
        score: 34,
        outcome: Outcome::Unavailable,
    }
}

#[tokio::test]
async fn only_named_regions_decide_and_settled_decisions_leave_pending() {
    let fixture = Fixture::new().await;
    let expired = chapter("expired", now() - Duration::hours(26));
    fixture
        .catalog(now(), &catalog(std::slice::from_ref(&expired)))
        .await;
    consumed(&fixture).await;
    let id = fixture.request("1", 34, &expired).await;
    assert!(decided(&fixture, GradeRegion::Us).await);
    assert_eq!(
        fixture.outcome(id).await,
        (String::new(), false, String::new())
    );
    assert!(decided(&fixture, GradeRegion::Jp).await);
    let due = pending(&fixture.worker).await.expect("pending");
    let room = "room-1".to_owned();
    assert_eq!(
        due,
        [Pending {
            room,
            grade: unavailable(id)
        }]
    );
    assert!(
        settle(&fixture.worker, &unavailable(id), None)
            .await
            .expect("settle")
    );
    assert!(
        !settle(&fixture.worker, &unavailable(id), None)
            .await
            .expect("settle again")
    );
    assert_eq!(
        fixture.outcome(id).await,
        ("unavailable".to_owned(), true, String::new())
    );
    assert_eq!(
        pending(&fixture.worker).await.expect("pending after"),
        Vec::<Pending>::new()
    );
}

#[tokio::test]
async fn a_rejected_dispatch_is_recorded_and_leaves_pending() {
    let fixture = Fixture::new().await;
    let expired = chapter("expired", now() - Duration::hours(26));
    fixture
        .catalog(now(), &catalog(std::slice::from_ref(&expired)))
        .await;
    consumed(&fixture).await;
    let rejected = fixture.request("1", 34, &expired).await;
    let kept = fixture.request("2", 34, &expired).await;
    assert!(decided(&fixture, GradeRegion::Jp).await);
    let terminal = Some(Rejection::Terminal);
    assert!(
        settle(&fixture.worker, &unavailable(rejected), terminal)
            .await
            .expect("settle")
    );
    assert_eq!(
        fixture.outcome(rejected).await,
        (
            "unavailable".to_owned(),
            false,
            "rejected_terminal".to_owned()
        )
    );
    let due = pending(&fixture.worker).await.expect("pending");
    assert_eq!(
        due.iter()
            .map(|due| due.grade.request_id)
            .collect::<Vec<_>>(),
        [kept]
    );
}

#[tokio::test]
async fn a_final_snapshot_grades_every_request() {
    let fixture = Fixture::new().await;
    let now = now();
    let c = chapter("requested", now - Duration::HOUR);
    fixture
        .catalog(now, &catalog(std::slice::from_ref(&c)))
        .await;
    consumed(&fixture).await;
    let scores = [110, 100, 90, 70, 50, 20, 1];
    let mut ids = Vec::new();
    for (user, score) in scores.into_iter().enumerate() {
        ids.push(fixture.request(&user.to_string(), score, &c).await);
    }
    fixture.cutoff(now, &cutoff(&c, true, &LADDER)).await;
    consumed(&fixture).await;
    assert!(decided(&fixture, GradeRegion::Jp).await);
    let mut outcomes = Vec::new();
    for id in ids {
        outcomes.push(fixture.outcome(id).await.0);
    }
    let expected = [
        "top500", "boundary", "top1000", "boundary", "top5000", "boundary", "outside",
    ];
    assert_eq!(outcomes, expected);
}

#[tokio::test]
async fn an_expired_chapter_with_only_a_provisional_border_is_unavailable() {
    let fixture = Fixture::new().await;
    let c = chapter("provisional", now() - Duration::hours(26));
    fixture
        .catalog(now(), &catalog(std::slice::from_ref(&c)))
        .await;
    consumed(&fixture).await;
    let id = fixture.request("1", 90, &c).await;
    let collected = c.reveals_at.get() + Duration::hours(23);
    fixture.cutoff(collected, &cutoff(&c, false, &LADDER)).await;
    consumed(&fixture).await;
    assert_eq!(fixture.snapshot(&c, false).await.0.len(), LADDER.len());
    assert!(decided(&fixture, GradeRegion::Jp).await);
    assert_eq!(fixture.outcome(id).await.0, "unavailable");
}

#[tokio::test]
async fn decisions_wait_for_a_published_final_to_be_consumed() {
    let fixture = Fixture::new().await;
    let c = chapter("late-consumed", now() - Duration::hours(26));
    fixture
        .catalog(now(), &catalog(std::slice::from_ref(&c)))
        .await;
    consumed(&fixture).await;
    let id = fixture.request("1", 90, &c).await;
    let collected = c.reveals_at.get() + Duration::hours(23);
    fixture
        .cutoff(collected, &cutoff(&c, true, &[(1, 50)]))
        .await;
    assert!(!decided(&fixture, GradeRegion::Jp).await);
    assert_eq!(fixture.outcome(id).await.0, "");
    consumed(&fixture).await;
    assert!(decided(&fixture, GradeRegion::Jp).await);
    assert_eq!(fixture.outcome(id).await.0, "top1");
}

#[tokio::test]
async fn decisions_defer_while_a_cutoff_lease_is_in_flight() {
    let fixture = Fixture::new().await;
    let c = chapter("in-flight", now() - Duration::hours(26));
    fixture
        .catalog(now(), &catalog(std::slice::from_ref(&c)))
        .await;
    consumed(&fixture).await;
    let id = fixture.request("1", 90, &c).await;
    fixture.exec(IN_FLIGHT, &[&c.event_id, &c.chapter_id]).await;
    assert!(!decided(&fixture, GradeRegion::Jp).await);
    assert_eq!(fixture.outcome(id).await.0, "");
    fixture.exec(RELEASE, &[]).await;
    assert!(decided(&fixture, GradeRegion::Jp).await);
    assert_eq!(fixture.outcome(id).await.0, "unavailable");
}

#[tokio::test]
async fn decisions_publish_once_and_a_lost_receipt_republishes_as_a_duplicate() {
    let fixture = Fixture::new().await;
    let expired = chapter("expired", now() - Duration::hours(26));
    fixture
        .catalog(now(), &catalog(std::slice::from_ref(&expired)))
        .await;
    consumed(&fixture).await;
    let id = fixture.request("1", 34, &expired).await;
    assert!(decided(&fixture, GradeRegion::Jp).await);
    let ledger = Publisher::new(
        Store::new(fixture.worker.clone()),
        std::sync::Arc::default(),
        1000,
    );
    let first = publish(&fixture.worker, &ledger).await.expect("publish");
    assert_eq!((first.settled, first.failures.len()), (1, 0));
    assert_eq!(
        fixture.outcome(id).await,
        ("unavailable".to_owned(), true, String::new())
    );
    fixture
        .exec("UPDATE event_grade_requests SET published_at = NULL", &[])
        .await;
    let again = publish(&fixture.worker, &ledger).await.expect("republish");
    assert_eq!((again.settled, again.failures.len()), (1, 0));
    let deliveries = fixture
        .count(
            "SELECT count(*) FROM alarm_dispatch_deliveries WHERE room_id = $1",
            &[&"room-1"],
        )
        .await;
    assert_eq!(deliveries, 1);
    let nothing = publish(&fixture.worker, &ledger)
        .await
        .expect("nothing pending");
    assert_eq!((nothing.settled, nothing.failures.len()), (0, 0));
}
