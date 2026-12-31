use hololive_model::contracts::alarm::GradeRegion;
use hololive_model::contracts::eventgrade::{Binding, CatalogObservation, Chapter};
use std::assert_matches;
use time::Duration;

use super::{Consumed, Stop, consume};
use crate::eventgrade::testsupport::{Fixture, LADDER, catalog, chapter, cutoff, now};

const BUMP_VERSION: &str =
    "UPDATE event_grade_observations SET schema_version = 2 WHERE region = 'jp' AND seq = $1";
const DROP_VERSION_CHECK: &str = "ALTER TABLE event_grade_observations DROP CONSTRAINT event_grade_observations_schema_version_check";
const DELETE: &str = "DELETE FROM event_grade_observations WHERE region = 'jp' AND seq = $1";

async fn run(fixture: &Fixture, limit: usize) -> Consumed {
    consume(&fixture.worker, GradeRegion::Jp, limit)
        .await
        .expect("consume transaction")
}

fn counts(consumed: &Consumed) -> (usize, usize) {
    (consumed.applied, consumed.rejected)
}

fn empty() -> CatalogObservation {
    catalog(&[])
}

#[tokio::test]
async fn observations_apply_in_order_and_rejections_are_skipped() {
    let fixture = Fixture::new().await;
    let now = now();
    let c = chapter("consumed", now + Duration::HOUR);
    fixture
        .catalog(now - Duration::SECOND, &catalog(std::slice::from_ref(&c)))
        .await;
    let unknown = chapter("unknown", now + Duration::HOUR);
    fixture
        .cutoff(now, &cutoff(&unknown, false, &[(1, 5)]))
        .await;
    fixture.cutoff(now, &cutoff(&c, false, &[(1, 7)])).await;
    let first = run(&fixture, 10).await;
    assert_eq!(counts(&first), (2, 1));
    assert!(first.stopped.is_none(), "{:?}", first.stopped);
    assert_eq!(fixture.applied().await, 3);
    assert_eq!(fixture.targets().await, std::slice::from_ref(&c.chapter_id));
    assert_eq!(fixture.snapshot(&c, false).await, (vec![1], vec![7]));
    let again = run(&fixture, 10).await;
    assert_eq!(counts(&again), (0, 0));
    assert!(again.stopped.is_none());
}

#[tokio::test]
async fn helper_wire_payloads_decode_quoted_scores() {
    let fixture = Fixture::new().await;
    let now = now();
    let c = chapter("wire", now + Duration::HOUR);
    let catalog = serde_json::to_string(&catalog(std::slice::from_ref(&c))).expect("catalog json");
    fixture.publish("catalog", now, now, &catalog).await;
    let cutoff = format!(
        r#"{{"event_id":"{}","chapter_id":"{}","board_kind":"marathon_score","final":false,"ranks":[{{"rank":1,"score":"9007199254740993"}},{{"rank":10,"score":"5"}}]}}"#,
        c.event_id, c.chapter_id
    );
    fixture.publish("cutoff", now, now, &cutoff).await;
    assert_eq!(counts(&run(&fixture, 10).await), (2, 0));
    assert_eq!(
        fixture.snapshot(&c, false).await,
        (vec![1, 10], vec![9_007_199_254_740_993, 5])
    );
}

#[tokio::test]
async fn an_unsupported_schema_version_stops_after_committing_the_prefix() {
    let fixture = Fixture::new().await;
    let now = now();
    fixture.exec(DROP_VERSION_CHECK, &[]).await;
    fixture.catalog(now, &empty()).await;
    let absent = chapter("absent", now + Duration::HOUR);
    fixture
        .cutoff(now, &cutoff(&absent, false, &[(1, 5)]))
        .await;
    let bumped = fixture.catalog(now, &empty()).await;
    fixture.catalog(now, &empty()).await;
    fixture.exec(BUMP_VERSION, &[&bumped]).await;
    let consumed = run(&fixture, 10).await;
    assert_eq!(counts(&consumed), (1, 1));
    assert_matches!(
        consumed.stopped,
        Some(Stop::Version { seq, version: 2 }) if seq == bumped,
        "{:?}",
        consumed.stopped,
    );
    assert_eq!(fixture.applied().await, bumped - 1);
}

