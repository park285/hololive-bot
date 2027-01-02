use std::collections::{HashMap, HashSet};

use hololive_api_shared::scheduleposter::{
    AnchorSyncFields, Change, ChangeKind, MAX_CHANGE_TEXT_CHARS, MAX_POST_CHARS, Post, PostStatus,
    PublishedSchedule, Store, StreamAnchorSync, StreamCorrection, StreamPost, apply_changes,
};
use hololive_render_schedule::same_text;
use time::OffsetDateTime;

use super::super::collect::clean_post_text;
use super::super::items::fold_item_text;
use super::super::{VIDEO_LINK, linked_videos};
use super::cluster::{
    ParsedEntry, StreamCluster, entry_body_lines, official_video_id, parse_entry, semantic_entry_eq,
};
use super::{StreamCast, is_official_anchor_id, official_post};
use crate::changes::{ChangeError, ENTRY_HEAD};
use crate::check::has_japanese;
use crate::collab::{cap_korean_cast, normalize_inline, same_cast_name};
use crate::dates::jst_clock;
use crate::text::{clip_chars, rune_count};

fn split_entry_tail(body: &str) -> Option<(&str, &str)> {
    let start = body
        .match_indices(ENTRY_HEAD)
        .find(|(index, _)| body[..*index].ends_with("\n\n"))?
        .0;
    Some((&body[..start - 2], &body[start..]))
}

fn future(block: &str, now: &str) -> bool {
    parse_entry(block).is_some_and(|parsed| parsed.start.len() == now.len() && parsed.start > now)
}

#[derive(Clone, Copy)]
enum BlockChoice<'a> {
    Retained(&'a str),
    Replaced(&'a str),
}

fn is_official_anchor(prior: &StreamPost, head: &str) -> bool {
    is_official_anchor_id(prior.id, head)
}

fn anchor_change(schedule: &PublishedSchedule, post_id: i64) -> Option<&Change> {
    schedule.changes.iter().find(|c| {
        c.post_id == post_id
            && matches!(
                c.kind,
                ChangeKind::Added
                    | ChangeKind::ContentChanged
                    | ChangeKind::Confirmed
                    | ChangeKind::TimeChanged
                    | ChangeKind::Moved
                    | ChangeKind::Tentative
            )
            && !c.title_ko.is_empty()
    })
}

fn anchor_rank(anchor: &StreamPost, schedule: &PublishedSchedule) -> u8 {
    match anchor.status {
        PostStatus::Revoked => 0,
        PostStatus::Matched => match anchor_change(schedule, anchor.id) {
            Some(change) if change.edited_at.is_some() => 1,
            Some(_) => 2,
            None => 3,
        },
        PostStatus::Relevant => 4,
        PostStatus::Unjudged => 5,
        PostStatus::NotRelevant | PostStatus::JudgeFailed | PostStatus::MatchFailed => 6,
    }
}

fn merged_anchor_with(
    schedule: &PublishedSchedule,
    anchor: &Change,
    mut cluster_with: Vec<String>,
) -> Vec<String> {
    if anchor.kind == ChangeKind::Added && anchor.slot == 0 && anchor.target_post_id == 0 {
        cap_korean_cast(&mut cluster_with);
        return cluster_with;
    }
    let anchor_order = (anchor.posted_at, anchor.post_id, anchor.item);
    let prior: Vec<Change> = schedule
        .changes
        .iter()
        .filter(|c| (c.posted_at, c.post_id, c.item) < anchor_order)
        .cloned()
        .collect();
    let slots = apply_changes(&schedule.rows, &prior);
    if let Some(slot) = slots.iter().find(|slot| anchor.targets(slot)) {
        for existing in &slot.row.with_ko {
            if !cluster_with
                .iter()
                .any(|name| same_cast_name(name, existing))
            {
                cluster_with.push(existing.clone());
            }
        }
    }
    cap_korean_cast(&mut cluster_with);
    cluster_with
}

struct AnchorPlan<'a> {
    schedule: &'a PublishedSchedule,
    target_channel: &'a str,
    cast: &'a StreamCast<'a>,
    now_clock: &'a str,
    corrections: Vec<StreamCorrection>,
    syncs: Vec<StreamAnchorSync>,
}

