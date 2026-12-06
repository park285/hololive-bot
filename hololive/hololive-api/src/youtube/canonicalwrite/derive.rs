use std::collections::BTreeMap;
use std::time::SystemTime;

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::youtube::contentid::logical_id;

use super::tracking::{AlarmState, SourcePost};
use crate::youtube::model::{CommunityPost, Notification, Tracking, Video};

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

fn source_post_id(kind: OutboxKind, post_id: &str) -> String {
    let post_id = post_id.trim();
    if post_id.is_empty() {
        return String::new();
    }
    match logical_id(kind, post_id) {
        Ok(canonical) if !canonical.trim().is_empty() => canonical,
        _ => post_id.to_owned(),
    }
}

type SourcePosts = BTreeMap<String, SourcePost>;

fn tracked_source_posts(tracking: &[Tracking], kind: OutboxKind) -> SourcePosts {
    let mut rows = SourcePosts::new();
    for row in tracking.iter().filter(|row| row.kind == kind) {
        let post_id = source_post_id(kind, &row.content_id);
        if post_id.is_empty() {
            continue;
        }
        rows.insert(
            post_id.clone(),
            SourcePost {
                kind,
                post_id,
                channel_id: row.channel_id.trim().to_owned(),
                actual_published_at: row.actual_published_at,
                detected_at: row.detected_at,
            },
        );
    }
    rows
}

struct Content<'a> {
    kind: OutboxKind,
    post_id: &'a str,
    channel_id: &'a str,
    published_at: Option<SystemTime>,
}

fn add_content(rows: &mut SourcePosts, content: &Content<'_>, detected_at: SystemTime) {
    let post_id = source_post_id(content.kind, content.post_id);
    if post_id.is_empty() {
        return;
    }
    let row = rows.entry(post_id.clone()).or_insert_with(|| SourcePost {
        kind: content.kind,
        post_id,
        channel_id: String::new(),
        actual_published_at: None,
        detected_at,
    });
    if row.actual_published_at.is_none() {
        row.actual_published_at = content.published_at;
    }
    if row.channel_id.is_empty() {
        content.channel_id.trim().clone_into(&mut row.channel_id);
    }
}

pub(super) fn short_source_posts(
    videos: &[Video],
    tracking: &[Tracking],
    detected_at: SystemTime,
) -> Vec<SourcePost> {
    let mut rows = tracked_source_posts(tracking, OutboxKind::NewShort);
    for video in videos.iter().filter(|video| video.is_short) {
        let content = Content {
            kind: OutboxKind::NewShort,
            post_id: &video.video_id,
            channel_id: &video.channel_id,
            published_at: video.published_at,
        };
        add_content(&mut rows, &content, detected_at);
    }
    rows.into_values().collect()
}

pub(super) fn community_source_posts(
    posts: &[CommunityPost],
    tracking: &[Tracking],
    detected_at: SystemTime,
) -> Vec<SourcePost> {
    let mut rows = tracked_source_posts(tracking, OutboxKind::CommunityPost);
    for post in posts {
        let content = Content {
            kind: OutboxKind::CommunityPost,
            post_id: &post.post_id,
            channel_id: &post.channel_id,
            published_at: post.published_at,
        };
        add_content(&mut rows, &content, detected_at);
    }
    rows.into_values().collect()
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
    states.sort_by(|a, b| (a.kind.label(), &a.post_id).cmp(&(b.kind.label(), &b.post_id)));
    states
}