#[tokio::test]
async fn an_unsupported_first_observation_leaves_the_offset() {
    let fixture = Fixture::new().await;
    let now = now();
    fixture.exec(DROP_VERSION_CHECK, &[]).await;
    let seq = fixture.catalog(now, &empty()).await;
    fixture.exec(BUMP_VERSION, &[&seq]).await;
    let consumed = run(&fixture, 10).await;
    assert_matches!(consumed.stopped, Some(Stop::Version { .. }));
    assert_eq!(fixture.applied().await, 0);
}

#[tokio::test]
async fn a_sequence_gap_stops_the_region() {
    let fixture = Fixture::new().await;
    let now = now();
    let first = fixture.catalog(now, &empty()).await;
    let gap = fixture.catalog(now, &empty()).await;
    fixture.catalog(now, &empty()).await;
    fixture.exec(DELETE, &[&gap]).await;
    let consumed = run(&fixture, 10).await;
    assert_eq!(counts(&consumed), (1, 0));
    assert_matches!(
        consumed.stopped,
        Some(Stop::Gap { expected, .. }) if expected == gap,
        "{:?}",
        consumed.stopped,
    );
    assert_eq!(fixture.applied().await, first);
}

#[tokio::test]
async fn deleting_applied_observations_does_not_interrupt_consumption() {
    let fixture = Fixture::new().await;
    let now = now();
    let first = fixture.catalog(now - Duration::seconds(2), &empty()).await;
    let second = fixture.catalog(now - Duration::SECOND, &empty()).await;
    assert_eq!(counts(&run(&fixture, 10).await), (2, 0));
    fixture.exec(DELETE, &[&first]).await;
    fixture.exec(DELETE, &[&second]).await;
    let idle = run(&fixture, 10).await;
    assert_eq!(counts(&idle), (0, 0));
    assert!(idle.stopped.is_none(), "{:?}", idle.stopped);
    let third = fixture.catalog(now, &empty()).await;
    let resumed = run(&fixture, 10).await;
    assert_eq!(counts(&resumed), (1, 0));
    assert!(resumed.stopped.is_none(), "{:?}", resumed.stopped);
    assert_eq!(fixture.applied().await, third);
}

#[tokio::test]
async fn a_missing_published_tail_stops_the_region() {
    let fixture = Fixture::new().await;
    let now = now();
    let applied = fixture.catalog(now - Duration::seconds(2), &empty()).await;
    let missing = fixture.catalog(now - Duration::SECOND, &empty()).await;
    fixture.exec(DELETE, &[&missing]).await;
    let consumed = run(&fixture, 10).await;
    assert_eq!(counts(&consumed), (1, 0));
    assert_matches!(
        consumed.stopped,
        Some(Stop::Tail { next, published }) if next == missing && published == missing,
        "{:?}",
        consumed.stopped,
    );
    assert_eq!(fixture.applied().await, applied);
    let after = run(&fixture, 10).await;
    assert_eq!(counts(&after), (0, 0));
    assert_matches!(after.stopped, Some(Stop::Tail { .. }));
}

#[tokio::test]
async fn an_invalid_catalog_is_rejected_and_consumption_continues() {
    let fixture = Fixture::new().await;
    let now = now();
    let c = chapter("valid-after-bad", now + Duration::HOUR);
    let bad = Chapter {
        ends_at: chapter("inverted", now + Duration::HOUR).starts_at,
        ..chapter("inverted", now + Duration::HOUR)
    };
    fixture
        .catalog(now - Duration::SECOND, &catalog(&[bad]))
        .await;
    let last = fixture
        .catalog(now, &catalog(std::slice::from_ref(&c)))
        .await;
    assert_eq!(counts(&run(&fixture, 10).await), (1, 1));
    assert_eq!(fixture.applied().await, last);
    assert_eq!(fixture.targets().await, [c.chapter_id]);
}