impl AnchorPlan<'_> {
    fn sync_existing_anchor(
        &mut self,
        prior: &StreamPost,
        head: &str,
        prior_entry: &ParsedEntry<'_>,
        cluster: &StreamCluster<'_>,
    ) {
        if prior.status == PostStatus::Revoked {
            return;
        }
        let video_id = official_video_id(&prior.body);
        let anchor_stream = video_id.and_then(|id| cluster.stream_by_video(id));
        let title = anchor_stream.map_or(prior_entry.title, |stream| stream.title.as_str());
        let sibling_holds_start = cluster
            .streams
            .iter()
            .any(|stream| jst_clock(stream.starts_at) == prior_entry.start);
        let starts_at = if sibling_holds_start && let Some(prior_at) = prior_entry.starts_at {
            prior_at
        } else {
            anchor_stream
                .map(|stream| stream.starts_at)
                .or(prior_entry.starts_at)
                .unwrap_or(cluster.starts_at)
        };
        let new_entry = self
            .cast
            .cluster_entry(cluster, starts_at, title, self.target_channel);
        let new_body = clean_post_text(&format!("{head}\n\n{new_entry}"), MAX_POST_CHARS);
        if prior.withdrawn || prior.status == PostStatus::NotRelevant {
            if !cluster.target_hosts {
                self.corrections.push(StreamCorrection {
                    prior: prior.clone(),
                    replacement: Some(new_body),
                });
            }
            return;
        }
        let Some(parsed_new) = parse_entry(&new_entry) else {
            return;
        };
        if semantic_entry_eq(prior_entry, &parsed_new, self.target_channel, self.cast) {
            return;
        }
        let same_title = normalize_inline(prior_entry.title) == normalize_inline(parsed_new.title);
        let same_start = prior_entry.start == parsed_new.start;
        let same_cast =
            self.cast
                .cast_key_set(&prior_entry.with, prior_entry.channel, self.target_channel)
                == self.cast.cast_key_set(
                    &parsed_new.with,
                    parsed_new.channel,
                    self.target_channel,
                );
        let has_japanese_external = cluster
            .external_guests
            .iter()
            .any(|name| has_japanese(name));
        let applied = anchor_change(self.schedule, prior.id);
        if prior.status == PostStatus::Matched
            && prior.matched_current
            && same_title
            && same_start
            && (!has_japanese_external || same_cast)
            && (applied.is_some() || same_cast)
        {
            let fields = applied.map(|change| {
                self.build_anchor_sync_fields(
                    change,
                    prior_entry.channel,
                    cluster,
                    &new_entry,
                    has_japanese_external,
                )
            });
            self.syncs.push(StreamAnchorSync {
                prior: prior.clone(),
                body: new_body,
                fields,
            });
            return;
        }
        if new_body != prior.body {
            self.corrections.push(StreamCorrection {
                prior: prior.clone(),
                replacement: Some(new_body),
            });
        }
    }

    fn build_anchor_sync_fields(
        &self,
        change: &Change,
        prior_channel: Option<&str>,
        cluster: &StreamCluster<'_>,
        new_entry: &str,
        has_japanese_external: bool,
    ) -> AnchorSyncFields {
        let prior_host_id = prior_channel
            .map(|name| self.cast.resolve(name))
            .filter(|id| !id.is_empty());
        let prior_auto_place = self.cast.korean_place(prior_host_id, self.target_channel);
        let with_ko = if has_japanese_external {
            change.with_ko.clone()
        } else {
            let cluster_with = self.cast.korean_with(
                &cluster.participant_channels,
                &cluster.external_guests,
                cluster.single_host(),
                self.target_channel,
            );
            merged_anchor_with(self.schedule, change, cluster_with)
        };
        let new_host_place = self
            .cast
            .korean_place(cluster.single_host(), self.target_channel);
        let place_ko = if cluster.multi_pov {
            String::new()
        } else if !change.place_ko.is_empty()
            && (new_host_place.is_empty()
                || prior_auto_place.is_empty()
                || !same_text(&change.place_ko, &prior_auto_place))
        {
            change.place_ko.clone()
        } else {
            new_host_place
        };
        let source_text = clip_chars(
            &fold_item_text(&entry_body_lines(new_entry)),
            MAX_CHANGE_TEXT_CHARS,
        );
        AnchorSyncFields {
            item: change.item,
            source_text,
            with_ko,
            place_ko,
        }
    }

    fn check_other_post<'a>(
        &mut self,
        prior: StreamPost,
        entries_by_video: &'a HashMap<String, String>,
        parsed_entries: &[(&'a str, &str, ParsedEntry<'_>)],
    ) {
        if prior.status == PostStatus::Revoked {
            return;
        }
        let Some((head, tail)) = split_entry_tail(&prior.body) else {
            return;
        };
        if !tail
            .split("\n\n")
            .any(|block| future(block, self.now_clock))
        {
            return;
        }
        let synthetic =
            head.starts_with("Post by ") && head.ends_with(" about a stream this streamer joins.");
        if !synthetic && !VIDEO_LINK.is_match(head) {
            return;
        }
        let linked = linked_videos(&[head]);
        let blocks: Vec<&str> = tail.split("\n\n").collect();
        let mut resolved: Vec<Option<BlockChoice<'_>>> = vec![None; blocks.len()];
        let mut used_videos: HashSet<&'a str> = HashSet::new();
        for (idx, &block) in blocks.iter().enumerate() {
            if !future(block, self.now_clock) {
                resolved[idx] = Some(BlockChoice::Retained(block));
                continue;
            }
            let Some(parsed) = parse_entry(block) else {
                continue;
            };
            if let Some(video_id) = find_exact_video(
                &linked,
                &parsed,
                parsed_entries,
                &used_videos,
                self.target_channel,
                self.cast,
            ) {
                used_videos.insert(video_id);
                resolved[idx] = Some(BlockChoice::Retained(block));
            }
        }
        for (idx, &block) in blocks.iter().enumerate() {
            if resolved[idx].is_some() || !future(block, self.now_clock) {
                continue;
            }
            let Some(parsed) = parse_entry(block) else {
                continue;
            };
            if let Some(updated) =
                replacement_entry(&linked, &parsed, entries_by_video, &mut used_videos)
            {
                resolved[idx] = Some(BlockChoice::Replaced(updated));
            }
        }
        let mut used_chars = rune_count(head);
        for choice in resolved.iter().flatten() {
            if let BlockChoice::Retained(block) = choice {
                used_chars += 2 + rune_count(block);
            }
        }
        let mut next = head.to_owned();
        for choice in resolved.into_iter().flatten() {
            match choice {
                BlockChoice::Retained(block) => {
                    next.push_str("\n\n");
                    next.push_str(block);
                }
                BlockChoice::Replaced(block) => {
                    let added = 2 + rune_count(block);
                    if used_chars + added <= MAX_POST_CHARS {
                        used_chars += added;
                        next.push_str("\n\n");
                        next.push_str(block);
                    }
                }
            }
        }
        let replacement = (!synthetic || next.len() > head.len()).then_some(next);
        if replacement.as_deref() != (!prior.withdrawn).then_some(prior.body.as_str()) {
            self.corrections
                .push(StreamCorrection { prior, replacement });
        }
    }
}

