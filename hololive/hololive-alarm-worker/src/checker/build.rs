use std::collections::HashMap;

use hololive_shared::mekparkhost;
use hololive_shared::privacylog::identifier_token;
use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;

use super::dedup::{Hashes, Marker, ScheduleChange, Subject};
use super::policy::{Window, minutes_until};
use super::scan::{Context, Shared, Work};
use super::tier::{LIVE_CATCHUP_SUPPRESS_WINDOW, LIVE_CATCHUP_WINDOW};
use super::{Error, channel_of, ensure_scheduled, is_upcoming, unique};
use crate::dispatch::payload::{Broadcast, Stream};
use crate::kv::Kv;
use crate::ledger::Notification;

#[cfg(test)]
mod tests;

pub fn notification(
    room: &str,
    stream: &Stream,
    minutes: i64,
    change: Option<&ScheduleChange>,
) -> Notification {
    Notification {
        room_id: room.to_owned(),
        users: Vec::new(),
        broadcast: Broadcast {
            channel: stream.channel.clone(),
            stream: Some(stream.clone()),
            minutes_until: minutes,
            schedule_change_message: change
                .map_or_else(String::new, |change| change.message.to_owned()),
            schedule_change_previous_start: change
                .map_or_else(String::new, ScheduleChange::previous_text),
        },
    }
}

pub const fn selection_label(selected: i64, current: i64, crossed: bool) -> &'static str {
    if !crossed {
        "schedule_change_only"
    } else if selected > current {
        "recovered_crossing"
    } else if selected == current {
        "current_bucket"
    } else {
        "lower_than_current"
    }
}

fn subject(stream: &Stream) -> Subject<'_> {
    Subject {
        channel_id: channel_of(stream),
        stream_id: &stream.id,
        title: &stream.title,
    }
}

fn live_start(stream: &Stream) -> Option<OffsetDateTime> {
    [stream.start_actual, stream.start_scheduled]
        .into_iter()
        .flatten()
        .find(|start| !start.is_zero())
        .map(Timestamp::get)
}

fn observed_recently(observed: Option<OffsetDateTime>, now: OffsetDateTime) -> bool {
    observed.is_some_and(|at| at <= now && now - at <= LIVE_CATCHUP_WINDOW)
}

#[derive(Clone, Copy)]
struct Target<'a> {
    channel: &'a str,
    stream: &'a Stream,
    rooms: &'a [String],
    window: &'a Window,
}

struct Catchup {
    start: OffsetDateTime,
    notifications: Vec<Notification>,
    suppressed: usize,
}

struct Selection {
    minutes: i64,
    current: i64,
    previous: i64,
    label: &'static str,
    changes: Option<HashMap<String, ScheduleChange>>,
}

impl<K: Kv + Hashes> Shared<K> {
    pub async fn build(&self, work: &Work, context: &Context) -> Result<Vec<Notification>, Error> {
        let mut notifications = Vec::new();
        for stream in &work.streams {
            let rooms = if mekparkhost::supports_hosts(&work.channel) {
                self.subscribers
                    .event_rooms(&work.channel, &stream.title)
                    .await?
            } else {
                work.rooms.clone()
            };
            let target = Target {
                channel: &work.channel,
                stream,
                rooms: &rooms,
                window: &work.window,
            };
            notifications.extend(self.upcoming(context, target).await?);
            notifications.extend(self.live_catchup(context, target).await?);
        }
        Ok(notifications)
    }

    async fn upcoming(
        &self,
        context: &Context,
        target: Target<'_>,
    ) -> Result<Vec<Notification>, Error> {
        let Target {
            stream,
            rooms,
            window,
            ..
        } = target;
        let Some(start) = stream
            .start_scheduled
            .map(Timestamp::get)
            .filter(|start| is_upcoming(stream) && *start > window.end)
        else {
            return Ok(Vec::new());
        };
        let Some(selection) = self.select(context, target, start).await? else {
            self.metrics.upcoming("no_target", None, window);
            return Ok(Vec::new());
        };
        let notifications = fan_out(rooms, &ensure_scheduled(stream, start), &selection);
        self.metrics.upcoming(
            "selected",
            Some((selection.minutes, selection.label)),
            window,
        );
        tracing::info!(
            stream_id = %stream.id,
            channel_id = channel_of(stream),
            minutes_until = selection.minutes,
            current_minutes_until = selection.current,
            previous_minutes_until = selection.previous,
            window_capped = window.capped,
            initial_observation = window.initial,
            window_start = %window.start,
            window_end = %window.end,
            start_scheduled = %start,
            selection = selection.label,
            rooms = notifications.len(),
            "YouTube upcoming alarm selected"
        );
        Ok(notifications)
    }

