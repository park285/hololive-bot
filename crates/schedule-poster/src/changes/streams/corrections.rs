use std::collections::HashSet;

use hololive_api_shared::scheduleposter::{
    OFFICIAL_POST_HEAD, Post, PublishedSchedule, Store, StreamCorrection, StreamPost,
};
use time::OffsetDateTime;

use super::super::VIDEO_LINK;
use crate::{
    changes::{ChangeError, ENTRY_HEAD},
    dates::jst_clock,
};

fn future(block: &str, now: &str) -> bool {
    let mut lines = block.lines();
    let Some(role) = lines.next().and_then(|line| line.strip_prefix(ENTRY_HEAD)) else {
        return false;
    };
    matches!(role, "a guest):" | "the host):")
        && lines
            .next()
            .and_then(|line| line.strip_prefix("Start: "))
            .and_then(|start| start.strip_suffix(" JST"))
            .is_some_and(|start| start.len() == now.len() && start > now)
        && lines.next().is_some_and(|line| line.starts_with("Title: "))
}

fn correction(
    prior: StreamPost,
    posts: &[Post],
    entries: &HashSet<String>,
    now: &str,
) -> Option<StreamCorrection> {
    let start = prior
        .body
        .match_indices(ENTRY_HEAD)
        .find(|(index, _)| prior.body[..*index].ends_with("\n\n"))?
        .0;
    let head = &prior.body[..start - 2];
    let tail = &prior.body[start..];
    if !tail.split("\n\n").any(|block| future(block, now)) {
        return None;
    }
    let replacement = if head.starts_with(OFFICIAL_POST_HEAD) && prior.id <= 1_i64 << 60 {
        posts
            .iter()
            .find(|p| p.id == prior.id)
            .map(|p| p.body.clone())
    } else {
        let synthetic =
            head.starts_with("Post by ") && head.ends_with(" about a stream this streamer joins.");
        if !synthetic && !VIDEO_LINK.is_match(head) {
            return None;
        }
        let mut next = head.to_owned();
        for block in tail.split("\n\n") {
            if !future(block, now) || entries.contains(block) {
                next.push_str("\n\n");
                next.push_str(block);
            }
        }
        (!synthetic || next.len() > head.len()).then_some(next)
    };
    if replacement.as_deref() == (!prior.withdrawn).then_some(prior.body.as_str()) {
        return None;
    }
    Some(StreamCorrection { prior, replacement })
}

pub(super) async fn reconcile(
    store: &Store,
    schedule: &PublishedSchedule,
    posts: &[Post],
    entries: &HashSet<String>,
    now: OffsetDateTime,
) -> Result<(), ChangeError> {
    let current = store
        .stream_posts(schedule, ENTRY_HEAD)
        .await
        .map_err(|e| ChangeError::failed("read derived stream posts", e))?;
    let clock = jst_clock(now);
    let changes: Vec<_> = current
        .into_iter()
        .filter_map(|prior| correction(prior, posts, entries, &clock))
        .collect();
    store
        .correct_stream_posts(schedule, &changes)
        .await
        .map_err(|e| ChangeError::failed("correct derived stream posts", e))
}
