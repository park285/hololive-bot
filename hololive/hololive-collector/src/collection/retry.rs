use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, FailureDiagnostic, TerminalTransition,
};
use hololive_shared::rfc3339::Timestamp;

use crate::collecterr::CollectError;

const MAX_RETRY: Duration = Duration::from_hours(1);
const MICROSECOND_NANOS: i64 = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryBounds {
    minimum: Duration,
    maximum: Duration,
}

impl RetryBounds {
    pub fn new(minimum: Duration, maximum: Duration) -> Result<Self, CollectError> {
        if minimum.is_zero() || minimum > maximum || maximum > MAX_RETRY {
            return Err(CollectError::unclassified(
                "validate retry bounds: require 0 < min <= max <= 1h",
            ));
        }
        if !millisecond_aligned(minimum) || !millisecond_aligned(maximum) {
            return Err(CollectError::unclassified(
                "validate retry bounds: durations must be millisecond-aligned",
            ));
        }
        Ok(Self { minimum, maximum })
    }

    pub const fn minimum(self) -> Duration {
        self.minimum
    }

    pub const fn maximum(self) -> Duration {
        self.maximum
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetrySchedule {
    at: Timestamp,
    not_before: bool,
}

impl RetrySchedule {
    pub fn at(at: Timestamp) -> Result<Self, CollectError> {
        nonzero(at)?;
        Ok(Self {
            at: at.utc(),
            not_before: false,
        })
    }

    pub fn not_before(at: Timestamp) -> Result<Self, CollectError> {
        nonzero(at)?;
        let instant = at.get();
        let remainder = i64::from(instant.nanosecond()) % MICROSECOND_NANOS;
        let rounded = if remainder == 0 {
            Some(instant)
        } else {
            instant.checked_add(time::Duration::nanoseconds(MICROSECOND_NANOS - remainder))
        };
        rounded
            .and_then(Timestamp::new)
            .map(Timestamp::utc)
            .filter(|at| at.get().year() >= 1)
            .map(|at| Self {
                at,
                not_before: true,
            })
            .ok_or_else(|| {
                CollectError::unclassified(
                    "validate retry schedule: not-before requires a representable microsecond timestamp in years 1..9999",
                )
            })
    }

    pub const fn instant(self) -> Timestamp {
        self.at
    }

    pub const fn is_not_before(self) -> bool {
        self.not_before
    }
}

const fn millisecond_aligned(value: Duration) -> bool {
    value.subsec_nanos().is_multiple_of(1_000_000)
}

fn nonzero(at: Timestamp) -> Result<(), CollectError> {
    if at.is_zero() {
        return Err(CollectError::unclassified(
            "new retry schedule: timestamp is zero",
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeferCollectionInput {
    diagnostic: FailureDiagnostic,
    bounds: RetryBounds,
    schedule: RetrySchedule,
}

impl DeferCollectionInput {
    pub fn new(
        diagnostic: FailureDiagnostic,
        bounds: RetryBounds,
        schedule: RetrySchedule,
    ) -> Result<Self, CollectError> {
        diagnostic
            .validate_for(TerminalTransition::Defer)
            .map_err(|error| {
                CollectError::unclassified(format!("validate defer collection input: {error}"))
            })?;
        let cooldown = diagnostic.code() == CollectionErrorCode::Cooldown
            && diagnostic.class() == FailureClass::Cooldown;
        if schedule.is_not_before() && !cooldown {
            return Err(CollectError::unclassified(
                "validate defer collection input: not-before requires cooldown/COOLDOWN diagnostic",
            ));
        }
        Ok(Self {
            diagnostic,
            bounds,
            schedule,
        })
    }

    pub const fn diagnostic(&self) -> &FailureDiagnostic {
        &self.diagnostic
    }

    pub const fn bounds(&self) -> RetryBounds {
        self.bounds
    }

    pub const fn schedule(&self) -> RetrySchedule {
        self.schedule
    }
}
