use std::collections::HashMap;

use hololive_shared::rfc3339::Timestamp;
use time::{Duration, OffsetDateTime};

use super::is_upcoming;
use crate::dispatch::payload::Stream;

#[cfg(test)]
mod tests;

const TIER1_WINDOW: Duration = Duration::minutes(45);
const TIER2_WINDOW: Duration = Duration::hours(3);
const TIER3_WINDOW: Duration = Duration::hours(12);
const TIER1_INTERVAL: Duration = Duration::minutes(1);
const TIER2_INTERVAL: Duration = Duration::minutes(3);
const TIER3_INTERVAL: Duration = Duration::minutes(10);
const TIER4_INTERVAL: Duration = Duration::minutes(15);
const NO_UPCOMING_INTERVAL: Duration = Duration::minutes(1);
const FULL_REFRESH_INTERVAL: Duration = Duration::minutes(5);
const DUE_CHECK_SLACK: Duration = Duration::seconds(15);

pub const LIVE_CATCHUP_WINDOW: Duration = Duration::minutes(6);
pub const LIVE_CATCHUP_SUPPRESS_WINDOW: Duration = Duration::minutes(15);

fn reached(now: OffsetDateTime, at: Option<OffsetDateTime>) -> bool {
    at.is_none_or(|at| now + DUE_CHECK_SLACK >= at)
}

pub fn next_check_at(now: OffsetDateTime, nearest: Option<OffsetDateTime>) -> OffsetDateTime {
    let Some(nearest) = nearest else {
        return now + NO_UPCOMING_INTERVAL;
    };
    let until = nearest - now;
    let interval = if until <= TIER1_WINDOW {
        TIER1_INTERVAL
    } else if until <= TIER2_WINDOW {
        TIER2_INTERVAL
    } else if until <= TIER3_WINDOW {
        TIER3_INTERVAL
    } else {
        TIER4_INTERVAL
    };
    now + interval
}

fn nearest_upcoming_start(streams: &[Stream], now: OffsetDateTime) -> Option<OffsetDateTime> {
    streams
        .iter()
        .filter(|stream| is_upcoming(stream))
        .filter_map(|stream| stream.start_scheduled.map(Timestamp::get))
        .filter(|start| *start > now)
        .min()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct State {
    next_check_at: OffsetDateTime,
    last_checked_at: OffsetDateTime,
}

#[derive(Debug, Default)]
pub struct Tiers {
    states: HashMap<String, State>,
    full_refresh_at: Option<OffsetDateTime>,
}

impl Tiers {
    pub fn due(&mut self, now: OffsetDateTime, channels: &[String]) -> Vec<String> {
        if reached(now, self.full_refresh_at) {
            self.full_refresh_at = Some(now + FULL_REFRESH_INTERVAL);
            return channels.to_vec();
        }
        let due: Vec<String> = channels
            .iter()
            .filter(|channel| {
                self.states
                    .get(channel.as_str())
                    .is_none_or(|state| reached(now, Some(state.next_check_at)))
            })
            .cloned()
            .collect();
        tracing::debug!(
            all_channels = channels.len(),
            due_channels = due.len(),
            "Tier gating applied"
        );
        due
    }

    pub fn update(&mut self, now: OffsetDateTime, channel: &str, streams: &[Stream]) {
        let nearest = nearest_upcoming_start(streams, now);
        let next_check_at = next_check_at(now, nearest);
        self.states.insert(
            channel.to_owned(),
            State {
                next_check_at,
                last_checked_at: now,
            },
        );
        tracing::debug!(
            channel_id = channel,
            next_at = %next_check_at,
            has_nearest = nearest.is_some(),
            streams = streams.len(),
            "Channel schedule state updated"
        );
    }

    pub fn last_checked_at(&self, channel: &str) -> Option<OffsetDateTime> {
        self.states.get(channel).map(|state| state.last_checked_at)
    }
}
