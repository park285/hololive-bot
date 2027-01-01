use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use hololive_shared::metrics::{Families, Metric, Observations};
use iris_client::webhook::{Metrics, SignatureVersionDiagnostics};

const WEBHOOK_DECODE_BUCKETS: [f64; 12] = [
    0.0005, 0.001, 0.002, 0.004, 0.008, 0.016, 0.032, 0.064, 0.128, 0.256, 0.512, 1.024,
];
const WEBHOOK_DURATION_BUCKETS: [f64; 11] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

const CLAIM_IDLE: Metric<'static> = Metric::counter(
    "bot_durable_claim_idle_total",
    "Durable queue claims that found no immediately processable row or returned an error.",
);
const OWNERSHIP_CANCELLATION: Metric<'static> = Metric::counter(
    "bot_durable_ownership_cancellation_total",
    "Durable commands canceled before lease expiry, partitioned by bounded ownership reason.",
);
const COMMAND_OUTCOME_UNKNOWN: Metric<'static> = Metric::counter(
    "bot_durable_command_outcome_unknown_total",
    "Durable command executions closed without a confirmed side-effect outcome.",
);
const IRIS_PROBE_FAILURES: Metric<'static> = Metric::counter(
    "bot_reply_outbox_iris_probe_failures_total",
    "Failed readiness probes before taking an Iris reply claim.",
);
const OUTBOX_DEAD: Metric<'static> = Metric::counter(
    "bot_reply_outbox_dead_total",
    "Committed dead reply outbox transitions by route and stage.",
);
const MANUAL_REVIEW_BACKLOG: Metric<'static> = Metric::gauge(
    "bot_reply_outbox_manual_review_backlog",
    "Reply outbox rows requiring manual review.",
);
const MANUAL_REVIEW_OLDEST_AGE: Metric<'static> = Metric::gauge(
    "bot_reply_outbox_manual_review_oldest_age_seconds",
    "Age in seconds of the oldest reply outbox row requiring manual review.",
);
const MANUAL_REVIEW_FAILURES: Metric<'static> = Metric::counter(
    "bot_reply_outbox_manual_review_observation_failures_total",
    "Failures while observing reply outbox manual-review backlog.",
);
const MANUAL_REVIEW_SUCCESS: Metric<'static> = Metric::gauge(
    "bot_reply_outbox_manual_review_snapshot_success",
    "Whether the latest reply outbox manual-review observation succeeded; counts keep the last successful values on failure.",
);
const MANUAL_REVIEW_LAST_SUCCESS: Metric<'static> = Metric::gauge(
    "bot_reply_outbox_manual_review_snapshot_last_success_timestamp_seconds",
    "Unix time of the last successful reply outbox manual-review observation.",
);

