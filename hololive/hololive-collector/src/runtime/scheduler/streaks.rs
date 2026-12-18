use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::time::Duration;

use hololive_collector_core::collection::JobKind;
use time::OffsetDateTime;

pub(super) const LOG_INTERVAL: Duration = Duration::from_mins(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Streak {
    pub since: OffsetDateTime,
    last_logged: OffsetDateTime,
    pub failures: u64,
    pub suppressed: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Decision {
    pub emit: bool,
    pub since: OffsetDateTime,
    pub suppressed: u64,
}

impl Streak {
    fn observe(&mut self, now: OffsetDateTime) -> Decision {
        self.failures += 1;
        if now - self.last_logged < LOG_INTERVAL {
            self.suppressed += 1;
            return Decision {
                emit: false,
                since: self.since,
                suppressed: self.suppressed,
            };
        }
        let decision = Decision {
            emit: true,
            since: self.since,
            suppressed: self.suppressed,
        };
        self.last_logged = now;
        self.suppressed = 0;
        decision
    }
}

pub(super) type Recovered = (Option<JobKind>, Streak);

#[derive(Default)]
pub(super) struct Streaks(HashMap<Option<JobKind>, Streak>);

impl Streaks {
    pub(super) fn observe(&mut self, scope: Option<JobKind>, now: OffsetDateTime) -> Decision {
        match self.0.entry(scope) {
            Entry::Occupied(mut entry) => entry.get_mut().observe(now),
            Entry::Vacant(entry) => {
                entry.insert(Streak {
                    since: now,
                    last_logged: now,
                    failures: 1,
                    suppressed: 0,
                });
                Decision {
                    emit: true,
                    since: now,
                    suppressed: 0,
                }
            }
        }
    }

    pub(super) fn recover(
        &mut self,
        scopes: impl IntoIterator<Item = Option<JobKind>>,
    ) -> Vec<Recovered> {
        scopes
            .into_iter()
            .filter_map(|scope| self.0.remove(&scope).map(|streak| (scope, streak)))
            .collect()
    }
}