#[tokio::test]
async fn batches_are_limited_and_resume() {
    let fixture = Fixture::new().await;
    let now = now();
    for back in [3, 2, 1] {
        fixture
            .catalog(now - Duration::seconds(back), &empty())
            .await;
    }
    let first = run(&fixture, 2).await;
    assert_eq!(counts(&first), (2, 0));
    assert!(first.stopped.is_none());
    assert_eq!(fixture.applied().await, 2);
    assert_eq!(counts(&run(&fixture, 2).await), (1, 0));
    assert_eq!(fixture.applied().await, 3);
}

#[tokio::test]
async fn a_final_border_freezes_one_whole_snapshot() {
    let fixture = Fixture::new().await;
    let now = now();
    let c = chapter("contest", now - Duration::HOUR);
    fixture
        .catalog(
            now - Duration::seconds(5),
            &catalog(std::slice::from_ref(&c)),
        )
        .await;
    fixture
        .cutoff(now - Duration::MINUTE, &cutoff(&c, true, &LADDER))
        .await;
    fixture
        .cutoff(
            now - Duration::seconds(4),
            &cutoff(&c, true, &[LADDER[0], (777, 88)]),
        )
        .await;
    let reversed: Vec<_> = LADDER.iter().rev().copied().collect();
    fixture
        .cutoff(now - Duration::seconds(3), &cutoff(&c, true, &reversed))
        .await;
    fixture
        .cutoff(now - Duration::seconds(2), &cutoff(&c, true, &LADDER[..1]))
        .await;
    let bumped = [(100, 131), LADDER[1], LADDER[2], LADDER[3]];
    fixture
        .cutoff(now - Duration::SECOND, &cutoff(&c, true, &bumped))
        .await;
    assert_eq!(counts(&run(&fixture, 10).await), (3, 3));
    assert_eq!(
        fixture.snapshot(&c, true).await,
        (vec![100, 500, 1000, 5000], vec![130, 100, 70, 20])
    );
}

#[tokio::test]
async fn a_provisional_border_replaces_older_ranks_only() {
    let fixture = Fixture::new().await;
    let now = now();
    let c = chapter("contest", now + Duration::HOUR);
    fixture
        .catalog(
            now - Duration::seconds(5),
            &catalog(std::slice::from_ref(&c)),
        )
        .await;
    fixture
        .cutoff(now - Duration::MINUTE, &cutoff(&c, false, &LADDER))
        .await;
    fixture
        .cutoff(now - Duration::seconds(2), &cutoff(&c, false, &LADDER[..2]))
        .await;
    fixture
        .cutoff(now - Duration::seconds(3), &cutoff(&c, false, &LADDER))
        .await;
    assert_eq!(counts(&run(&fixture, 10).await), (3, 1));
    assert_eq!(
        fixture.snapshot(&c, false).await,
        (vec![100, 1000], vec![130, 70])
    );
}

#[tokio::test]
async fn rebinding_a_chapter_to_another_event_quarantines_it_until_confirmed() {
    let fixture = Fixture::new().await;
    let now = now() - Duration::seconds(10);
    let c = chapter("a", now + Duration::HOUR);
    let other = Chapter {
        event_id: "b".to_owned(),
        ..c.clone()
    };
    fixture
        .catalog(
            now - Duration::SECOND,
            &catalog(&[c.clone(), other.clone()]),
        )
        .await;
    fixture
        .catalog(now - Duration::SECOND, &catalog(std::slice::from_ref(&c)))
        .await;
    fixture
        .catalog(now, &catalog(std::slice::from_ref(&other)))
        .await;
    assert_eq!(counts(&run(&fixture, 10).await), (2, 1));
    assert_eq!(fixture.targets().await, Vec::<String>::new());
    fixture
        .catalog(
            now + Duration::MILLISECOND,
            &catalog(std::slice::from_ref(&c)),
        )
        .await;
    assert_eq!(counts(&run(&fixture, 10).await), (1, 0));
    assert_eq!(fixture.targets().await, [c.chapter_id]);
}

