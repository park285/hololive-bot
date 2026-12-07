use std::collections::BTreeMap;

use hololive_shared::contracts::youtube::{
    Community, OutboxKind, Short, Thumbnail, Video as VideoPayload, decode,
};
use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;

use super::{CHANNEL, Fixture, at};
use crate::youtube::canonicalwrite::{CommunityBatch, VideoBatch};
use crate::youtube::model::{CommunityPost, Notification, Payload, Video};

const PRODUCED: &str =
    include_str!("../../../../../hololive-shared/src/contracts/youtube/testdata/go.jsonl");

#[derive(Deserialize)]
struct Produced {
    name: String,
    payload: String,
    stored: String,
}

fn produced() -> BTreeMap<String, Produced> {
    PRODUCED
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Produced>(line).expect("vector"))
        .map(|vector| (vector.name.clone(), vector))
        .collect()
}

fn source(video_id: &str, title: &str, published_at: Option<&str>) -> Video {
    Video {
        video_id: video_id.to_owned(),
        channel_id: CHANNEL.to_owned(),
        title: title.to_owned(),
        published_at: published_at.map(at),
        ..Video::default()
    }
}

fn scheduled(video: &Video, is_premiere: Option<bool>) -> VideoPayload {
    VideoPayload {
        fields: video.outbox_fields(),
        scheduled_start_at: "2026-09-02T09:00:00Z".parse::<Timestamp>().ok(),
        is_premiere,
    }
}

fn notification(content_id: &str, payload: Payload) -> Notification {
    Notification {
        channel_id: CHANNEL.to_owned(),
        content_id: content_id.to_owned(),
        payload,
    }
}

fn video_batch() -> VideoBatch {
    let premiere = source(
        "vidprem0001",
        "새 영상 \"제목\" <b>&amp;</b>",
        Some("2026-09-01T12:30:00.123456Z"),
    );
    let live = source("vidlive0001", "【歌枠】 live ||spoiler|| **bold**", None);
    let plain = source("vidplain001", "plain", None);
    let short = Video {
        is_short: true,
        ..source(
            "shrt0000001",
            "short _title_",
            Some("2026-09-01T12:30:00.123456Z"),
        )
    };
    let notifications = vec![
        notification(
            "vidprem0001",
            Payload::NewVideo(scheduled(&premiere, Some(true))),
        ),
        notification("vidlive0001", Payload::LiveStream(scheduled(&live, None))),
        notification(
            "vidplain001",
            Payload::NewVideo(VideoPayload {
                fields: plain.outbox_fields(),
                ..VideoPayload::default()
            }),
        ),
        notification(
            "short:shrt0000001",
            Payload::NewShort(Short {
                fields: short.outbox_fields(),
                canonical_post_id: "short:shrt0000001".to_owned(),
            }),
        ),
    ];
    VideoBatch {
        videos: vec![premiere, live, plain, short],
        notifications,
        ..VideoBatch::default()
    }
}

fn thumbnail(url: &str, width: i64, height: i64) -> Thumbnail {
    Thumbnail {
        url: url.to_owned(),
        width,
        height,
    }
}

fn community_batch() -> CommunityBatch {
    let post = CommunityPost {
        post_id: "UgkxPOST0001".to_owned(),
        channel_id: CHANNEL.to_owned(),
        author_name: "author".to_owned(),
        author_photo: vec![thumbnail("https://example.com/p.jpg", 1, 1)],
        content_text: "본문 & <tag>\n둘째 줄 ||x||".to_owned(),
        published_text: "1 hour ago".to_owned(),
        published_at: Some(at("2026-09-01T12:30:00Z")),
        like_count: 3,
        images: vec![thumbnail("https://example.com/a.jpg", 10, 20)],
        ..CommunityPost::default()
    };
    let seen: Timestamp = "2026-09-03T01:02:03.000004Z".parse().expect("seen");
    let payload = Community {
        first_seen_at: seen,
        last_seen_at: seen,
        ..post.outbox_payload("UgkxPOST0001", "community:UgkxPOST0001")
    };
    CommunityBatch {
        notifications: vec![notification(
            "UgkxPOST0001",
            Payload::CommunityPost(payload),
        )],
        posts: vec![post],
        ..CommunityBatch::default()
    }
}

fn encoded(payload: &Payload) -> String {
    match payload {
        Payload::NewVideo(video) | Payload::LiveStream(video) => serde_json::to_string(video),
        Payload::NewShort(short) => serde_json::to_string(short),
        Payload::CommunityPost(community) => serde_json::to_string(community),
    }
    .expect("encode")
}

fn consumed(kind: OutboxKind, stored: &str) -> String {
    match kind {
        OutboxKind::NewVideo | OutboxKind::LiveStream => {
            serde_json::to_string(&decode::<VideoPayload>(stored).expect("video"))
        }
        OutboxKind::NewShort => serde_json::to_string(&decode::<Short>(stored).expect("short")),
        OutboxKind::CommunityPost => {
            serde_json::to_string(&decode::<Community>(stored).expect("community"))
        }
    }
    .expect("encode")
}

#[tokio::test]
async fn rows_written_by_the_canonical_writer_match_go_bytes_and_decode_with_the_shared_contract() {
    let vectors = produced();
    let videos = video_batch();
    let community = community_batch();
    for notification in videos.notifications.iter().chain(&community.notifications) {
        let name = format!(
            "{}:{}",
            notification.kind().label(),
            notification.content_id
        );
        assert_eq!(
            encoded(&notification.payload),
            vectors[&name].payload,
            "{name}"
        );
    }

    let fixture = Fixture::new().await;
    fixture.videos(videos).await.expect("persist videos");
    fixture
        .community(community)
        .await
        .expect("persist community");
    let outbox = fixture.outbox().await;
    assert_eq!(outbox.len(), vectors.len());
    for row in &outbox {
        let name = format!("{}:{}", row.kind, row.content_id);
        let vector = &vectors[&name];
        assert_eq!(row.payload, vector.stored, "{name}");
        let kind: OutboxKind = row.kind.parse().expect("kind");
        assert_eq!(consumed(kind, &row.payload), vector.payload, "{name}");
    }
}