fn find_exact_video<'a>(
    linked: &[String],
    parsed: &ParsedEntry<'_>,
    parsed_entries: &[(&'a str, &str, ParsedEntry<'_>)],
    used_videos: &HashSet<&'a str>,
    target_channel: &str,
    cast: &StreamCast<'_>,
) -> Option<&'a str> {
    let matches = |video_id: &str, entry: &ParsedEntry<'_>| {
        !used_videos.contains(video_id) && semantic_entry_eq(parsed, entry, target_channel, cast)
    };
    parsed_entries
        .iter()
        .find(|(id, _, entry)| linked.iter().any(|link| link == id) && matches(id, entry))
        .or_else(|| {
            parsed_entries
                .iter()
                .find(|(id, _, entry)| matches(id, entry))
        })
        .map(|(id, _, _)| *id)
}

fn replacement_entry<'a>(
    linked: &[String],
    parsed: &ParsedEntry<'_>,
    entries_by_video: &'a HashMap<String, String>,
    used_videos: &mut HashSet<&'a str>,
) -> Option<&'a str> {
    let candidates: Vec<(&'a str, &'a str)> = linked
        .iter()
        .filter_map(|id| entries_by_video.get_key_value(id))
        .map(|(id, entry)| (id.as_str(), entry.as_str()))
        .filter(|(id, _)| !used_videos.contains(id))
        .filter(|(_, entry)| parse_entry(entry).is_some_and(|cand| cand.role == parsed.role))
        .collect();
    if let [(video_id, only)] = candidates.as_slice() {
        used_videos.insert(*video_id);
        return Some(only);
    }
    candidates.into_iter().find_map(|(video_id, entry)| {
        let cand = parse_entry(entry)?;
        let same_title = normalize_inline(cand.title) == normalize_inline(parsed.title);
        (same_title && used_videos.insert(video_id)).then_some(entry)
    })
}

