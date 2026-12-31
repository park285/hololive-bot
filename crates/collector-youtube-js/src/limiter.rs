use std::mem::DropGuard;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

#[derive(Debug, Default)]
struct State {
    last: Option<Instant>,
    seq: u64,
}

#[derive(Debug)]
pub struct RateLimiter {
    interval: Duration,
    state: Mutex<State>,
}

#[derive(Clone, Copy, Debug)]
struct Reservation {
    previous: Option<Instant>,
    seq: u64,
}

impl RateLimiter {
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            state: Mutex::default(),
        }
    }

    pub async fn wait(&self) {
        let Some((ready, reservation)) = self.reserve_next() else {
            return;
        };
        if ready <= Instant::now() {
            return;
        }
        let pending = DropGuard::new(reservation, |reservation| self.rollback(reservation));
        tokio::time::sleep_until(ready).await;
        DropGuard::dismiss(pending);
    }

    pub fn reserve(&self, calls: u32) {
        if calls == 0 || self.interval.is_zero() {
            return;
        }
        let mut state = self.lock();
        let next = self.next_slot(&state, Instant::now());
        state.last = Some(next + self.interval * (calls - 1));
        state.seq += u64::from(calls);
    }

    fn reserve_next(&self) -> Option<(Instant, Reservation)> {
        if self.interval.is_zero() {
            return None;
        }
        let mut state = self.lock();
        let next = self.next_slot(&state, Instant::now());
        let previous = state.last.replace(next);
        state.seq += 1;
        Some((
            next,
            Reservation {
                previous,
                seq: state.seq,
            },
        ))
    }

    fn next_slot(&self, state: &State, now: Instant) -> Instant {
        state
            .last
            .map_or(now, |last| (last + self.interval).max(now))
    }

    fn rollback(&self, reservation: Reservation) {
        let mut state = self.lock();
        if state.seq == reservation.seq {
            state.last = reservation.previous;
            state.seq += 1;
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests;
