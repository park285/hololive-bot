use std::collections::BTreeSet;

use hololive_collector_core::collecterr::CollectError;
use hololive_model::contracts::sourceobservation::LIVE_SCHEDULE_OBSERVATION_MAX_AGE;
use hololive_shared::rfc3339::Timestamp;

use super::drift;
use crate::{ChannelResult, CommunityPost, ContentItem, LiveSessionItem};

const MAX_UNAVAILABLE_LIVE_SESSIONS: usize = 32;
const ACCESS_RESTRICTED: &str = "access_restricted";
const UPCOMING: &str = "UPCOMING";

pub(super) fn unavailable_sessions(
    channel_id: &str,
    live: bool,
    result: &ChannelResult,
) -> Result<(), CollectError> {
    let unavailable = &result.unavailable_live_sessions;
    if unavailable.is_empty() {
        return Ok(());
    }
    if !live || result.missing_tab || unavailable.len() > MAX_UNAVAILABLE_LIVE_SESSIONS {
        return Err(drift(
            "youtube.js unavailable live sessions are outside the collection scope",
        ));
    }
    let mut seen: BTreeSet<&str> = result
        .live_sessions
        .iter()
        .map(|session| session.video_id.as_str())
        .collect();
    for item in unavailable {
        if item.channel_id != channel_id
            || item.video_id.trim().is_empty()
            || item.reason != ACCESS_RESTRICTED
        {
            return Err(drift(
                "youtube.js unavailable live session identity or reason is invalid",
            ));
        }
        if !seen.insert(&item.video_id) {
            return Err(drift(
                "youtube.js unavailable live session overlaps another row",
            ));
        }
    }
    Ok(())
}

pub(super) fn live_identity(
    channel_id: &str,
    sessions: &[LiveSessionItem],
) -> Result<(), CollectError> {
    if sessions
        .iter()
        .any(|session| session.channel_id != channel_id)
    {
        return Err(drift(
            "youtube.js live response identity does not match request",
        ));
    }
    Ok(())
}

pub(super) fn live_schedules(
    sessions: &[LiveSessionItem],
    slot: Timestamp,
) -> Result<(), CollectError> {
    let oldest = slot.get() - LIVE_SCHEDULE_OBSERVATION_MAX_AGE;
    for session in sessions {
        let upcoming = session.status == UPCOMING;
        if upcoming && session.scheduled_at.is_none_or(Timestamp::is_zero) {
            return Err(drift(
                "youtube.js upcoming live response is missing scheduled time",
            ));
        }
        let outside = session
            .schedule_observed_at
            .is_some_and(|observed| !upcoming || observed >= slot || observed.get() < oldest);
        if outside {
            return Err(drift(
                "youtube.js reused schedule observation time is outside the reuse window",
            ));
        }
    }
    Ok(())
}

pub(super) fn community_rows(
    posts: Vec<Option<CommunityPost>>,
) -> Result<Vec<CommunityPost>, CollectError> {
    posts
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| drift("youtube.js community response contains a null row"))
}

pub(super) fn content_identity(
    channel_id: &str,
    items: &[ContentItem],
) -> Result<(), CollectError> {
    if items.iter().any(|item| item.channel_id != channel_id) {
        return Err(drift(
            "youtube.js content response identity does not match request",
        ));
    }
    Ok(())
}
