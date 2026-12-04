mod store;
#[cfg(test)]
mod tests;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use hololive_shared::httpserver::Reply;
use http::StatusCode;
use http::header::{CONTENT_TYPE, HeaderValue};
use serde::Serialize;
use tokio::time::{Instant, timeout_at};

pub use self::store::{BoundedCount, PostgresQueue, bounded_count};
use super::{
    CandidateSource, HandoffRow, HandoffState, Scheduler, SchedulerSnapshot, SchedulerState,
    Snapshot, Tracker,
};
use crate::collecterr::CollectError;
use crate::youtubejs::{Helper, PROTOCOL_VERSION};

pub const RUNTIME_NAME: &str = "collector";
pub const PENDING_QUEUE_CAP: usize = 10_000;
const READY: &str = "ready";
const NOT_READY: &str = "not_ready";

pub trait SchedulerView: Send + Sync {
    fn snapshot(&self) -> SchedulerSnapshot;
}

impl<S: CandidateSource> SchedulerView for Scheduler<S> {
    fn snapshot(&self) -> SchedulerSnapshot {
        Self::snapshot(self)
    }
}

pub trait HelperHealth: Send + Sync {
    fn exited(&self) -> bool;

    fn healthy(&self) -> impl Future<Output = Result<(), CollectError>> + Send;
}

impl HelperHealth for Helper {
    fn exited(&self) -> bool {
        Self::exited(self)
    }

    async fn healthy(&self) -> Result<(), CollectError> {
        Self::healthy(self).await.map(drop)
    }
}

pub trait QueueStore: Send + Sync {
    fn handoff(
        &self,
        ids: &[i64],
    ) -> impl Future<Output = Result<Vec<HandoffRow>, CollectError>> + Send;

