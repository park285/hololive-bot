use std::collections::{HashMap, HashSet};
use std::time::SystemTime;

use hololive_shared::contracts::sourceobservation::{
    CommunityPayloadV1, CommunityPostV1, Thumbnail as SourceThumbnail,
};
use hololive_shared::contracts::youtube::{OutboxKind, Thumbnail};
use hololive_shared::youtube::contentid::{community_post_id, logical_id};

use super::canonicalwrite::CommunityBatch;
use super::model::{
    CommunityPost, Notification, Payload, Tracking, Watermark, WatermarkType, system_time,
};

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Window {
    channel_id: String,
    posts: Vec<CommunityPost>,
}

fn canonical_post_id(raw: &str) -> Option<String> {
    logical_id(OutboxKind::CommunityPost, raw).ok()
}

fn thumbnails(source: &[SourceThumbnail]) -> Vec<Thumbnail> {
    source
        .iter()
        .map(|thumbnail| Thumbnail {
            url: thumbnail.url.clone(),
            width: thumbnail.width,
            height: thumbnail.height,
        })
        .collect()
}

fn post(post_id: String, channel_id: &str, source: &CommunityPostV1) -> CommunityPost {
    CommunityPost {
        post_id,
        channel_id: channel_id.to_owned(),
        author_name: source.author_name.clone(),
        author_photo: thumbnails(&source.author_photo),
        content_text: source.content_text.clone(),
        published_text: source.published_text.clone(),
        published_at: source.published_at.map(system_time),
        like_count: source.like_count,
        comment_count: source.comment_count,
        images: thumbnails(&source.images),
        attached_video: source.video_id.clone(),
    }
}

fn fill_text(target: &mut String, source: &str) {
    if target.is_empty() {
        source.clone_into(target);
    }
}

const fn fill_count(target: &mut i64, source: i64) {
    if *target == 0 {
        *target = source;
    }
}

fn fill_thumbnails(target: &mut Vec<Thumbnail>, source: &[SourceThumbnail]) {
    if target.is_empty() {
        *target = thumbnails(source);
    }
}

fn merge(target: &mut CommunityPost, source: &CommunityPostV1) {
    fill_text(&mut target.author_name, &source.author_name);
    fill_thumbnails(&mut target.author_photo, &source.author_photo);
    fill_text(&mut target.content_text, &source.content_text);
    fill_text(&mut target.published_text, &source.published_text);
    if target.published_at.is_none() {
        target.published_at = source.published_at.map(system_time);
    }
    fill_count(&mut target.like_count, source.like_count);
    fill_count(&mut target.comment_count, source.comment_count);
    fill_thumbnails(&mut target.images, &source.images);
    fill_text(&mut target.attached_video, &source.video_id);
}

impl Window {
    pub fn normalize(payload: &CommunityPayloadV1) -> Self {
        let mut posts: Vec<CommunityPost> = Vec::with_capacity(payload.posts.len());
        let mut positions: HashMap<String, usize> = HashMap::with_capacity(payload.posts.len());
        for source in &payload.posts {
            let Some(post_id) = canonical_post_id(&source.post_id) else {
                continue;
            };
            if let Some(&position) = positions.get(&post_id) {
                merge(&mut posts[position], source);
                continue;
            }
            positions.insert(post_id.clone(), posts.len());
            posts.push(post(post_id, &payload.channel_id, source));
        }
        Self {
            channel_id: payload.channel_id.clone(),
            posts,
        }
    }

    pub fn canonical_post_ids(&self) -> Vec<String> {
        self.posts.iter().map(|post| post.post_id.clone()).collect()
    }

    pub fn artifacts(
        self,
        notify_unseen: bool,
        known_post_ids: &HashSet<String>,
        detected_at: SystemTime,
    ) -> CommunityBatch {
        let watermark = self.posts.first().map(|newest| Watermark {
            channel_id: self.channel_id.clone(),
            kind: WatermarkType::CommunityPost,
            initialized: true,
            last_content_id: newest.post_id.clone(),
        });
        let mut batch = CommunityBatch {
            watermark,
            ..CommunityBatch::default()
        };
        if notify_unseen {
            for post in self
                .posts
                .iter()
                .filter(|post| !known_post_ids.contains(&post.post_id))
            {
                batch.tracking.push(Tracking {
                    kind: OutboxKind::CommunityPost,
                    content_id: post.post_id.clone(),
                    channel_id: self.channel_id.clone(),
                    actual_published_at: post.published_at,
                    detected_at,
                    alarm_sent_at: None,
                });
                let resource = community_post_id(&post.post_id).unwrap_or_default();
                batch.notifications.push(Notification {
                    channel_id: self.channel_id.clone(),
                    content_id: post.post_id.clone(),
                    payload: Payload::CommunityPost(post.outbox_payload(&resource, &post.post_id)),
                });
            }
        }
        batch.posts = self.posts;
        batch
    }
}
