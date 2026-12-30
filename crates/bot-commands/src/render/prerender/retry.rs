use std::collections::HashMap;
use std::time::Duration;

use tokio::time::Instant;

use crate::render::calendar::CalendarMonth;
use crate::render::metrics::Mode;

pub(in crate::render) const RETRY_DELAY: Duration = Duration::from_mins(1);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Target {
    Members,
    Month(CalendarMonth),
    Channel(String),
}

#[derive(Debug)]
struct Attempt {
    due: Option<Instant>,
    delay: Duration,
}

#[derive(Debug, Default)]
pub(super) struct Retries(HashMap<Target, Attempt>);

impl Retries {
    pub(super) fn succeeded(&mut self, target: &Target) {
        self.0.remove(target);
    }

    pub(super) fn failed(&mut self, target: Target, mode: Mode, now: Instant, longest: Duration) {
        let delay = match self.0.get(&target) {
            Some(Attempt { due: None, delay }) => delay.saturating_mul(2).min(longest),
            Some(Attempt { delay, .. }) if mode == Mode::Full => *delay,
            _ => RETRY_DELAY,
        };
        let due = Some(now + delay);
        self.0.insert(target, Attempt { due, delay });
    }

    pub(super) fn next_due(&mut self) -> Option<Instant> {
        self.0.retain(|_, attempt| attempt.due.is_some());
        self.0.values().filter_map(|attempt| attempt.due).min()
    }

    pub(super) fn take_due(&mut self, now: Instant) -> Vec<Target> {
        self.0
            .iter_mut()
            .filter(|(_, attempt)| attempt.due.is_some_and(|due| due <= now))
            .map(|(target, attempt)| {
                attempt.due = None;
                target.clone()
            })
            .collect()
    }
}
