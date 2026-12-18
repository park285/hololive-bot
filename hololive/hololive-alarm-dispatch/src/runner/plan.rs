use std::time::Duration;

use hololive_alarm_core::ledger::{Disposition, Failure, Leased, Reissue};

use super::cause::Cause;

pub(super) const MAX_ATTEMPTS: i32 = 3;
pub(super) const RETRYABLE_MAX_ATTEMPTS: i32 = 6;
pub(super) const BACKOFF_STEP: Duration = Duration::from_secs(5);
pub(super) const MAX_RETRY_AFTER: Duration = Duration::from_mins(5);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Planned {
    pub(super) failure: Failure,
    pub(super) after: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Plan {
    pub(super) rows: Vec<Planned>,
    pub(super) clamped: u64,
}

impl Plan {
    pub(super) fn new(members: &[Leased], cause: &Cause) -> Self {
        let max_attempts = if cause.retryable_post_send() {
            RETRYABLE_MAX_ATTEMPTS
        } else {
            MAX_ATTEMPTS
        };
        let error = cause.stored();
        let hint = cause.retry_after();
        let mut clamped = 0;
        let rows = members
            .iter()
            .map(|member| {
                let next_attempt = member.delivery.claim.attempt + 1;
                let (after, was_clamped) = retry_after(next_attempt, hint);
                clamped += u64::from(was_clamped);
                let disposition = if next_attempt >= max_attempts {
                    Disposition::Dlq
                } else {
                    Disposition::Retry(after)
                };
                Planned {
                    failure: Failure {
                        id: member.delivery.claim.id,
                        next_attempt,
                        disposition,
                        error: error.clone(),
                        claim_keys: member.delivery.claim_keys.clone(),
                    },
                    after,
                }
            })
            .collect();
        Self { rows, clamped }
    }

    pub(super) fn routed(&self) -> Vec<Failure> {
        self.rows.iter().map(|row| row.failure.clone()).collect()
    }

    pub(super) fn requeued(&self) -> Vec<Failure> {
        self.rows
            .iter()
            .map(|row| Failure {
                disposition: Disposition::Retry(row.after),
                ..row.failure.clone()
            })
            .collect()
    }

    pub(super) fn reissues(&self) -> Vec<Reissue> {
        self.rows
            .iter()
            .map(|row| Reissue {
                id: row.failure.id,
                next_attempt: row.failure.next_attempt,
                after: row.after,
                error: row.failure.error.clone(),
            })
            .collect()
    }

    pub(super) fn terminal(&self) -> bool {
        self.rows
            .iter()
            .any(|row| row.failure.disposition == Disposition::Dlq)
    }

    pub(super) fn applied(failures: &[Failure], unapplied: &[i64]) -> Applied {
        failures
            .iter()
            .filter(|failure| !unapplied.contains(&failure.id))
            .fold(Applied::default(), |mut applied, failure| {
                match failure.disposition {
                    Disposition::Retry(_) => applied.retry += 1,
                    Disposition::Dlq => applied.dlq += 1,
                }
                applied
            })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Applied {
    pub(super) retry: u64,
    pub(super) dlq: u64,
}

pub(super) fn retry_after(attempt: i32, hint: Option<Duration>) -> (Duration, bool) {
    let backoff = BACKOFF_STEP * attempt.unsigned_abs();
    match hint {
        Some(hint) if hint > MAX_RETRY_AFTER && hint > backoff => (MAX_RETRY_AFTER, true),
        Some(hint) if hint > backoff => (hint, false),
        _ => (backoff, false),
    }
}
