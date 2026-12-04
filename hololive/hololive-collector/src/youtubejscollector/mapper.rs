use std::collections::{BTreeMap, BTreeSet};

use hololive_shared::contracts::sourceobservation::{
    ChannelListCoverageV1, ChannelLiveCheckCoverageV1, ChannelLiveCheckOutcome, ChannelLiveCheckV1,
    ChannelPhotoCoverageV1, ChannelPhotoV1, ChannelProfileCoverageV1, ChannelProfileV1,
    CommunityPageCoverageV1, CommunityPayloadV1, CommunityPostV1, FieldValue,
    GlobalChannelCoverageV1, LiveCheckUnknownReason, LiveFiltersV1, LiveSessionV1,
    LiveSnapshotQueryV1, LiveSnapshotV1, PhotoVariantV1, ShortsListCoverageV1, ShortsListV1,
    Thumbnail, VideoAvailability, VideoAvailabilityMethod, VideoListItemV1, VideoListV1,
    VideoLiveCheckCoverageV1, VideoLiveCheckV1, VideoPublicationStatus, VideoPublicationV1,
};
use hololive_shared::rfc3339::Timestamp;

use super::MAX_RESULTS_PER_PAGE;
use crate::youtubejs::{
    ChannelLiveCheckResult, ChannelPhotoVariant, ChannelProfileItem, CommunityPost,
    CommunityThumbnail, ContentItem, LiveSessionItem, Pagination, VideoLiveCheckResult,
};

fn thumbnails(values: Vec<CommunityThumbnail>) -> Vec<Thumbnail> {
    values
        .into_iter()
        .map(|value| Thumbnail {
            url: value.url,
            width: value.width,
            height: value.height,
        })
        .collect()
}

fn community_post(channel_id: &str, post: CommunityPost) -> CommunityPostV1 {
    CommunityPostV1 {
        post_id: post.post_id,
        upstream_post_id: post.upstream_post_id,
        channel_id: channel_id.to_owned(),
        author_id: post.author_id,
        author_name: post.author_name,
        author_photo: thumbnails(post.author_photo),
        content_text: post.content_text,
        published_text: post.published_text,
        published_at: post.published_at,
        like_count: post.like_count,
        comment_count: post.comment_count,
        images: thumbnails(post.images),
        video_id: post.video_id,
    }
}

pub(super) fn community(
    channel_id: &str,
    posts: Vec<CommunityPost>,
    page: Pagination,
) -> CommunityPayloadV1 {
    CommunityPayloadV1 {
        channel_id: channel_id.to_owned(),
        posts: posts
            .into_iter()
            .map(|post| community_post(channel_id, post))
            .collect(),
        coverage: CommunityPageCoverageV1 {
            channel_id: channel_id.to_owned(),
            max_results: i64::from(MAX_RESULTS_PER_PAGE),
            page_count: i64::from(page.page_count),
            cursor_end: String::new(),
            exhausted: page.exhausted,
        },
    }
}

pub(super) fn live_snapshot(
    channel_id: &str,
    sessions: Vec<LiveSessionItem>,
    query: LiveSnapshotQueryV1,
) -> (LiveSnapshotV1, BTreeMap<String, Timestamp>) {
    let mut observed = BTreeMap::new();
    let sessions = sessions
        .into_iter()
        .map(|session| {
            if let Some(at) = session.schedule_observed_at {
                observed.insert(session.video_id.clone(), at);
            }
            LiveSessionV1 {
                video_id: session.video_id,
                channel_id: channel_id.to_owned(),
                status: session.status,
                title: session.title,
                topic_id: String::new(),
                thumbnail_url: session.thumbnail_url,
                scheduled_at: session.scheduled_at,
                schedule_observed_at: None,
                started_at: session.started_at,
                ended_at: session.ended_at,
            }
        })
        .collect();
    let coverage = GlobalChannelCoverageV1 {
        requested_channel_ids: vec![channel_id.to_owned()],
        group_key: channel_id.to_owned(),
        filters: LiveFiltersV1 {
            statuses: query.statuses.clone(),
        },
    };
    let payload = LiveSnapshotV1 {
        sessions,
        coverage,
        query: Some(query),
    };
    (payload, observed)
}

fn field(
    value: Option<String>,
    name: &'static str,
    fields: &mut Vec<String>,
) -> FieldValue<String> {
    value.map_or_else(FieldValue::default, |value| {
        fields.push(name.to_owned());
        FieldValue {
            present: true,
            value,
        }
    })
}

pub(super) fn channel_profile(
    channel_id: &str,
    profile: ChannelProfileItem,
) -> Option<ChannelProfileV1> {
    let mut fields = Vec::new();
    let handle = field(profile.handle, "handle", &mut fields);
    let description = field(profile.description, "description", &mut fields);
    let country = field(profile.country, "country", &mut fields);
    let joined_date = field(profile.joined_date, "joined_date", &mut fields);
    (!fields.is_empty()).then(|| ChannelProfileV1 {
        channel_id: channel_id.to_owned(),
        handle,
        description,
        country,
        joined_date,
        coverage: ChannelProfileCoverageV1 {
            channel_id: channel_id.to_owned(),
            fields,
        },
    })
}

