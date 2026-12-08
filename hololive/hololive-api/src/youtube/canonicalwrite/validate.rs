use std::collections::HashMap;
use std::time::SystemTime;

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::rfc3339::{self, Timestamp};
use hololive_shared::youtube::contentid::logical_id;
use hololive_shared::youtube::timestamp;

use super::error::{PayloadProblem, Subject, WriteError};
use crate::youtube::model::{CommunityPost, Notification, Payload, Video};

struct Claimed<'a> {
    kind: OutboxKind,
    content_id: &'a str,
    resource_id: &'a str,
    canonical_post_id: &'a str,
}

fn identity(claimed: &Claimed<'_>) -> Result<(), PayloadProblem> {
    let kind = claimed.kind;
    let want = logical_id(kind, claimed.content_id).map_err(PayloadProblem::ContentId)?;
    let resource = logical_id(kind, claimed.resource_id).map_err(PayloadProblem::ResourceId)?;
    let canonical =
        logical_id(kind, claimed.canonical_post_id).map_err(PayloadProblem::CanonicalPostId)?;
    if resource != want {
        return Err(PayloadProblem::ResourceMismatch {
            got: resource,
            want,
        });
    }
    if canonical != want {
        return Err(PayloadProblem::CanonicalMismatch {
            got: canonical,
            want,
        });
    }
    Ok(())
}

fn published_at(
    record: Option<SystemTime>,
    payload: Option<Timestamp>,
) -> Result<(), PayloadProblem> {
    let Some(record) = record else {
        return match payload {
            Some(_) => Err(PayloadProblem::PublishedAtUnexpected),
            None => Ok(()),
        };
    };
    let payload = payload.ok_or(PayloadProblem::PublishedAtMissing)?;
    let want = timestamp::format(record);
    let got = rfc3339::format(payload.get());
    if got != want {
        return Err(PayloadProblem::PublishedAtMismatch { got, want });
    }
    Ok(())
}

pub(super) fn shorts(videos: &[Video], notifications: &[Notification]) -> Result<(), WriteError> {
    if videos.is_empty() || notifications.is_empty() {
        return Ok(());
    }
    let mut by_id: HashMap<String, &Video> = HashMap::with_capacity(videos.len() * 2);
    for video in videos.iter().filter(|video| !video.video_id.is_empty()) {
        by_id.insert(video.video_id.clone(), video);
        let canonical = logical_id(OutboxKind::NewShort, &video.video_id).map_err(|error| {
            WriteError::Payload {
                subject: Subject::Video(video.video_id.clone()),
                problem: PayloadProblem::ResourceId(error),
            }
        })?;
        by_id.insert(canonical, video);
    }
    for notification in notifications {
        let Payload::NewShort(payload) = &notification.payload else {
            continue;
        };
        let Some(video) = by_id.get(&notification.content_id) else {
            continue;
        };
        let claimed = Claimed {
            kind: OutboxKind::NewShort,
            content_id: &notification.content_id,
            resource_id: &payload.fields.video_id,
            canonical_post_id: &payload.canonical_post_id,
        };
        identity(&claimed)
            .and_then(|()| published_at(video.published_at, payload.fields.published_at))
            .map_err(|problem| WriteError::Payload {
                subject: Subject::Video(video.video_id.clone()),
                problem,
            })?;
    }
    Ok(())
}

pub(super) fn community(
    posts: &[CommunityPost],
    notifications: &[Notification],
) -> Result<(), WriteError> {
    if posts.is_empty() || notifications.is_empty() {
        return Ok(());
    }
    let by_id: HashMap<&str, &CommunityPost> = posts
        .iter()
        .filter(|post| !post.post_id.is_empty())
        .map(|post| (post.post_id.as_str(), post))
        .collect();
    for notification in notifications {
        let Payload::CommunityPost(payload) = &notification.payload else {
            continue;
        };
        let Some(post) = by_id.get(notification.content_id.as_str()) else {
            continue;
        };
        let claimed = Claimed {
            kind: OutboxKind::CommunityPost,
            content_id: &notification.content_id,
            resource_id: &payload.post_id,
            canonical_post_id: &payload.canonical_post_id,
        };
        identity(&claimed)
            .and_then(|()| published_at(post.published_at, payload.published_at))
            .map_err(|problem| WriteError::Payload {
                subject: Subject::Post(post.post_id.clone()),
                problem,
            })?;
    }
    Ok(())
}
