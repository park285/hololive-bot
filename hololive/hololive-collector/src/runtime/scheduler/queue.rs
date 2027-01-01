use std::collections::{HashSet, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::Semaphore;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::runtime::{executor::Job, metrics::Enqueue};

pub(super) struct Queue {
    capacity: usize,
    state: Mutex<State>,
    ready: Semaphore,
}

#[derive(Default)]
struct State {
    pending: VecDeque<Job>,
    members: HashSet<String>,
}

pub(super) struct Room {
    pub free: usize,
    pub excluded: Vec<String>,
}

impl Queue {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            capacity,
            state: Mutex::default(),
            ready: Semaphore::new(0),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) const fn capacity(&self) -> usize {
        self.capacity
    }

    pub(super) fn offer(&self, job: Job) -> Enqueue {
        let mut state = self.state();
        let key = job.spec().key();
        if state.members.contains(key) {
            return Enqueue::Deduped;
        }
        if state.members.len() >= self.capacity {
            return Enqueue::Full;
        }
        state.members.insert(key.to_owned());
        state.pending.push_back(job);
        drop(state);
        self.ready.add_permits(1);
        Enqueue::Accepted
    }

    pub(super) async fn next(&self, stop: &CancellationToken) -> Option<Job> {
        let permit = tokio::select! {
            biased;
            () = stop.cancelled() => return None,
            permit = self.ready.acquire() => permit.ok()?,
        };
        permit.forget();
        self.state().pending.pop_front()
    }

    pub(super) fn leave(&self, key: &str) {
        self.state().members.remove(key);
    }

    pub(super) fn room(&self) -> Room {
        let state = self.state();
        Room {
            free: self.capacity.saturating_sub(state.members.len()),
            excluded: state.members.iter().cloned().collect(),
        }
    }

    pub(super) fn depth(&self, now: Instant) -> (usize, Duration) {
        let state = self.state();
        let oldest = state
            .pending
            .front()
            .map_or(Duration::ZERO, |job| job.age(now));
        (state.pending.len(), oldest)
    }

    pub(super) fn drain(&self) -> usize {
        let mut state = self.state();
        let drained = state.pending.len();
        state.pending.clear();
        state.members.clear();
        drop(state);
        self.ready.forget_permits(drained);
        drained
    }
}