fn anchor_parsed(anchor: &StreamPost) -> Option<(&str, ParsedEntry<'_>)> {
    let video_id = official_video_id(&anchor.body)?;
    let (_, tail) = split_entry_tail(&anchor.body)?;
    let parsed = parse_entry(tail)?;
    Some((video_id, parsed))
}

fn bind_exact_video(
    order: &[usize],
    anchors: &[StreamPost],
    clusters: &[StreamCluster<'_>],
    cluster_anchor: &mut [Option<usize>],
    anchor_used: &mut [bool],
) {
    for &a_idx in order {
        if anchor_used[a_idx] {
            continue;
        }
        let Some((video_id, parsed)) = anchor_parsed(&anchors[a_idx]) else {
            continue;
        };
        let matched = clusters.iter().enumerate().find_map(|(c_idx, cluster)| {
            (cluster_anchor[c_idx].is_none()
                && cluster
                    .stream_by_video(video_id)
                    .is_some_and(|stream| jst_clock(stream.starts_at) == parsed.start))
            .then_some(c_idx)
        });
        if let Some(c_idx) = matched {
            cluster_anchor[c_idx] = Some(a_idx);
            anchor_used[a_idx] = true;
        }
    }
}

fn bind_anchors(
    anchors: &[StreamPost],
    clusters: &[StreamCluster<'_>],
    schedule: &PublishedSchedule,
    target_channel: &str,
    cast: &StreamCast<'_>,
) -> (Vec<Option<usize>>, Vec<bool>) {
    let mut cluster_anchor: Vec<Option<usize>> = vec![None; clusters.len()];
    let mut anchor_used = vec![false; anchors.len()];
    let mut active: Vec<usize> = (0..anchors.len())
        .filter(|&idx| !anchors[idx].withdrawn)
        .collect();
    active.sort_unstable_by_key(|&idx| {
        (
            anchor_rank(&anchors[idx], schedule),
            anchors[idx].posted_at,
            anchors[idx].id,
        )
    });
    let mut withdrawn: Vec<usize> = (0..anchors.len())
        .filter(|&idx| anchors[idx].withdrawn)
        .collect();
    withdrawn.sort_unstable_by_key(|&idx| (anchors[idx].posted_at, anchors[idx].id));

    bind_exact_video(
        &active,
        anchors,
        clusters,
        &mut cluster_anchor,
        &mut anchor_used,
    );
    for &a_idx in &active {
        if anchor_used[a_idx] {
            continue;
        }
        let Some((video_id, parsed)) = anchor_parsed(&anchors[a_idx]) else {
            continue;
        };
        let owned_by_bound_cluster = clusters.iter().enumerate().any(|(c_idx, cluster)| {
            cluster_anchor[c_idx].is_some() && cluster.stream_by_video(video_id).is_some()
        });
        if owned_by_bound_cluster {
            continue;
        }
        let matched = clusters
            .iter()
            .enumerate()
            .filter(|(c_idx, cluster)| {
                if cluster_anchor[*c_idx].is_some()
                    || !cluster.matches_parsed(&parsed, target_channel, cast)
                {
                    return false;
                }
                let own_moved = cluster.stream_by_video(video_id).is_some()
                    && !cluster
                        .streams
                        .iter()
                        .any(|stream| jst_clock(stream.starts_at) == parsed.start);
                !own_moved
            })
            .min_by_key(|(c_idx, cluster)| {
                let gap = parsed
                    .starts_at
                    .map_or(time::Duration::MAX, |at| (cluster.starts_at - at).abs());
                (gap, *c_idx)
            })
            .map(|(c_idx, _)| c_idx);
        if let Some(c_idx) = matched {
            cluster_anchor[c_idx] = Some(a_idx);
            anchor_used[a_idx] = true;
        }
    }
    bind_exact_video(
        &withdrawn,
        anchors,
        clusters,
        &mut cluster_anchor,
        &mut anchor_used,
    );
    (cluster_anchor, anchor_used)
}

fn active_other_entries(others: &[StreamPost]) -> Vec<ParsedEntry<'_>> {
    others
        .iter()
        .filter(|post| {
            !post.withdrawn
                && matches!(
                    post.status,
                    PostStatus::Unjudged
                        | PostStatus::Relevant
                        | PostStatus::Matched
                        | PostStatus::Revoked
                )
        })
        .filter_map(|post| split_entry_tail(&post.body).map(|(_, tail)| tail))
        .flat_map(|tail| tail.split("\n\n").filter_map(parse_entry))
        .collect()
}

pub(super) async fn reconcile(
    store: &Store,
    schedule: &PublishedSchedule,
    target_channel: &str,
    clusters: &[StreamCluster<'_>],
    entries_by_video: &HashMap<String, String>,
    cast: &StreamCast<'_>,
    now: OffsetDateTime,
) -> Result<Vec<Post>, ChangeError> {
    let current = store
        .stream_posts(schedule, ENTRY_HEAD)
        .await
        .map_err(|e| ChangeError::failed("read derived stream posts", e))?;
    let clock = jst_clock(now);
    let mut parsed_entries: Vec<(&str, &str, ParsedEntry<'_>)> = entries_by_video
        .iter()
        .filter_map(|(id, entry)| Some((id.as_str(), entry.as_str(), parse_entry(entry)?)))
        .collect();
    parsed_entries.sort_unstable_by_key(|(id, _, _)| *id);
    let mut anchors = Vec::new();
    let mut others = Vec::new();
    for post in current {
        if let Some((head, _)) = split_entry_tail(&post.body)
            && is_official_anchor(&post, head)
        {
            anchors.push(post);
        } else {
            others.push(post);
        }
    }
    let (cluster_anchor, anchor_used) =
        bind_anchors(&anchors, clusters, schedule, target_channel, cast);
    let x_own_entries = active_other_entries(&others);
    let mut plan = AnchorPlan {
        schedule,
        target_channel,
        cast,
        now_clock: &clock,
        corrections: Vec::new(),
        syncs: Vec::new(),
    };
    let mut new_posts = Vec::new();
    for (c_idx, cluster) in clusters.iter().enumerate() {
        if let Some(a_idx) = cluster_anchor[c_idx] {
            let prior = &anchors[a_idx];
            if let Some((head, tail)) = split_entry_tail(&prior.body)
                && let Some(parsed) = parse_entry(tail)
            {
                plan.sync_existing_anchor(prior, head, &parsed, cluster);
            }
        } else if !cluster.target_hosts
            && !x_own_entries
                .iter()
                .any(|entry| cluster.matches_parsed(entry, target_channel, cast))
            && let Some(primary) = cluster.primary_guest_stream(target_channel)
        {
            let entry =
                cast.cluster_entry(cluster, primary.starts_at, &primary.title, target_channel);
            if let Some(post) = official_post(primary, &entry, now) {
                new_posts.push(post);
            }
        }
    }
    for (a_idx, prior) in anchors.into_iter().enumerate() {
        if anchor_used[a_idx] || prior.withdrawn || prior.status == PostStatus::Revoked {
            continue;
        }
        if split_entry_tail(&prior.body)
            .is_some_and(|(_, tail)| tail.split("\n\n").any(|block| future(block, &clock)))
        {
            plan.corrections.push(StreamCorrection {
                prior,
                replacement: None,
            });
        }
    }
    for prior in others {
        plan.check_other_post(prior, entries_by_video, &parsed_entries);
    }
    store
        .sync_stream_anchors(schedule, &plan.syncs)
        .await
        .map_err(|e| ChangeError::failed("sync derived stream anchors", e))?;
    store
        .correct_stream_posts(schedule, &plan.corrections)
        .await
        .map_err(|e| ChangeError::failed("correct derived stream posts", e))?;
    Ok(new_posts)
}