    fn pending(
        &self,
        cap: usize,
    ) -> impl Future<Output = Result<BoundedCount, CollectError>> + Send;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReadinessState {
    WaitingCollection,
    WaitingHandoff,
    Ready,
    Degraded,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Body {
    pub status: &'static str,
    pub runtime: &'static str,
    pub instance_id: String,
    pub state: ReadinessState,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub dependency: &'static str,
    pub helper: &'static str,
    pub helper_protocol_version: i16,
    #[serde(flatten)]
    pub collection: Collection,
    #[serde(flatten)]
    pub pending: Pending,
    #[serde(flatten)]
    pub queue: Queue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Collection {
    pub first_success: bool,
    pub handoff_status: HandoffState,
    pub handoff_processed: bool,
    pub handoff_candidates: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Pending {
    pub pending_queue: Option<usize>,
    pub pending_queue_capped: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Queue {
    pub due_jobs: usize,
    pub due_jobs_exact: bool,
    pub queue_depth: usize,
    pub queue_capacity: usize,
    pub queue_full: bool,
    pub discovery_truncated: bool,
}

impl Body {
    fn new(instance_id: &str) -> Self {
        Self {
            status: NOT_READY,
            runtime: RUNTIME_NAME,
            instance_id: instance_id.to_owned(),
            state: ReadinessState::Degraded,
            dependency: "",
            helper: "error",
            helper_protocol_version: 0,
            collection: Collection {
                first_success: false,
                handoff_status: HandoffState::None,
                handoff_processed: false,
                handoff_candidates: 0,
            },
            pending: Pending::default(),
            queue: Queue::default(),
        }
    }

    pub fn disabled(instance_id: &str, queue_capacity: usize) -> Self {
        let mut body = Self::new(instance_id);
        body.status = READY;
        body.state = ReadinessState::Ready;
        body.helper = "disabled";
        body.queue.due_jobs_exact = true;
        body.queue.queue_capacity = queue_capacity;
        body
    }

    fn not_ready(mut self, state: ReadinessState, dependency: &'static str) -> Self {
        self.status = NOT_READY;
        self.state = state;
        self.dependency = dependency;
        self.collection.handoff_processed =
            self.collection.handoff_status == HandoffState::Processed;
        self
    }

    pub fn http_status(&self) -> StatusCode {
        if self.state == ReadinessState::Ready && self.status == READY && self.dependency.is_empty()
        {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        }
    }

    pub fn reply(&self, content_type: &'static str) -> Reply {
        let mut reply = http::Response::new(Bytes::new());
        let Ok(encoded) = serde_json::to_vec(self) else {
            *reply.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
            return reply;
        };
        *reply.status_mut() = self.http_status();
        *reply.body_mut() = Bytes::from(encoded);
        reply
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
        reply
    }
}

pub const PROBE_CONTENT_TYPE: &str = "application/json";
pub const DISABLED_CONTENT_TYPE: &str = "application/json; charset=utf-8";

pub struct Probe<V, H, Q> {
    pub instance_id: String,
    pub helper_timeout: Duration,
    pub db_timeout: Duration,
    pub scheduler: Arc<V>,
    pub helper: Arc<H>,
    pub store: Q,
    pub tracker: Arc<Tracker>,
}

fn limit(deadline: Instant, budget: Duration) -> Instant {
    Instant::now()
        .checked_add(budget)
        .map_or(deadline, |limit| limit.min(deadline))
}

impl<V: SchedulerView, H: HelperHealth, Q: QueueStore> Probe<V, H, Q> {
    pub async fn evaluate(&self, deadline: Instant) -> Body {
        let mut body = Body::new(&self.instance_id);
        if !self.scheduler_running(&mut body) {
            return body.not_ready(ReadinessState::Degraded, "scheduler");
        }
        if !self.helper_healthy(&mut body, deadline).await {
            return body.not_ready(ReadinessState::Degraded, "youtubejs");
        }
        if !self.queue_counted(&mut body, deadline).await {
            return body.not_ready(ReadinessState::Degraded, "postgres_queue");
        }
        self.collection(body, deadline).await
    }

    fn scheduler_running(&self, body: &mut Body) -> bool {
        let snapshot = self.scheduler.snapshot();
        body.queue = Queue {
            due_jobs: snapshot.discovered,
            due_jobs_exact: false,
            queue_depth: snapshot.queue_depth,
            queue_capacity: snapshot.queue_capacity,
            queue_full: snapshot.queue_full,
            discovery_truncated: snapshot.discovery_truncated,
        };
        snapshot.state == SchedulerState::Running
    }

    async fn helper_healthy(&self, body: &mut Body, deadline: Instant) -> bool {
        if self.helper.exited() {
            return false;
        }
        body.helper_protocol_version = PROTOCOL_VERSION;
        let healthy = timeout_at(limit(deadline, self.helper_timeout), self.helper.healthy()).await;
        if matches!(healthy, Ok(Ok(()))) {
            body.helper = "ok";
            return true;
        }
        false
    }

    async fn queue_counted(&self, body: &mut Body, deadline: Instant) -> bool {
        let counted = timeout_at(
            limit(deadline, self.db_timeout),
            self.store.pending(PENDING_QUEUE_CAP),
        )
        .await;
        let Ok(Ok(count)) = counted else {
            return false;
        };
        body.pending = Pending {
            pending_queue: Some(count.value),
            pending_queue_capped: count.capped,
        };
        true
    }

    async fn collection(&self, mut body: Body, deadline: Instant) -> Body {
        let snapshot = self.tracker.snapshot();
        body.collection.first_success = snapshot.collection_success;
        body.collection.handoff_candidates = snapshot.candidates.len();
        if !snapshot.collection_success {
            return body.not_ready(ReadinessState::WaitingCollection, "first_success");
        }
        let Ok(state) = self.handoff(&snapshot, deadline).await else {
            body.pending = Pending::default();
            return body.not_ready(ReadinessState::Degraded, "postgres_queue");
        };
        body.collection.handoff_status = state;
        body.collection.handoff_candidates = self.tracker.snapshot().candidates.len();
        body.collection.handoff_processed = state == HandoffState::Processed;
        if state != HandoffState::Processed {
            return body.not_ready(ReadinessState::WaitingHandoff, "observation_handoff");
        }
        body.status = READY;
        body.state = ReadinessState::Ready;
        body
    }

    async fn handoff(
        &self,
        snapshot: &Snapshot,
        deadline: Instant,
    ) -> Result<HandoffState, CollectError> {
        if snapshot.handoff_completed {
            return Ok(HandoffState::Processed);
        }
        if snapshot.candidates.is_empty() {
            return Ok(HandoffState::None);
        }
        let rows = timeout_at(
            limit(deadline, self.db_timeout),
            self.store.handoff(&snapshot.candidates),
        )
        .await
        .map_err(|_| {
            CollectError::unclassified("load observation handoff status: deadline exceeded")
        })??;
        self.tracker.apply_handoff(&snapshot.candidates, &rows)
    }
}
