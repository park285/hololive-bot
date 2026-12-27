use std::collections::HashSet;

use hololive_collector_lease::{CandidatePage, JobSpec};

use crate::runtime::Enqueue;

use super::queue::Room;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Halt {
    Full,
    Canceled,
    Global,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Outcome {
    pub discovered: usize,
    pub truncated: bool,
    pub stopped_early: bool,
    pub halt: Option<Halt>,
    pub queried: usize,
    pub visited: usize,
    pub succeeded: Vec<usize>,
    pub limits: Vec<usize>,
}

pub(super) struct Cycle {
    start: usize,
    total: usize,
    batch: usize,
    remaining: usize,
    excluded_set: HashSet<String>,
    pub excluded: Vec<String>,
    pub outcome: Outcome,
}

pub(super) fn discovery_limit(remaining: usize, runners: usize, batch: usize) -> usize {
    if remaining == 0 || runners == 0 || batch == 0 {
        return 0;
    }
    let fair_share = remaining.div_ceil(runners).max(1);
    remaining.min(batch).min(fair_share)
}

impl Cycle {
    pub(super) fn new(start: usize, total: usize, batch: usize, room: Room) -> Self {
        let excluded_set: HashSet<String> = room.excluded.iter().cloned().collect();
        Self {
            start,
            total,
            batch,
            remaining: room.free,
            excluded_set,
            excluded: room.excluded,
            outcome: Outcome::default(),
        }
    }

    pub(super) const fn total(&self) -> usize {
        self.total
    }

    pub(super) const fn runner(&self, index: usize) -> usize {
        (self.start + index) % self.total
    }

    pub(super) const fn visit(&mut self) -> bool {
        if self.remaining == 0 {
            self.outcome.halt = Some(Halt::Full);
            self.outcome.stopped_early = true;
            return false;
        }
        self.outcome.visited += 1;
        true
    }

    pub(super) fn limit(&mut self, index: usize) -> usize {
        let limit = discovery_limit(self.remaining, self.total - index, self.batch);
        self.outcome.limits.push(limit);
        self.outcome.queried += 1;
        limit
    }

    pub(super) const fn fail(&mut self, local: bool) -> bool {
        if !local {
            self.outcome.halt = Some(Halt::Global);
        }
        !local
    }

    pub(super) fn apply(
        &mut self,
        index: usize,
        page: &CandidatePage,
        offer: impl FnMut(&JobSpec) -> Enqueue,
    ) -> bool {
        self.outcome.discovered += page.jobs.len();
        self.outcome.truncated |= page.truncated;
        self.outcome.succeeded.push(self.runner(index));
        let stop = self.offer_all(&page.jobs, offer);
        self.outcome.stopped_early = stop && index + 1 < self.total;
        stop
    }

    fn offer_all(&mut self, jobs: &[JobSpec], mut offer: impl FnMut(&JobSpec) -> Enqueue) -> bool {
        for spec in jobs {
            match offer(spec) {
                Enqueue::Accepted => {
                    self.exclude(spec.key());
                    self.remaining = self.remaining.saturating_sub(1);
                }
                Enqueue::Deduped => self.exclude(spec.key()),
                Enqueue::Full => return self.halt(Halt::Full),
                Enqueue::Canceled | Enqueue::Invalid => return self.halt(Halt::Canceled),
            }
            if self.remaining == 0 {
                return self.halt(Halt::Full);
            }
        }
        false
    }

    const fn halt(&mut self, halt: Halt) -> bool {
        self.outcome.halt = Some(halt);
        true
    }

    fn exclude(&mut self, key: &str) {
        if !self.excluded_set.contains(key) {
            self.excluded_set.insert(key.to_owned());
            self.excluded.push(key.to_owned());
        }
    }

    pub(super) const fn next_cursor(&self) -> usize {
        let outcome = &self.outcome;
        if matches!(outcome.halt, Some(Halt::Global | Halt::Canceled)) {
            return self.start;
        }
        if outcome.stopped_early && outcome.queried > 0 {
            return (self.start + outcome.visited) % self.total;
        }
        (self.start + 1) % self.total
    }
}
