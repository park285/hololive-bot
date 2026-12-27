use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use hololive_holodex::Limiter;
use hololive_http::httpserver::Reply;
use hololive_shared::metrics::{Families, Metric};
use hololive_valkey::{Error as ValkeyError, SlidingWindow, Valkey};
use http::{HeaderValue, StatusCode};

use super::reply;

const PREFIX: &str = "api:holo:ip";
const LIMIT: i64 = 60;
const WINDOW: Duration = Duration::from_mins(1);
const CHECK_FAILURES: Metric<'static> = Metric::counter(
    "hololive_admin_rate_limit_check_failures_total",
    "Number of admin holo API requests rejected with 503 because the rate limiter check failed.",
);

pub(super) struct Quota {
    limit: i64,
    remaining: i64,
}

impl Quota {
    pub(super) fn stamp(&self, reply: &mut Reply) {
        let headers = reply.headers_mut();
        headers.insert("x-ratelimit-limit", HeaderValue::from(self.limit));
        headers.insert("x-ratelimit-remaining", HeaderValue::from(self.remaining));
    }
}

#[derive(Clone)]
pub struct RateLimit {
    limiter: Arc<dyn Limiter>,
    failures: Arc<AtomicU64>,
}

impl RateLimit {
    pub fn sliding(valkey: &Valkey) -> Self {
        Self::new(Arc::new(SlidingWindow::recovering(valkey, PREFIX)))
    }

    pub(super) fn new(limiter: Arc<dyn Limiter>) -> Self {
        Self {
            limiter,
            failures: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn export(&self, families: &mut Families) {
        families.add_count(CHECK_FAILURES, &[], self.failures.load(Ordering::Relaxed));
    }

    pub(super) async fn admit(&self, ip: &str) -> Result<Quota, Reply> {
        if ip.is_empty() {
            return Err(too_many());
        }
        let decision = match self.limiter.allow(ip, LIMIT, WINDOW).await {
            Ok(decision) => decision,
            Err(error) => {
                let cause = error
                    .0
                    .downcast_ref::<ValkeyError>()
                    .map_or("coordination", ValkeyError::category);
                tracing::warn!(cause, "api_rate_limit_check_failed");
                self.failures.fetch_add(1, Ordering::Relaxed);
                let mut unavailable =
                    reply::error(StatusCode::SERVICE_UNAVAILABLE, "rate limit unavailable");
                unavailable
                    .headers_mut()
                    .insert("retry-after", HeaderValue::from_static("1"));
                return Err(unavailable);
            }
        };
        let quota = Quota {
            limit: decision.limit,
            remaining: (decision.limit - decision.current).max(0),
        };
        if decision.allowed {
            return Ok(quota);
        }
        let mut rejected = too_many();
        quota.stamp(&mut rejected);
        if !decision.retry_after.is_zero() {
            rejected.headers_mut().insert(
                "retry-after",
                HeaderValue::from(decision.retry_after.as_secs()),
            );
        }
        Err(rejected)
    }
}

fn too_many() -> Reply {
    reply::error(StatusCode::TOO_MANY_REQUESTS, "too many requests")
}
