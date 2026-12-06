use std::time::Instant;

use hololive_shared::iris::{Outcome, SendError};
use tokio::time::error::Elapsed;
use workercontract::{AttemptGuard, AttemptOutcome, Counters};

use crate::youtube::engine::Instrumentation;

pub(super) struct ProviderAttempt<'a> {
    counters: &'a Counters,
    outcome: Option<AttemptOutcome>,
    _attempt: AttemptGuard<'a>,
}

impl<'a> ProviderAttempt<'a> {
    pub(super) fn begin(instrumentation: &'a Instrumentation) -> Self {
        Self {
            counters: &instrumentation.counters,
            outcome: None,
            _attempt: instrumentation.tracker.begin_attempt(Instant::now()),
        }
    }

    pub(super) fn finish(mut self, sent: &Result<Result<String, SendError>, Elapsed>) {
        self.outcome = Some(match sent {
            Ok(Ok(_)) => AttemptOutcome::Success,
            Ok(Err(error)) => provider_outcome(error),
            Err(_) => AttemptOutcome::Timeout,
        });
    }
}

impl Drop for ProviderAttempt<'_> {
    fn drop(&mut self) {
        let outcome = self.outcome.unwrap_or_else(|| {
            if std::thread::panicking() {
                AttemptOutcome::Panic
            } else {
                AttemptOutcome::Canceled
            }
        });
        self.counters.record_attempt(outcome);
    }
}

fn provider_outcome(error: &SendError) -> AttemptOutcome {
    match (error.outcome(), error) {
        (Outcome::OutcomeUnknown | Outcome::TransportAmbiguous, _) => {
            AttemptOutcome::OutcomeUnknown
        }
        (Outcome::Failed, SendError::Iris(cause)) if !classified_failure(cause) => {
            AttemptOutcome::OutcomeUnknown
        }
        (Outcome::Failed, _) => AttemptOutcome::Failed,
    }
}

const fn classified_failure(error: &iris_client::Error) -> bool {
    error.is_permanent()
        || error.is_auth_failed()
        || error.is_rate_limited()
        || error.is_transport()
        || error.is_not_sent()
}