const WEBHOOK_REQUESTS: Metric<'static> = Metric::counter(
    "hololive_bot_webhook_requests_total",
    "Total inbound bot webhook requests.",
);
const WEBHOOK_UNAUTHORIZED: Metric<'static> = Metric::counter(
    "hololive_bot_webhook_unauthorized_total",
    "Total unauthorized bot webhook requests.",
);
const WEBHOOK_BAD_REQUEST: Metric<'static> = Metric::counter(
    "hololive_bot_webhook_bad_request_total",
    "Total malformed bot webhook requests.",
);
const WEBHOOK_DUPLICATES: Metric<'static> = Metric::counter(
    "hololive_bot_webhook_duplicates_total",
    "Total duplicate bot webhook requests.",
);
const WEBHOOK_ENQUEUE_FAILURES: Metric<'static> = Metric::counter(
    "hololive_bot_webhook_enqueue_failures_total",
    "Total bot webhook enqueue failures.",
);
const WEBHOOK_ACCEPTED: Metric<'static> = Metric::counter(
    "hololive_bot_webhook_accepted_total",
    "Total accepted bot webhook requests.",
);
const WEBHOOK_SIG_V3_VALIDATED: Metric<'static> = Metric::counter(
    "hololive_bot_webhook_signature_v3_validated_total",
    "Total webhook signature v3 requests whose HMAC comparison succeeded.",
);
const WEBHOOK_SIG_UNKNOWN_REJECTED: Metric<'static> = Metric::counter(
    "hololive_bot_webhook_signature_unknown_rejected_total",
    "Total webhook requests rejected for an unknown signature version.",
);
const WEBHOOK_SIG_MALFORMED_REJECTED: Metric<'static> = Metric::counter(
    "hololive_bot_webhook_signature_malformed_rejected_total",
    "Total webhook requests rejected for a malformed signature version.",
);
const WEBHOOK_DECODE_LATENCY: Metric<'static> = Metric::histogram(
    "hololive_bot_webhook_decode_latency_seconds",
    "Bot webhook body decode latency in seconds.",
);
const WEBHOOK_HANDLER_DURATION: Metric<'static> = Metric::histogram(
    "hololive_bot_webhook_handler_duration_seconds",
    "Bot webhook message handler duration in seconds.",
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
pub enum DurableQueue {
    Inbox,
    Outbox,
    ReplyHandoff,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnershipReason {
    Lost,
    Unconfirmed,
}

impl OwnershipReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lost => "ownership_lost",
            Self::Unconfirmed => "ownership_unconfirmed",
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct ManualReviewSnapshot {
    backlog: u64,
    oldest_age_seconds: f64,
    snapshot_success: f64,
    last_success_timestamp_seconds: f64,
}

#[derive(Debug, Default)]
pub struct DurableMetrics {
    claim_idle_inbox: AtomicU64,
    claim_idle_outbox: AtomicU64,
    claim_idle_handoff: AtomicU64,
    ownership_lost: AtomicU64,
    ownership_unconfirmed: AtomicU64,
    command_outcome_unknown: AtomicU64,
    iris_probe_failures: AtomicU64,
    iris_dispatch_dead: AtomicU64,
    iris_handoff_dead: AtomicU64,
    kakao_dispatch_dead: AtomicU64,
    manual_review_failures: AtomicU64,
    manual_review: Mutex<ManualReviewSnapshot>,
}

impl DurableMetrics {
    pub fn record_claim_idle(&self, queue: DurableQueue) {
        let counter = match queue {
            DurableQueue::Inbox => &self.claim_idle_inbox,
            DurableQueue::Outbox => &self.claim_idle_outbox,
            DurableQueue::ReplyHandoff => &self.claim_idle_handoff,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_ownership_cancellation(&self, reason: OwnershipReason) {
        let counter = match reason {
            OwnershipReason::Lost => &self.ownership_lost,
            OwnershipReason::Unconfirmed => &self.ownership_unconfirmed,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_command_outcome_unknown(&self, delta: u64) {
        self.command_outcome_unknown
            .fetch_add(delta, Ordering::Relaxed);
    }

    pub(super) fn record_iris_probe_failure(&self) {
        self.iris_probe_failures.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn record_dispatch_dead(&self, official: bool) {
        let counter = if official {
            &self.kakao_dispatch_dead
        } else {
            &self.iris_dispatch_dead
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn record_handoff_dead(&self) {
        self.iris_handoff_dead.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_manual_review_success(
        &self,
        backlog: u64,
        oldest_age: Duration,
        observed_unix_seconds: f64,
    ) {
        let mut guard = self
            .manual_review
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.backlog = backlog;
        guard.oldest_age_seconds = oldest_age.as_secs_f64();
        guard.snapshot_success = 1.0;
        guard.last_success_timestamp_seconds = observed_unix_seconds;
    }

    pub fn record_manual_review_failure(&self) {
        self.manual_review_failures.fetch_add(1, Ordering::Relaxed);
        self.manual_review
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .snapshot_success = 0.0;
    }

    pub fn export(&self, families: &mut Families) {
        for (queue, counter) in [
            (DurableQueue::Inbox, &self.claim_idle_inbox),
            (DurableQueue::Outbox, &self.claim_idle_outbox),
            (DurableQueue::ReplyHandoff, &self.claim_idle_handoff),
        ] {
            families.add_count(
                CLAIM_IDLE,
                &[("queue", queue.into_str())],
                counter.load(Ordering::Relaxed),
            );
        }
        for (reason, counter) in [
            (OwnershipReason::Lost, &self.ownership_lost),
            (OwnershipReason::Unconfirmed, &self.ownership_unconfirmed),
        ] {
            families.add_count(
                OWNERSHIP_CANCELLATION,
                &[("reason", reason.as_str())],
                counter.load(Ordering::Relaxed),
            );
        }
        families.add_count(
            COMMAND_OUTCOME_UNKNOWN,
            &[],
            self.command_outcome_unknown.load(Ordering::Relaxed),
        );
        families.add_count(
            IRIS_PROBE_FAILURES,
            &[],
            self.iris_probe_failures.load(Ordering::Relaxed),
        );
        for (route, stage, counter) in [
            ("iris", "dispatch", &self.iris_dispatch_dead),
            ("iris", "handoff", &self.iris_handoff_dead),
            ("kakao", "dispatch", &self.kakao_dispatch_dead),
        ] {
            families.add_count(
                OUTBOX_DEAD,
                &[("route", route), ("stage", stage)],
                counter.load(Ordering::Relaxed),
            );
        }
        families.add_count(
            MANUAL_REVIEW_FAILURES,
            &[],
            self.manual_review_failures.load(Ordering::Relaxed),
        );
        let snap = *self
            .manual_review
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        families.add_count(MANUAL_REVIEW_BACKLOG, &[], snap.backlog);
        families.add(MANUAL_REVIEW_OLDEST_AGE, &[], snap.oldest_age_seconds);
        families.add(MANUAL_REVIEW_SUCCESS, &[], snap.snapshot_success);
        families.add(
            MANUAL_REVIEW_LAST_SUCCESS,
            &[],
            snap.last_success_timestamp_seconds,
        );
    }
}

pub type SignatureSource = Arc<dyn Fn() -> SignatureVersionDiagnostics + Send + Sync>;

#[derive(Default)]
pub struct WebhookMetrics {
    observations: Arc<WebhookObservations>,
    signature_source: OnceLock<SignatureSource>,
}

struct WebhookObservations {
    requests: AtomicU64,
    unauthorized: AtomicU64,
    bad_requests: AtomicU64,
    duplicates: AtomicU64,
    enqueue_failures: AtomicU64,
    accepted: AtomicU64,
    decode_latency: Mutex<Observations>,
    handler_duration: Mutex<Observations>,
}

impl Default for WebhookObservations {
    fn default() -> Self {
        Self {
            requests: AtomicU64::default(),
            unauthorized: AtomicU64::default(),
            bad_requests: AtomicU64::default(),
            duplicates: AtomicU64::default(),
            enqueue_failures: AtomicU64::default(),
            accepted: AtomicU64::default(),
            decode_latency: Mutex::new(Observations::new(&WEBHOOK_DECODE_BUCKETS)),
            handler_duration: Mutex::new(Observations::new(&WEBHOOK_DURATION_BUCKETS)),
        }
    }
}

impl WebhookMetrics {
    pub(super) fn recorder(&self) -> WebhookMetricsHandle {
        WebhookMetricsHandle(Arc::new(Self {
            observations: Arc::clone(&self.observations),
            signature_source: OnceLock::new(),
        }))
    }

    pub fn bind_signature_source(&self, source: SignatureSource) {
        let _ = self.signature_source.set(source);
    }

    pub fn export(&self, families: &mut Families) {
        let observations = &self.observations;
        for (metric, counter) in [
            (WEBHOOK_REQUESTS, &observations.requests),
            (WEBHOOK_UNAUTHORIZED, &observations.unauthorized),
            (WEBHOOK_BAD_REQUEST, &observations.bad_requests),
            (WEBHOOK_DUPLICATES, &observations.duplicates),
            (WEBHOOK_ENQUEUE_FAILURES, &observations.enqueue_failures),
            (WEBHOOK_ACCEPTED, &observations.accepted),
        ] {
            families.add_count(metric, &[], counter.load(Ordering::Relaxed));
        }
        let diag = self
            .signature_source
            .get()
            .map_or_else(SignatureVersionDiagnostics::default, |source| source());
        families.add_count(WEBHOOK_SIG_V3_VALIDATED, &[], diag.v3_validated);
        families.add_count(WEBHOOK_SIG_UNKNOWN_REJECTED, &[], diag.unknown_rejected);
        families.add_count(WEBHOOK_SIG_MALFORMED_REJECTED, &[], diag.malformed_rejected);
        observations
            .decode_latency
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .export(families, WEBHOOK_DECODE_LATENCY, &[]);
        observations
            .handler_duration
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .export(families, WEBHOOK_HANDLER_DURATION, &[]);
    }
}

pub struct WebhookMetricsHandle(pub Arc<WebhookMetrics>);

impl Metrics for WebhookMetricsHandle {
    fn observe_request(&self) {
        self.0.observations.requests.fetch_add(1, Ordering::Relaxed);
    }

    fn observe_unauthorized(&self) {
        self.0
            .observations
            .unauthorized
            .fetch_add(1, Ordering::Relaxed);
    }

    fn observe_bad_request(&self) {
        self.0
            .observations
            .bad_requests
            .fetch_add(1, Ordering::Relaxed);
    }

    fn observe_duplicate(&self) {
        self.0
            .observations
            .duplicates
            .fetch_add(1, Ordering::Relaxed);
    }

    fn observe_enqueue_failure(&self) {
        self.0
            .observations
            .enqueue_failures
            .fetch_add(1, Ordering::Relaxed);
    }

    fn observe_accepted(&self) {
        self.0.observations.accepted.fetch_add(1, Ordering::Relaxed);
    }

    fn observe_decode_latency(&self, elapsed: Duration) {
        self.0
            .observations
            .decode_latency
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .observe(elapsed.as_secs_f64());
    }

    fn observe_handler_duration(&self, elapsed: Duration) {
        self.0
            .observations
            .handler_duration
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .observe(elapsed.as_secs_f64());
    }
}
