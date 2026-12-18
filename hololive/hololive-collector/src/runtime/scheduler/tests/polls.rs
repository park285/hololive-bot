use std::time::Duration;

use hololive_collector_core::collection::JobKind;
use hololive_collector_lease::CandidatePage;
use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;

use super::super::polls::{MAX_CANDIDATE_POLL_SKIP, Observed, Polls};
use super::spec;

const KIND: JobKind = JobKind::CommunityCollect;

fn page(jobs: usize, truncated: bool, next_due_at: Option<OffsetDateTime>) -> CandidatePage {
    CandidatePage {
        jobs: (0..jobs).map(spec).collect(),
        truncated,
        next_due_at: next_due_at.and_then(Timestamp::new),
    }
}

fn observe(polls: &mut Polls, page: Option<&CandidatePage>, started: OffsetDateTime) {
    let revision = polls.revision(KIND);
    polls.observe(&Observed {
        kind: KIND,
        generation: 1,
        revision,
        started,
        page,
        limit: 2,
    });
}

fn polls() -> Polls {
    let mut polls = Polls::default();
    polls.set_projection(1);
    polls.snapshot();
    polls
}

#[test]
fn a_short_page_skips_until_its_hint_or_ten_seconds() {
    let started = OffsetDateTime::UNIX_EPOCH + Duration::from_hours(1);
    let mut polls = polls();
    observe(&mut polls, Some(&page(1, false, None)), started);
    assert!(polls.skip(KIND, started + Duration::from_secs(9)));
    assert!(!polls.skip(KIND, started + MAX_CANDIDATE_POLL_SKIP));
    let due = started + Duration::from_secs(3);
    observe(&mut polls, Some(&page(0, false, Some(due))), started);
    assert!(polls.skip(KIND, started + Duration::from_secs(2)));
    assert!(!polls.skip(KIND, due));
}

#[test]
fn full_truncated_or_failed_pages_are_polled_again() {
    let started = OffsetDateTime::UNIX_EPOCH;
    let soon = started + Duration::from_secs(1);
    for observed in [Some(page(2, false, None)), Some(page(1, true, None)), None] {
        let mut polls = polls();
        observe(&mut polls, observed.as_ref(), started);
        assert!(!polls.skip(KIND, soon));
    }
}

#[test]
fn a_new_projection_or_a_finished_job_clears_the_skip() {
    let started = OffsetDateTime::UNIX_EPOCH;
    let soon = started + Duration::from_secs(1);
    let mut moved = polls();
    observe(&mut moved, Some(&page(0, false, None)), started);
    moved.set_projection(2);
    assert!(!moved.skip(KIND, soon));
    let mut finished = polls();
    observe(&mut finished, Some(&page(0, false, None)), started);
    finished.invalidate(KIND);
    assert!(!finished.skip(KIND, soon));
}

#[test]
fn a_job_finishing_during_the_query_does_not_restore_the_skip() {
    let started = OffsetDateTime::UNIX_EPOCH;
    let mut polls = polls();
    let revision = polls.revision(KIND);
    polls.invalidate(KIND);
    polls.observe(&Observed {
        kind: KIND,
        generation: 1,
        revision,
        started,
        page: Some(&page(0, false, None)),
        limit: 2,
    });
    assert!(!polls.skip(KIND, started + Duration::from_secs(1)));
}
