use std::collections::BTreeSet;
use std::time::SystemTime;

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::privacylog::identifier_token;
use hololive_shared::rfc3339;
use time::OffsetDateTime;

use super::Claimed;
use crate::youtube::OutboxStatus;
use crate::youtube::store::{Delivery, TerminalResult, Tracking};
use hololive_shared::youtube::contentid::{self, Reason};

pub const DELIVERY_PATH: &str = "youtube_outbox_dispatcher";
const TELEMETRY_SOURCE: &str = "outbox_final_result";
const FINAL_RESULT: &str = "final_result";
const FAILURE_REASON_CHARS: usize = 100;
const LATENCY_EXCEEDED_MILLIS: i64 = 120_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    PerRoom,
    Grouped,
}

impl Mode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::PerRoom => "per_room",
            Self::Grouped => "grouped",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent<'a> {
    Success,
    Failure(&'a str),
}

const fn audited(kind: OutboxKind) -> bool {
    matches!(kind, OutboxKind::NewShort | OutboxKind::CommunityPost)
}

const fn reason_label(reason: Reason) -> &'static str {
    match reason {
        Reason::Empty => "empty",
        Reason::TooLong => "too_long",
        Reason::PrefixMismatch => "prefix_mismatch",
        Reason::InvalidPayload => "invalid_payload",
        Reason::Mismatch => "mismatch",
    }
}

pub fn post_id(kind: OutboxKind, content_id: &str, payload: &str) -> String {
    contentid::delivery_logical_id(kind, content_id, payload)
        .unwrap_or_else(|error| format!("invalid:{}:{}", kind.label(), reason_label(error.reason)))
}

pub fn dedupe_key(kind: OutboxKind, content_id: &str) -> Option<String> {
    let content_id = content_id.trim();
    (!content_id.is_empty()).then(|| format!("youtube-notification:{}:{content_id}", kind.label()))
}

fn dedupe_value(kind: OutboxKind, content_id: &str) -> String {
    dedupe_key(kind, content_id)
        .unwrap_or_else(|| format!("invalid:{}:{}", kind.label(), content_id.trim()))
}

fn stamp(at: SystemTime) -> String {
    rfc3339::format(OffsetDateTime::from(at))
}

fn now() -> String {
    stamp(SystemTime::now())
}

fn ordinal(row: &Delivery) -> i64 {
    (i64::from(row.attempt_count) + 1).max(1)
}

pub fn attempt_started(claimed: &Claimed, mode: Mode) {
    let started = now();
    for (row, outbox) in claimed.rows.iter().zip(&claimed.outboxes) {
        if !audited(outbox.kind) {
            continue;
        }
        tracing::info!(
            delivery_id = row.id,
            outbox_id = outbox.id,
            room_id = %identifier_token(&row.room_id),
            channel_id = %outbox.channel_id,
            post_id = %post_id(outbox.kind, &outbox.content_id, &outbox.payload),
            content_id = %outbox.content_id.trim(),
            alarm_type = %outbox.kind.alarm_kind().label(),
            attempt_started_at = %started,
            attempt_ordinal = ordinal(row),
            delivery_path = DELIVERY_PATH,
            delivery_mode = mode.label(),
            dedupe_key = %dedupe_value(outbox.kind, &outbox.content_id),
            "YouTube community/shorts delivery attempt started"
        );
    }
}

#[derive(Default)]
struct Summary<'a> {
    alarms: usize,
    channel_id: &'a str,
    kind: Option<OutboxKind>,
    rooms: BTreeSet<&'a str>,
}

fn summarize(claimed: &Claimed) -> Summary<'_> {
    let mut summary = Summary::default();
    for (row, outbox) in claimed.rows.iter().zip(&claimed.outboxes) {
        if !audited(outbox.kind) {
            continue;
        }
        summary.alarms += 1;
        if summary.channel_id.is_empty() {
            summary.channel_id = outbox.channel_id.trim();
        }
        summary.kind.get_or_insert(outbox.kind);
        let room = row.room_id.trim();
        if !room.is_empty() {
            summary.rooms.insert(room);
        }
    }
    summary
}

fn truncated(reason: &str) -> String {
    let reason = reason.trim();
    if reason.chars().count() <= FAILURE_REASON_CHARS {
        return reason.to_owned();
    }
    let mut cut: String = reason.chars().take(FAILURE_REASON_CHARS - 3).collect();
    cut.push_str("...");
    cut
}

