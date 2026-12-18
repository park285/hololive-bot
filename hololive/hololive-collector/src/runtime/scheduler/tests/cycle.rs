use hololive_collector_lease::CandidatePage;

use crate::runtime::Enqueue;

use super::super::cycle::{Cycle, Halt, discovery_limit};
use super::super::queue::Room;
use super::spec;

fn cycle(start: usize, total: usize, free: usize) -> Cycle {
    Cycle::new(
        start,
        total,
        2,
        Room {
            free,
            excluded: Vec::new(),
        },
    )
}

fn page(jobs: usize) -> CandidatePage {
    CandidatePage {
        jobs: (0..jobs).map(spec).collect(),
        truncated: false,
        next_due_at: None,
    }
}

#[test]
fn query_limits_share_the_remaining_capacity_fairly() {
    let cases = [
        ((0, 3, 4), 0),
        ((10, 3, 4), 4),
        ((10, 3, 100), 4),
        ((2, 5, 4), 1),
        ((5, 1, 3), 3),
        ((1, 1, 0), 0),
        ((3, 0, 4), 0),
    ];
    for ((remaining, runners, batch), want) in cases {
        assert_eq!(
            discovery_limit(remaining, runners, batch),
            want,
            "{remaining} {runners} {batch}"
        );
    }
}

#[test]
fn accepted_candidates_consume_capacity_and_stop_the_cycle_when_full() {
    let mut cycle = cycle(1, 3, 2);
    let visited = cycle.visit();
    let limit = cycle.limit(0);
    let halted = cycle.apply(0, &page(3), |_| Enqueue::Accepted);
    assert_eq!((visited, limit, halted), (true, 1, true));
    let outcome = &cycle.outcome;
    assert_eq!(
        (outcome.halt, outcome.stopped_early, outcome.discovered),
        (Some(Halt::Full), true, 3)
    );
    assert_eq!(outcome.succeeded, [1]);
    assert_eq!((cycle.excluded.len(), cycle.next_cursor()), (2, 2));
}

#[test]
fn duplicates_keep_their_budget_and_the_cursor_advances_by_one() {
    let mut cycle = cycle(0, 3, 2);
    for index in 0..3 {
        assert!(cycle.visit());
        cycle.limit(index);
        assert!(!cycle.apply(index, &page(1), |_| Enqueue::Deduped));
    }
    assert_eq!(cycle.outcome.halt, None);
    assert_eq!(cycle.excluded.len(), 1);
    assert_eq!(cycle.next_cursor(), 1);
}

#[test]
fn global_failures_and_cancellations_keep_the_cursor() {
    let mut failed = cycle(2, 3, 2);
    let steps = [
        failed.visit(),
        failed.fail(true),
        failed.visit(),
        failed.fail(false),
    ];
    assert_eq!(steps, [true, false, true, true]);
    assert_eq!(
        (failed.outcome.halt, failed.next_cursor()),
        (Some(Halt::Global), 2)
    );
    let mut canceled = cycle(1, 3, 2);
    canceled.visit();
    assert!(canceled.apply(0, &page(1), |_| Enqueue::Canceled));
    assert_eq!(
        (canceled.outcome.halt, canceled.next_cursor()),
        (Some(Halt::Canceled), 1)
    );
}

#[test]
fn a_queue_full_answer_halts_without_consuming_capacity() {
    let mut cycle = cycle(0, 2, 2);
    assert!(cycle.visit());
    assert!(cycle.apply(0, &page(2), |_| Enqueue::Full));
    assert_eq!(cycle.outcome.halt, Some(Halt::Full));
    assert_eq!(cycle.excluded, Vec::<String>::new());
}
