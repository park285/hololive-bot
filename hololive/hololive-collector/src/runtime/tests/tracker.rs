use hololive_shared::contracts::sourceobservation::{CollectionErrorCode, Status};

use crate::runtime::{HandoffState, MAX_HANDOFF_CANDIDATES, Tracker};

#[test]
fn candidates_skip_invalid_and_repeated_ids_and_keep_the_newest() {
    let tracker = Tracker::default();
    tracker.add_candidates([0, -1, 7, 7]);
    assert_eq!(tracker.snapshot().candidates, [7]);
    tracker.add_candidates(100..140);
    let candidates = tracker.snapshot().candidates;
    assert_eq!(candidates.len(), MAX_HANDOFF_CANDIDATES);
    assert_eq!(candidates.first(), Some(&108));
    assert_eq!(candidates.last(), Some(&139));
}

#[test]
fn handoff_reports_the_most_advanced_state_and_drops_dead_candidates() {
    let tracker = Tracker::default();
    tracker.add_candidates([1, 2, 3]);
    let state = tracker
        .apply_handoff(
            &[1, 2, 3],
            &[
                (1, None),
                (2, Some(Status::Processing)),
                (3, Some(Status::DeadLetter)),
            ],
        )
        .expect("handoff");
    assert_eq!(state, HandoffState::Processing);
    assert_eq!(tracker.snapshot().candidates, [2]);
}

#[test]
fn a_processed_candidate_completes_the_handoff_for_good() {
    let tracker = Tracker::default();
    tracker.add_candidates([4, 5]);
    let state = tracker
        .apply_handoff(
            &[4, 5],
            &[(4, Some(Status::Pending)), (5, Some(Status::Processed))],
        )
        .expect("handoff");
    assert_eq!(state, HandoffState::Processed);
    tracker.add_candidates([6]);
    let snapshot = tracker.snapshot();
    assert!(snapshot.handoff_completed);
    assert_eq!(snapshot.candidates, Vec::<i64>::new());
    assert_eq!(
        tracker.apply_handoff(&[], &[]).expect("done"),
        HandoffState::Processed
    );
}

#[test]
fn handoff_rows_must_match_the_requested_ids_in_order() {
    let tracker = Tracker::default();
    for rows in [vec![(1, None)], vec![(2, None), (1, None)]] {
        let error = tracker
            .apply_handoff(&[1, 2], &rows)
            .expect_err("invalid rows");
        assert_eq!(
            error.diagnostic().code(),
            CollectionErrorCode::InternalInvariant
        );
    }
}
