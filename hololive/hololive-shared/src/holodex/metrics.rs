use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use crate::exposition::{Families, Metric};

const SHARED_STATE_FAILURES: Metric<'static> = Metric::counter(
    "hololive_holodex_shared_state_failures_total",
    "Holodex shared cooldown and circuit state operations that failed and fell back to process-local state.",
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Operation {
    CooldownRead,
    CooldownWrite,
    CircuitRead,
    CircuitWrite,
}

impl Operation {
    const fn label(self) -> &'static str {
        match self {
            Self::CooldownRead => "cooldown_read",
            Self::CooldownWrite => "cooldown_write",
            Self::CircuitRead => "circuit_read",
            Self::CircuitWrite => "circuit_write",
        }
    }
}

type Failures = Mutex<BTreeMap<Operation, u64>>;

static FAILURES: LazyLock<Failures> = LazyLock::new(Mutex::default);

pub(super) fn record(operation: Operation, error: &dyn std::fmt::Display) {
    *FAILURES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(operation)
        .or_default() += 1;
    tracing::warn!(
        operation = operation.label(),
        %error,
        "Holodex shared state unavailable; using process-local state"
    );
}

#[cfg(test)]
pub(super) fn count(operation: Operation) -> u64 {
    FAILURES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&operation)
        .copied()
        .unwrap_or_default()
}

pub fn export(families: &mut Families) {
    let failures = FAILURES.lock().unwrap_or_else(PoisonError::into_inner);
    for (operation, count) in failures.iter() {
        families.add_count(
            SHARED_STATE_FAILURES,
            &[("operation", operation.label())],
            *count,
        );
    }
}