pub fn result(claimed: &Claimed, mode: Mode, sent: Sent<'_>) {
    let summary = summarize(claimed);
    let Some(kind) = summary.kind else {
        return;
    };
    let rooms = summary.rooms.len();
    let (send_result, reason, success) = match sent {
        Sent::Success => ("success", String::new(), true),
        Sent::Failure(reason) => ("failure", truncated(reason), false),
    };
    let room_id = (rooms == 1)
        .then(|| summary.rooms.first().map(|room| identifier_token(room)))
        .flatten();
    let (alarms, ok_alarms, ok_rooms) = (
        summary.alarms,
        if success { summary.alarms } else { 0 },
        if success { rooms } else { 0 },
    );
    tracing::info!(
        channel_id = summary.channel_id,
        alarm_type = kind.alarm_kind().label(),
        sent_at = %now(),
        send_result,
        delivery_path = DELIVERY_PATH,
        delivery_mode = mode.label(),
        target_alarm_count = alarms,
        successful_alarm_count = ok_alarms,
        failed_alarm_count = alarms - ok_alarms,
        target_room_count = rooms,
        successful_room_count = ok_rooms,
        failed_room_count = rooms - ok_rooms,
        room_id = room_id.as_deref(),
        failure_reason = (!reason.is_empty()).then_some(reason.as_str()),
        "YouTube community/shorts delivery result"
    );
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    pub actual_published_at: Option<SystemTime>,
    pub alarm_sent_at: Option<SystemTime>,
    pub latency_millis: Option<i64>,
    pub latency_exceeded: Option<bool>,
}

fn latency(published: SystemTime, sent: SystemTime) -> i64 {
    let millis = |span: std::time::Duration| i64::try_from(span.as_millis()).unwrap_or(i64::MAX);
    match sent.duration_since(published) {
        Ok(ahead) => millis(ahead),
        Err(behind) => -millis(behind.duration()),
    }
}

pub fn timing(published: Option<SystemTime>, sent: Option<SystemTime>) -> Timing {
    let latency_millis = published
        .zip(sent)
        .map(|(published, sent)| latency(published, sent));
    Timing {
        actual_published_at: published,
        alarm_sent_at: sent,
        latency_millis,
        latency_exceeded: latency_millis.map(|millis| millis > LATENCY_EXCEEDED_MILLIS),
    }
}

pub fn final_timing(result: &TerminalResult) -> Timing {
    let Some(Tracking {
        actual_published_at,
        alarm_sent_at,
        alarm_latency_millis,
    }) = result.tracking
    else {
        return timing(None, result.sent_at);
    };
    let mut built = timing(actual_published_at, alarm_sent_at);
    if built.latency_millis.is_none() {
        built.latency_millis = alarm_latency_millis;
    }
    built
}

pub fn finalized(result: &TerminalResult, finalized_at: SystemTime, timing: Option<Timing>) {
    let sent = result.status == OutboxStatus::Sent;
    let event_at = if sent {
        result.sent_at.unwrap_or(finalized_at)
    } else {
        finalized_at
    };
    let timing = timing.unwrap_or_default();
    tracing::info!(
        outbox_id = result.outbox_id,
        channel_id = %result.channel_id,
        post_id = %post_id(result.kind, &result.content_id, &result.payload),
        content_id = %result.content_id,
        alarm_type = result.kind.alarm_kind().label(),
        sent_at = %stamp(event_at),
        send_result = if sent { "success" } else { "failure" },
        delivery_path = DELIVERY_PATH,
        delivery_mode = FINAL_RESULT,
        dedupe_key = %dedupe_value(result.kind, &result.content_id),
        telemetry_source = TELEMETRY_SOURCE,
        target_room_count = result.target_room_count,
        successful_room_count = result.successful_room_count,
        failed_room_count = result.failed_room_count,
        actual_published_at = timing.actual_published_at.map(stamp).as_deref(),
        alarm_sent_at = timing.alarm_sent_at.map(stamp).as_deref(),
        alarm_latency_millis = timing.latency_millis,
        alarm_latency_exceeded = timing.latency_exceeded,
        failure_reason = (!result.aggregated_fail_reason.is_empty()).then_some(result.aggregated_fail_reason.as_str()),
        "YouTube community/shorts delivery audit"
    );
}
