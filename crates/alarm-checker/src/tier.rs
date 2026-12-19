use std::collections::HashMap;

use hololive_alarm_core::payload::Stream;
use hololive_shared::rfc3339::Timestamp;
use time::{Duration, OffsetDateTime};

use super::is_upcoming;
use super::policy::{Policy, Window};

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

fn upcoming_starts(
    streams: &[Stream],
    now: OffsetDateTime,
) -> impl Iterator<Item = OffsetDateTime> {
    streams
        .iter()
        .filter(|stream| is_upcoming(stream))
        .filter_map(|stream| stream.start_scheduled.map(Timestamp::get))
        .filter(move |start| *start > now)
}

pub fn scheduled_check(now: OffsetDateTime, streams: &[Stream], policy: &Policy) -> OffsetDateTime {
    let tiered = next_check_at(now, upcoming_starts(streams, now).min());
    next_alert_at(streams, now, policy).map_or(tiered, |alert| alert.min(tiered))
}

fn next_alert_at(
    streams: &[Stream],
    now: OffsetDateTime,
    policy: &Policy,
) -> Option<OffsetDateTime> {
    upcoming_starts(streams, now)
        .flat_map(|start| {
            policy
                .minutes()
                .iter()
                .map(move |&minute| start - Duration::minutes(i64::from(minute)))
        })
        .filter(|alert| *alert > now)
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

    pub fn update(&mut self, now: OffsetDateTime, channel: &str, next_check_at: OffsetDateTime) {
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
            "Channel schedule state updated"
        );
    }

    pub fn window(&self, channel: &str, now: OffsetDateTime, lookback: Duration) -> Window {
        let Some(state) = self.states.get(channel) else {
            return Window::resolve(None, now, lookback);
        };
        let scheduled = state.next_check_at - state.last_checked_at;
        Window {
            recent: now - lookback,
            ..Window::resolve(Some(state.last_checked_at), now, lookback + scheduled)
        }
    }
}
