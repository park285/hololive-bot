use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use crate::exposition::{Families, Metric};

const SHARED_STATE_FAILURES: Metric<'static> = Metric::counter(
    "hololive_holodex_shared_state_failures_total",
    "Holodex shared cooldown and circuit state operations that failed and fell back to process-local state.",
);

const FALLBACK_PRIMARY: Metric<'static> = Metric::counter(
    "hololive_fallback_primary_total",
    "Total primary phase outcomes before fallback decisions.",
);

const FALLBACK_EXECUTION: Metric<'static> = Metric::counter(
    "hololive_fallback_execution_total",
    "Total fallback execution outcomes by service, operation, and trigger.",
);

const FALLBACK_SERVICE: &str = "holodex";
const FALLBACK_TRIGGER: &str = "on_empty_primary_with_error";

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

type Outcomes = Mutex<BTreeMap<(&'static str, &'static str), u64>>;

static FAILURES: LazyLock<Failures> = LazyLock::new(Mutex::default);
static PRIMARY: LazyLock<Outcomes> = LazyLock::new(Mutex::default);
static EXECUTION: LazyLock<Outcomes> = LazyLock::new(Mutex::default);

fn bump(outcomes: &Outcomes, operation: &'static str, outcome: &'static str) {
    *outcomes
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry((operation, outcome))
        .or_default() += 1;
}

pub(super) fn primary(operation: &'static str, outcome: &'static str) {
    bump(&PRIMARY, operation, outcome);
}

pub(super) fn fallback(operation: &'static str, outcome: &'static str) {
    bump(&EXECUTION, operation, outcome);
}

#[cfg(test)]
pub(super) fn outcomes(primary: bool, operation: &str, outcome: &str) -> u64 {
    let outcomes = if primary { &PRIMARY } else { &EXECUTION };
    outcomes
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|((op, out), _)| *op == operation && *out == outcome)
        .map_or(0, |(_, count)| *count)
}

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
    super::official::export_metrics(families);
    let failures = FAILURES.lock().unwrap_or_else(PoisonError::into_inner);
    for (operation, count) in failures.iter() {
        families.add_count(
            SHARED_STATE_FAILURES,
            &[("operation", operation.label())],
            *count,
        );
    }
    drop(failures);
    let primary = PRIMARY.lock().unwrap_or_else(PoisonError::into_inner);
    for ((operation, outcome), count) in primary.iter() {
        families.add_count(
            FALLBACK_PRIMARY,
            &[
                ("service", FALLBACK_SERVICE),
                ("operation", operation),
                ("outcome", outcome),
            ],
            *count,
        );
    }
    drop(primary);
    let execution = EXECUTION.lock().unwrap_or_else(PoisonError::into_inner);
    for ((operation, outcome), count) in execution.iter() {
        families.add_count(
            FALLBACK_EXECUTION,
            &[
                ("service", FALLBACK_SERVICE),
                ("operation", operation),
                ("trigger", FALLBACK_TRIGGER),
                ("outcome", outcome),
            ],
            *count,
        );
    }
}
