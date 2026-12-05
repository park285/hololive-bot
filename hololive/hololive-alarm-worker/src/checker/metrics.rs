use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use hololive_shared::exposition::{Families, Metric};

use super::policy::Window;

#[cfg(test)]
mod tests;

const UPCOMING: Metric<'static> = Metric::counter(
    "hololive_alarm_youtube_upcoming_decisions_total",
    "Total YouTube upcoming alarm decisions by result, minute, selection, and evaluation window flags.",
);
const LIVE_CATCHUP: Metric<'static> = Metric::counter(
    "hololive_alarm_youtube_live_catchup_decisions_total",
    "Total YouTube live catchup alarm decisions by result.",
);
const PERSISTED: Metric<'static> = Metric::counter(
    "hololive_alarm_youtube_persisted_live_sessions_total",
    "Total YouTube persisted live session fallback observations by result and stream status.",
);
const GUARDRAIL: Metric<'static> = Metric::counter(
    "hololive_alarm_youtube_live_guardrail_total",
    "Total YouTube live dispatch guardrail observations by result.",
);

type UpcomingLabels = (&'static str, String, &'static str, bool, bool);

#[derive(Debug)]
struct State {
    upcoming: BTreeMap<UpcomingLabels, u64>,
    live_catchup: BTreeMap<&'static str, u64>,
    persisted: BTreeMap<(&'static str, String), u64>,
    guardrail: BTreeMap<&'static str, u64>,
}

#[derive(Debug)]
pub struct Metrics(Mutex<State>);

impl Default for Metrics {
    fn default() -> Self {
        Self(Mutex::new(State {
            upcoming: BTreeMap::new(),
            live_catchup: BTreeMap::new(),
            persisted: BTreeMap::new(),
            guardrail: BTreeMap::new(),
        }))
    }
}

fn count(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

pub fn minute_label(minute: i64) -> String {
    match minute {
        ..0 => "negative".to_owned(),
        0..=60 => minute.to_string(),
        61..=120 => "61_120".to_owned(),
        121..=360 => "121_360".to_owned(),
        _ => "360_plus".to_owned(),
    }
}

const fn flag(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

impl Metrics {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn upcoming(
        &self,
        result: &'static str,
        minute: Option<(i64, &'static str)>,
        window: &Window,
    ) {
        let (minute, selection) = minute.map_or_else(
            || ("none".to_owned(), "none"),
            |(minute, selection)| (minute_label(minute), selection),
        );
        *self
            .lock()
            .upcoming
            .entry((result, minute, selection, window.capped, window.initial))
            .or_default() += 1;
    }

    pub fn live_catchup(&self, result: &'static str) {
        *self.lock().live_catchup.entry(result).or_default() += 1;
    }

    pub fn persisted(&self, result: &'static str, status: &str, sessions: usize) {
        if sessions > 0 {
            *self
                .lock()
                .persisted
                .entry((result, status.to_owned()))
                .or_default() += count(sessions);
        }
    }

    pub fn guardrail(&self, result: &'static str) {
        *self.lock().guardrail.entry(result).or_default() += 1;
    }

    pub fn export(&self, families: &mut Families) {
        let state = self.lock();
        for ((result, minute, selection, capped, initial), value) in &state.upcoming {
            let labels = [
                ("result", *result),
                ("minute", minute.as_str()),
                ("selection", *selection),
                ("window_capped", flag(*capped)),
                ("initial_observation", flag(*initial)),
            ];
            families.add_count(UPCOMING, &labels, *value);
        }
        for (result, value) in &state.live_catchup {
            families.add_count(LIVE_CATCHUP, &[("result", result)], *value);
        }
        for ((result, status), value) in &state.persisted {
            families.add_count(PERSISTED, &[("result", result), ("status", status)], *value);
        }
        for (result, value) in &state.guardrail {
            families.add_count(GUARDRAIL, &[("result", result)], *value);
        }
    }
}
