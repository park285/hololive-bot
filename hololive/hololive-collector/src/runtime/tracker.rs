use std::sync::{Mutex, MutexGuard, PoisonError};

use hololive_collector_core::collecterr::CollectError;
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass, Status};
use serde::Serialize;

pub const MAX_HANDOFF_CANDIDATES: usize = 32;

pub type HandoffRow = (i64, Option<Status>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum HandoffState {
    None,
    Pending,
    Processing,
    Processed,
}

impl HandoffState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::Pending => "PENDING",
            Self::Processing => "PROCESSING",
            Self::Processed => "PROCESSED",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub collection_success: bool,
    pub handoff_completed: bool,
    pub candidates: Vec<i64>,
}

#[derive(Default)]
struct Inner {
    collection_success: bool,
    completed: bool,
    candidates: Vec<i64>,
}

#[derive(Default)]
pub struct Tracker(Mutex<Inner>);

impl Tracker {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn observe_success(&self) {
        self.inner().collection_success = true;
    }

    pub fn add_candidates(&self, ids: impl IntoIterator<Item = i64>) {
        let mut inner = self.inner();
        if inner.completed {
            return;
        }
        for id in ids {
            if id > 0 && !inner.candidates.contains(&id) {
                inner.candidates.push(id);
            }
        }
        let extra = inner
            .candidates
            .len()
            .saturating_sub(MAX_HANDOFF_CANDIDATES);
        inner.candidates.drain(..extra);
    }

    pub fn snapshot(&self) -> Snapshot {
        let inner = self.inner();
        Snapshot {
            collection_success: inner.collection_success,
            handoff_completed: inner.completed,
            candidates: inner.candidates.clone(),
        }
    }

    pub fn apply_handoff(
        &self,
        ids: &[i64],
        statuses: &[HandoffRow],
    ) -> Result<HandoffState, CollectError> {
        let mut inner = self.inner();
        if inner.completed {
            return Ok(HandoffState::Processed);
        }
        if statuses.len() != ids.len() {
            return Err(invariant("observation handoff status row count is invalid"));
        }
        if statuses
            .iter()
            .zip(ids)
            .any(|((id, _), expected)| id != expected)
        {
            return Err(invariant("observation handoff status order is invalid"));
        }
        if statuses
            .iter()
            .any(|(_, status)| *status == Some(Status::Processed))
        {
            inner.completed = true;
            inner.candidates.clear();
            return Ok(HandoffState::Processed);
        }
        let dropped: Vec<i64> = statuses
            .iter()
            .filter(|(_, status)| matches!(status, None | Some(Status::DeadLetter)))
            .map(|(id, _)| *id)
            .collect();
        inner.candidates.retain(|id| !dropped.contains(id));
        Ok(statuses
            .iter()
            .map(|(_, status)| state(*status))
            .max()
            .unwrap_or(HandoffState::None))
    }
}

const fn state(status: Option<Status>) -> HandoffState {
    match status {
        Some(Status::Pending) => HandoffState::Pending,
        Some(Status::Processing) => HandoffState::Processing,
        Some(Status::Processed) => HandoffState::Processed,
        Some(Status::DeadLetter) | None => HandoffState::None,
    }
}

fn invariant(message: &str) -> CollectError {
    CollectError::new(
        CollectionErrorCode::InternalInvariant,
        FailureClass::Internal,
        message,
    )
}