    async fn select(
        &self,
        context: &Context,
        target: Target<'_>,
        start: OffsetDateTime,
    ) -> Result<Option<Selection>, Error> {
        let Target {
            stream,
            rooms,
            window,
            ..
        } = target;
        let current = minutes_until(start, window.end);
        let previous = minutes_until(start, window.start);
        if let Some(minutes) = context.policy.highest_crossed(start, window) {
            return Ok(Some(Selection {
                minutes,
                current,
                previous,
                label: selection_label(minutes, current, true),
                changes: None,
            }));
        }
        let rooms = unique(rooms.iter().cloned());
        let changes = self
            .dedup
            .detect_changes(&rooms, subject(stream), start)
            .await?;
        Ok((!changes.is_empty()).then(|| Selection {
            minutes: current,
            current,
            previous,
            label: selection_label(current, current, false),
            changes: Some(changes),
        }))
    }

    async fn live_catchup(
        &self,
        context: &Context,
        target: Target<'_>,
    ) -> Result<Vec<Notification>, Error> {
        let stream = target.stream;
        if !stream.is_live() {
            return Ok(Vec::new());
        }
        let Some(start) = self.catchup_start(context, stream) else {
            return Ok(Vec::new());
        };
        let resolved = ensure_scheduled(stream, start);
        let settled = context.settled.get(&stream.id);
        let (candidates, settled_rooms): (Vec<String>, Vec<String>) = target
            .rooms
            .iter()
            .cloned()
            .partition(|room| !settled.is_some_and(|settled| settled.contains(room)));
        let scope = Target {
            stream: &resolved,
            rooms: &candidates,
            ..target
        };
        let (notifications, suppressed) = self.unsuppressed(context, scope).await;
        let catchup = Catchup {
            start,
            notifications,
            suppressed: suppressed + settled_rooms.len(),
        };
        Ok(self.finalize(stream, context.now, catchup))
    }

    fn catchup_start(&self, context: &Context, stream: &Stream) -> Option<OffsetDateTime> {
        let Some(start) = live_start(stream) else {
            self.metrics.live_catchup("missing_start");
            return None;
        };
        if start > context.now {
            self.metrics.live_catchup("future_start");
            return None;
        }
        let recent = observed_recently(context.observed.get(&stream.id).copied(), context.now);
        if context.now - start > LIVE_CATCHUP_WINDOW && !recent {
            self.metrics.live_catchup("outside_window");
            return None;
        }
        Some(start)
    }

    async fn unsuppressed(
        &self,
        context: &Context,
        target: Target<'_>,
    ) -> (Vec<Notification>, usize) {
        let Target {
            channel,
            stream,
            rooms,
            ..
        } = target;
        let Some(start) = stream
            .start_scheduled
            .map(Timestamp::get)
            .filter(|_| !rooms.is_empty())
        else {
            return (Vec::new(), 0);
        };
        let scope = Subject {
            channel_id: channel,
            stream_id: &stream.id,
            title: &stream.title,
        };
        let markers = self
            .dedup
            .upcoming_markers(
                rooms,
                (scope, start),
                (LIVE_CATCHUP_SUPPRESS_WINDOW, context.now),
            )
            .await;
        let minutes = context.policy.primary();
        let mut notifications = Vec::new();
        let mut suppressed = 0;
        for (index, room) in rooms.iter().enumerate() {
            match markers.as_ref().map(|markers| &markers[index]) {
                Err(error) => warn_marker(room, channel, error),
                Ok(Marker::Undecodable(error)) => warn_marker(room, channel, error),
                Ok(Marker::Recent) => suppressed += 1,
                Ok(Marker::Absent | Marker::Stale) => {
                    notifications.push(notification(room, stream, minutes, None));
                }
            }
        }
        (notifications, suppressed)
    }

    fn finalize(
        &self,
        stream: &Stream,
        now: OffsetDateTime,
        catchup: Catchup,
    ) -> Vec<Notification> {
        let Catchup {
            start,
            notifications,
            suppressed,
        } = catchup;
        if suppressed > 0 {
            self.metrics.live_catchup("suppressed_recent_upcoming");
        }
        if notifications.is_empty() {
            if suppressed > 0 {
                tracing::debug!(event = "alarm.youtube.live_catchup.suppressed", stream_id = %stream.id, channel_id = channel_of(stream), start_at = %start, suppressed_rooms = suppressed, "youtube live catchup alarm suppressed");
            }
            return notifications;
        }
        self.metrics.live_catchup("selected");
        tracing::debug!(
            event = "alarm.youtube.live_catchup.selected",
            stream_id = %stream.id,
            channel_id = channel_of(stream),
            start_at = %start,
            elapsed_seconds = (now - start).whole_seconds(),
            minutes_until = notifications[0].broadcast.minutes_until,
            rooms = notifications.len(),
            suppressed_rooms = suppressed,
            "youtube live catchup alarm selected"
        );
        notifications
    }
}

fn fan_out(rooms: &[String], stream: &Stream, selection: &Selection) -> Vec<Notification> {
    rooms
        .iter()
        .filter(|room| !room.is_empty())
        .filter_map(|room| match &selection.changes {
            None => Some(notification(room, stream, selection.minutes, None)),
            Some(changes) => changes
                .get(room)
                .map(|change| notification(room, stream, selection.minutes, Some(change))),
        })
        .collect()
}

fn warn_marker(room: &str, channel: &str, error: &dyn std::error::Error) {
    tracing::warn!(room = %identifier_token(room), channel_id = channel, %error, "live catchup dedup check failed, skipping room");
}