pub(super) fn channel_photo(
    channel_id: &str,
    variants: Vec<ChannelPhotoVariant>,
) -> Option<ChannelPhotoV1> {
    if variants.is_empty() {
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut kinds = Vec::new();
    let variants = variants
        .into_iter()
        .map(|variant| {
            if seen.insert(variant.kind.clone()) {
                kinds.push(variant.kind.clone());
            }
            PhotoVariantV1 {
                kind: variant.kind,
                url: variant.url,
                width: variant.width,
                height: variant.height,
                stable_media_id: String::new(),
                content_fingerprint: String::new(),
            }
        })
        .collect();
    Some(ChannelPhotoV1 {
        channel_id: channel_id.to_owned(),
        variants,
        coverage: ChannelPhotoCoverageV1 {
            channel_id: channel_id.to_owned(),
            variants: kinds,
        },
    })
}

pub(super) fn channel_live_check(
    subject: &str,
    result: ChannelLiveCheckResult,
) -> ChannelLiveCheckV1 {
    ChannelLiveCheckV1 {
        channel_id: subject.to_owned(),
        outcome: Some(result.outcome),
        selected_video_id: result.selected_video_id,
        channel_identity_confirmed: result.channel_identity_confirmed,
        unknown_reason: result.unknown_reason,
        coverage: ChannelLiveCheckCoverageV1 {
            channel_id: subject.to_owned(),
        },
    }
}

pub(super) fn failed_channel_live_check(subject: &str) -> ChannelLiveCheckV1 {
    ChannelLiveCheckV1 {
        channel_id: subject.to_owned(),
        outcome: Some(ChannelLiveCheckOutcome::Unknown),
        selected_video_id: String::new(),
        channel_identity_confirmed: false,
        unknown_reason: Some(LiveCheckUnknownReason::RequestFailed),
        coverage: ChannelLiveCheckCoverageV1 {
            channel_id: subject.to_owned(),
        },
    }
}

pub(super) fn video_live_check(subject: &str, result: VideoLiveCheckResult) -> VideoLiveCheckV1 {
    VideoLiveCheckV1 {
        video_id: subject.to_owned(),
        channel_id: result.channel_id,
        identity_confirmed: result.identity_confirmed,
        is_live: result.is_live,
        is_live_now: result.is_live_now,
        is_upcoming: result.is_upcoming,
        is_live_content: result.is_live_content,
        is_private: result.is_private,
        has_live_broadcast_details: result.has_live_broadcast_details,
        started_at: result.started_at,
        scheduled_at: result.scheduled_at,
        waiting_state_confirmed: result.waiting_state_confirmed,
        ended_at: result.ended_at,
        availability: Some(result.availability),
        method: Some(result.method),
        unknown_reason: result.unknown_reason,
        coverage: VideoLiveCheckCoverageV1 {
            video_id: subject.to_owned(),
        },
    }
}

pub(super) fn failed_video_live_check(subject: &str) -> VideoLiveCheckV1 {
    VideoLiveCheckV1 {
        video_id: subject.to_owned(),
        availability: Some(VideoAvailability::Unknown),
        method: Some(VideoAvailabilityMethod::Unknown),
        unknown_reason: Some(LiveCheckUnknownReason::RequestFailed),
        coverage: VideoLiveCheckCoverageV1 {
            video_id: subject.to_owned(),
        },
        ..VideoLiveCheckV1::default()
    }
}

fn list_items(channel_id: &str, items: Vec<ContentItem>) -> impl Iterator<Item = VideoListItemV1> {
    items.into_iter().map(move |item| VideoListItemV1 {
        video_id: item.video_id,
        channel_id: channel_id.to_owned(),
        title: item.title,
        ..VideoListItemV1::default()
    })
}

const fn with_publication(
    mut video: VideoListItemV1,
    publication: Option<VideoPublicationV1>,
) -> VideoListItemV1 {
    let Some(publication) = publication else {
        return video;
    };
    match publication.status {
        Some(VideoPublicationStatus::Published) => video.published_at = publication.published_at,
        Some(VideoPublicationStatus::UpcomingPremiere) => {
            video.scheduled_for = publication.scheduled_for;
            video.is_premiere = Some(true);
        }
        Some(VideoPublicationStatus::Unresolved) | None => {}
    }
    video.publication = Some(publication);
    video
}

pub(super) fn video_list(
    channel_id: &str,
    items: Vec<ContentItem>,
    publications: Vec<Option<VideoPublicationV1>>,
    page: Pagination,
) -> VideoListV1 {
    VideoListV1 {
        channel_id: channel_id.to_owned(),
        videos: list_items(channel_id, items)
            .zip(publications)
            .map(|(video, publication)| with_publication(video, publication))
            .collect(),
        coverage: ChannelListCoverageV1 {
            channel_id: channel_id.to_owned(),
            max_results: i64::from(MAX_RESULTS_PER_PAGE),
            exhausted: page.exhausted,
            ..ChannelListCoverageV1::default()
        },
    }
}

pub(super) fn shorts_list(
    channel_id: &str,
    items: Vec<ContentItem>,
    page: Pagination,
) -> ShortsListV1 {
    ShortsListV1 {
        channel_id: channel_id.to_owned(),
        videos: list_items(channel_id, items).collect(),
        coverage: ShortsListCoverageV1 {
            channel_id: channel_id.to_owned(),
            max_results: i64::from(MAX_RESULTS_PER_PAGE),
            exhausted: page.exhausted,
            ..ShortsListCoverageV1::default()
        },
    }
}
