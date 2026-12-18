use std::collections::HashMap;
use std::time::Duration;

use hololive_collector_core::collection::JobKind;
use hololive_collector_lease::CandidatePage;
use time::OffsetDateTime;

pub(super) const MAX_CANDIDATE_POLL_SKIP: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Default)]
struct Poll {
    skip_until: Option<OffsetDateTime>,
    revision: u64,
    snapshot: u64,
}

#[derive(Default)]
pub(super) struct Polls {
    projection: i64,
    states: HashMap<JobKind, Poll>,
}

pub(super) struct Observed<'a> {
    pub kind: JobKind,
    pub generation: i64,
    pub revision: u64,
    pub started: OffsetDateTime,
    pub page: Option<&'a CandidatePage>,
    pub limit: usize,
}

impl Polls {
    pub(super) fn snapshot(&mut self) {
        for state in self.states.values_mut() {
            state.snapshot = state.revision;
        }
    }

    pub(super) fn skip(&self, kind: JobKind, now: OffsetDateTime) -> bool {
        self.states
            .get(&kind)
            .and_then(|state| state.skip_until)
            .is_some_and(|until| now < until)
    }

    pub(super) fn revision(&self, kind: JobKind) -> u64 {
        self.states.get(&kind).map_or(0, |state| state.snapshot)
    }

    pub(super) fn set_projection(&mut self, generation: i64) {
        if self.projection != generation {
            for state in self.states.values_mut() {
                state.skip_until = None;
            }
        }
        self.projection = generation;
    }

    pub(super) fn observe(&mut self, observed: &Observed<'_>) {
        if self.projection != observed.generation {
            return;
        }
        let state = self.states.entry(observed.kind).or_default();
        if state.revision != observed.revision {
            return;
        }
        state.skip_until = observed
            .page
            .filter(|page| !page.truncated && page.jobs.len() < observed.limit)
            .map(|page| {
                let until = observed.started + MAX_CANDIDATE_POLL_SKIP;
                page.next_due_at.map_or(until, |due| due.get().min(until))
            });
    }

    pub(super) fn invalidate(&mut self, kind: JobKind) {
        let state = self.states.entry(kind).or_default();
        state.skip_until = None;
        state.revision += 1;
    }
}
