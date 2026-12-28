use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use hololive_shared::metrics::{Families, Metric};

const FALLBACK_TOTAL: Metric<'static> = Metric::counter(
    "hololive_bot_image_text_fallback_total",
    "Help and calendar image replies replaced with text, by command and reason (render_failed, send_failed, outcome_unknown without text).",
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
pub enum FallbackCommand {
    Help,
    Calendar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
pub enum FallbackReason {
    RenderFailed,
    SendFailed,
    OutcomeUnknown,
}

type FallbackCounts = BTreeMap<(FallbackCommand, FallbackReason), u64>;

#[derive(Debug, Default)]
pub struct FallbackMetrics {
    counts: Mutex<FallbackCounts>,
}

impl FallbackMetrics {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(&self, command: FallbackCommand, reason: FallbackReason) {
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        *counts.entry((command, reason)).or_insert(0) += 1;
    }

    pub fn count(&self, command: FallbackCommand, reason: FallbackReason) -> u64 {
        let counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        counts.get(&(command, reason)).copied().unwrap_or(0)
    }

    pub fn export(&self, families: &mut Families) {
        let counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        for ((command, reason), total) in &*counts {
            let labels = [
                ("command", command.into_str()),
                ("reason", reason.into_str()),
            ];
            families.add_count(FALLBACK_TOTAL, &labels, *total);
        }
    }
}
