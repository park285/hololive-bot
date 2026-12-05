use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

pub(super) const FAILURE_THRESHOLD: u32 = 3;
pub(super) const RESET_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
struct State {
    failures: u32,
    opened_at: Option<Instant>,
}

pub(super) struct Breaker {
    state: Mutex<State>,
    threshold: u32,
    reset: Duration,
}

impl Breaker {
    pub(super) fn new(threshold: u32, reset: Duration) -> Self {
        Self {
            state: Mutex::default(),
            threshold: threshold.max(1),
            reset,
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn allow(&self) -> bool {
        let mut state = self.state();
        match state.opened_at {
            None => true,
            Some(at) if at.elapsed() > self.reset => {
                *state = State::default();
                true
            }
            Some(_) => false,
        }
    }

    pub(super) fn record_success(&self) {
        self.state().failures = 0;
    }

    pub(super) fn record_failure(&self) -> bool {
        let mut state = self.state();
        if state.opened_at.is_some() {
            return false;
        }
        state.failures += 1;
        if state.failures < self.threshold {
            return false;
        }
        state.opened_at = Some(Instant::now());
        true
    }

    pub(super) fn is_open(&self) -> bool {
        self.state()
            .opened_at
            .is_some_and(|at| at.elapsed() <= self.reset)
    }

    pub(super) fn failures(&self) -> u32 {
        self.state().failures
    }

    pub(super) fn retry_after(&self) -> Duration {
        self.state()
            .opened_at
            .map_or(Duration::ZERO, |at| self.reset.saturating_sub(at.elapsed()))
    }
}
