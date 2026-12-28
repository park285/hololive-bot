use hololive_model::contracts::youtube::OutboxKind;
use hololive_model::youtube::contentid::logical_id;

use super::tracking::AlarmState;
use crate::model::{Notification, Tracking};

pub(super) fn canonicalize_shorts(notifications: &mut [Notification], tracking: &mut [Tracking]) {
    for notification in notifications
        .iter_mut()
        .filter(|notification| notification.kind() == OutboxKind::NewShort)
    {
        notification.content_id = canonical_short(&notification.content_id);
    }
    for row in tracking
        .iter_mut()
        .filter(|row| row.kind == OutboxKind::NewShort)
    {
        row.content_id = canonical_short(&row.content_id);
    }
}

fn canonical_short(content_id: &str) -> String {
    logical_id(OutboxKind::NewShort, content_id).unwrap_or_else(|_| content_id.trim().to_owned())
}

pub(super) const fn community_or_short(kind: OutboxKind) -> bool {
    matches!(kind, OutboxKind::CommunityPost | OutboxKind::NewShort)
}

pub(super) fn alarm_states(tracking: &[Tracking]) -> Vec<AlarmState> {
    let mut states: Vec<AlarmState> = tracking
        .iter()
        .filter(|row| community_or_short(row.kind))
        .filter_map(|row| {
            let post_id = logical_id(row.kind, &row.content_id).ok()?;
            Some(AlarmState {
                kind: row.kind,
                post_id,
                content_id: row.content_id.trim().to_owned(),
                channel_id: row.channel_id.trim().to_owned(),
                actual_published_at: row.actual_published_at,
                detected_at: row.detected_at,
                alarm_sent_at: row.alarm_sent_at,
            })
        })
        .collect();
    states.sort_by(|a, b| (a.kind.into_str(), &a.post_id).cmp(&(b.kind.into_str(), &b.post_id)));
    states
}