#[tokio::test]
async fn a_conflict_persists_across_empty_catalogs_until_fresh_confirmation() {
    let fixture = Fixture::new().await;
    let now = now() - Duration::seconds(10);
    let c = chapter("conflicted", now - Duration::HOUR);
    fixture
        .catalog(now, &catalog(std::slice::from_ref(&c)))
        .await;
    fixture.cutoff(now, &cutoff(&c, true, &LADDER)).await;
    let conflicted = CatalogObservation {
        conflicts: vec![c.chapter_id.clone()],
        ..empty()
    };
    fixture
        .catalog(now + Duration::milliseconds(100), &conflicted)
        .await;
    fixture
        .cutoff(
            now + Duration::milliseconds(150),
            &cutoff(&c, true, &LADDER),
        )
        .await;
    fixture
        .catalog(now + Duration::milliseconds(200), &empty())
        .await;
    assert_eq!(counts(&run(&fixture, 10).await), (4, 1));
    assert_eq!(fixture.snapshot(&c, true).await, (vec![], vec![]));
    assert_eq!(fixture.targets().await, Vec::<String>::new());
    fixture
        .catalog(
            now + Duration::milliseconds(300),
            &catalog(std::slice::from_ref(&c)),
        )
        .await;
    run(&fixture, 10).await;
    assert_eq!(fixture.targets().await, [c.chapter_id]);
}

#[tokio::test]
async fn reassigned_and_unconfirmed_bindings_are_quarantined() {
    let fixture = Fixture::new().await;
    let now = now() - Duration::seconds(10);
    let c = chapter("original", now - Duration::HOUR);
    let kept = chapter("kept", now - Duration::HOUR);
    fixture
        .catalog(now, &catalog(&[c.clone(), kept.clone()]))
        .await;
    let other = chapter("other", now - Duration::HOUR);
    let reassigned = CatalogObservation {
        chapters: vec![other.clone()],
        bindings: vec![
            Binding {
                event_id: "replacement".to_owned(),
                chapter_id: c.chapter_id.clone(),
            },
            Binding {
                event_id: other.event_id.clone(),
                chapter_id: other.chapter_id.clone(),
            },
            Binding {
                event_id: kept.event_id.clone(),
                chapter_id: kept.chapter_id.clone(),
            },
        ],
        ..empty()
    };
    fixture
        .catalog(now + Duration::milliseconds(100), &reassigned)
        .await;
    assert_eq!(counts(&run(&fixture, 10).await), (2, 0));
    assert_eq!(
        fixture.targets().await,
        [kept.chapter_id.clone(), other.chapter_id]
    );
    let interrupted = CatalogObservation {
        quarantine_missing: true,
        ..empty()
    };
    fixture
        .catalog(now + Duration::milliseconds(200), &interrupted)
        .await;
    run(&fixture, 10).await;
    assert_eq!(fixture.targets().await, Vec::<String>::new());
}

#[tokio::test]
async fn a_reschedule_drops_a_final_started_before_the_corrected_reveal() {
    let fixture = Fixture::new().await;
    let now = now() - Duration::seconds(10);
    let mut c = chapter("straddled", now - Duration::MINUTE);
    c.event_ends_at = c.ends_at;
    c.reveals_at =
        hololive_shared::rfc3339::Timestamp::new(now - Duration::seconds(10)).expect("range");
    fixture
        .catalog(
            now - Duration::milliseconds(200),
            &catalog(std::slice::from_ref(&c)),
        )
        .await;
    fixture
        .cutoff_at(now - Duration::seconds(5), now, &cutoff(&c, true, &LADDER))
        .await;
    c.reveals_at =
        hololive_shared::rfc3339::Timestamp::new(now - Duration::seconds(2)).expect("range");
    fixture
        .catalog(
            now - Duration::milliseconds(100),
            &catalog(std::slice::from_ref(&c)),
        )
        .await;
    fixture
        .cutoff_at(now - Duration::SECOND, now, &cutoff(&c, true, &LADDER[..2]))
        .await;
    assert_eq!(counts(&run(&fixture, 10).await), (4, 0));
    assert_eq!(
        fixture.snapshot(&c, true).await,
        (vec![100, 1000], vec![130, 70])
    );
}
