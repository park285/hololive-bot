use std::collections::HashSet;
use std::time::SystemTime;

use hololive_shared::contracts::sourceobservation::{
    CommunityPayloadV1, CommunityPostV1, Thumbnail as SourceThumbnail,
};
use hololive_shared::contracts::youtube::{OutboxKind, Thumbnail};
use hololive_shared::rfc3339::Timestamp;

use super::Window;
use crate::youtube::canonicalwrite::CommunityBatch;
use crate::youtube::model::{
    CommunityPost, Payload, Tracking, Watermark, WatermarkType, system_time,
};

const CHANNEL: &str = "UC_TEST";
const ABC: &str = "community:abc";
const DEF: &str = "community:def";
const CCC: &str = "community:ccc";
const ABC_PAYLOAD: &str = concat!(
    r#"{"post_id":"abc","channel_id":"UC_TEST","author_name":"Author B","#,
    r#""author_photo":[{"url":"https://img.test/a.jpg","width":88,"height":88}],"#,
    r#""content_text":"first text","published_text":"1 day ago","published_at":"2026-04-10T01:11:12Z","#,
    r#""like_count":7,"comment_count":5,"images":[{"url":"https://img.test/i.jpg","width":640,"height":480}],"#,
    r#""attached_video":"vid-1","first_seen_at":"0001-01-01T00:00:00Z","last_seen_at":"0001-01-01T00:00:00Z","#,
    r#""canonical_post_id":"community:abc"}"#
);
const DEF_PAYLOAD: &str = concat!(
    r#"{"post_id":"def","channel_id":"UC_TEST","content_text":"def text","like_count":0,"comment_count":0,"#,
    r#""first_seen_at":"0001-01-01T00:00:00Z","last_seen_at":"0001-01-01T00:00:00Z","canonical_post_id":"community:def"}"#
);
const CCC_PAYLOAD: &str = concat!(
    r#"{"post_id":"ccc","channel_id":"UC_TEST","author_name":"Known","like_count":1,"comment_count":2,"#,
    r#""first_seen_at":"0001-01-01T00:00:00Z","last_seen_at":"0001-01-01T00:00:00Z","canonical_post_id":"community:ccc"}"#
);

fn at(text: &str) -> Timestamp {
    Timestamp::parse(text).expect("timestamp")
}

fn detected() -> SystemTime {
    system_time(at("2026-08-13T08:00:00Z"))
}

fn thumb(url: &str, width: i64, height: i64) -> SourceThumbnail {
    SourceThumbnail {
        url: url.to_owned(),
        width,
        height,
    }
}

fn source(post_id: &str) -> CommunityPostV1 {
    CommunityPostV1 {
        post_id: post_id.to_owned(),
        channel_id: CHANNEL.to_owned(),
        ..CommunityPostV1::default()
    }
}

fn full_alias() -> CommunityPostV1 {
    CommunityPostV1 {
        upstream_post_id: "up-abc".to_owned(),
        author_id: "UC_AUTHOR".to_owned(),
        author_name: "Author B".to_owned(),
        author_photo: vec![thumb("https://img.test/a.jpg", 88, 88)],
        content_text: "second text".to_owned(),
        published_text: "1 day ago".to_owned(),
        published_at: Some(at("2026-04-10T10:11:12+09:00")),
        like_count: 7,
        comment_count: 9,
        images: vec![thumb("https://img.test/i.jpg", 640, 480)],
        video_id: "vid-1".to_owned(),
        ..source("abc")
    }
}

fn url_alias() -> CommunityPostV1 {
    CommunityPostV1 {
        channel_id: "UC_OTHER".to_owned(),
        author_name: "Author C".to_owned(),
        author_photo: vec![thumb("https://img.test/c.jpg", 48, 48)],
        published_text: "2 days ago".to_owned(),
        published_at: Some(at("2026-05-01T00:00:00Z")),
        like_count: 100,
        comment_count: 200,
        images: vec![thumb("https://img.test/c-image.jpg", 1, 1)],
        video_id: "vid-2".to_owned(),
        ..source("https://www.youtube.com/post/abc?lc=1")
    }
}

fn alias_window() -> CommunityPayloadV1 {
    let ccc = CommunityPostV1 {
        channel_id: "UC_OTHER".to_owned(),
        author_name: "Known".to_owned(),
        like_count: 1,
        comment_count: 2,
        ..source("ccc")
    };
    CommunityPayloadV1 {
        channel_id: CHANNEL.to_owned(),
        posts: vec![
            CommunityPostV1 {
                content_text: "first text".to_owned(),
                comment_count: 5,
                ..source(ABC)
            },
            CommunityPostV1 {
                content_text: "prefix mismatch".to_owned(),
                ..source("short:zzz")
            },
            CommunityPostV1 {
                content_text: "def text".to_owned(),
                ..source("def")
            },
            full_alias(),
            CommunityPostV1 {
                content_text: "empty id".to_owned(),
                ..source("   ")
            },
            ccc,
            url_alias(),
            CommunityPostV1 {
                content_text: "too long".to_owned(),
                ..source(&"x".repeat(41))
            },
        ],
        ..CommunityPayloadV1::default()
    }
}

fn alias_posts() -> Vec<CommunityPost> {
    vec![
        CommunityPost {
            post_id: ABC.to_owned(),
            channel_id: CHANNEL.to_owned(),
            author_name: "Author B".to_owned(),
            author_photo: vec![Thumbnail {
                url: "https://img.test/a.jpg".to_owned(),
                width: 88,
                height: 88,
            }],
            content_text: "first text".to_owned(),
            published_text: "1 day ago".to_owned(),
            published_at: Some(system_time(at("2026-04-10T01:11:12Z"))),
            like_count: 7,
            comment_count: 5,
            images: vec![Thumbnail {
                url: "https://img.test/i.jpg".to_owned(),
                width: 640,
                height: 480,
            }],
            attached_video: "vid-1".to_owned(),
        },
        CommunityPost {
            post_id: DEF.to_owned(),
            channel_id: CHANNEL.to_owned(),
            content_text: "def text".to_owned(),
            ..CommunityPost::default()
        },
        CommunityPost {
            post_id: CCC.to_owned(),
            channel_id: CHANNEL.to_owned(),
            author_name: "Known".to_owned(),
            like_count: 1,
            comment_count: 2,
            ..CommunityPost::default()
        },
    ]
}

fn watermark(last: &str) -> Watermark {
    Watermark {
        channel_id: CHANNEL.to_owned(),
        kind: WatermarkType::CommunityPost,
        initialized: true,
        last_content_id: last.to_owned(),
    }
}

fn tracking(content_id: &str, published: Option<&str>) -> Tracking {
    Tracking {
        kind: OutboxKind::CommunityPost,
        content_id: content_id.to_owned(),
        channel_id: CHANNEL.to_owned(),
        actual_published_at: published.map(|text| system_time(at(text))),
        detected_at: detected(),
        alarm_sent_at: None,
    }
}

fn known(ids: &[&str]) -> HashSet<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

fn artifacts(
    payload: &CommunityPayloadV1,
    notify: bool,
    known: &HashSet<String>,
) -> CommunityBatch {
    Window::normalize(payload).artifacts(notify, known, detected())
}

fn notified(batch: &CommunityBatch) -> Vec<(String, String)> {
    batch
        .notifications
        .iter()
        .map(|notification| {
            assert_eq!(notification.channel_id, CHANNEL);
            let Payload::CommunityPost(payload) = &notification.payload else {
                panic!("community payload expected");
            };
            let body = serde_json::to_string(payload).expect("encode payload");
            (notification.content_id.clone(), body)
        })
        .collect()
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|(id, body)| ((*id).to_owned(), (*body).to_owned()))
        .collect()
}

#[test]
fn the_window_merges_aliases_of_one_post_and_drops_invalid_ids() {
    let window = Window::normalize(&alias_window());
    assert_eq!(window.canonical_post_ids(), [ABC, DEF, CCC]);
    let batch = window.artifacts(false, &HashSet::new(), detected());
    assert_eq!(batch.posts, alias_posts());
    assert_eq!(batch.watermark, Some(watermark(ABC)));
    assert_eq!(batch.notifications, []);
    assert_eq!(batch.tracking, []);
}

#[test]
fn only_unknown_posts_are_notified_with_go_payload_bytes() {
    let batch = artifacts(&alias_window(), true, &known(&[CCC]));
    assert_eq!(batch.posts, alias_posts());
    assert_eq!(
        notified(&batch),
        pairs(&[(ABC, ABC_PAYLOAD), (DEF, DEF_PAYLOAD)])
    );
    assert_eq!(
        batch.tracking,
        [
            tracking(ABC, Some("2026-04-10T01:11:12Z")),
            tracking(DEF, None)
        ]
    );
    assert_eq!(batch.watermark, Some(watermark(ABC)));
}

#[test]
fn an_empty_known_set_notifies_every_canonical_post() {
    let batch = artifacts(&alias_window(), true, &HashSet::new());
    assert_eq!(
        notified(&batch),
        pairs(&[(ABC, ABC_PAYLOAD), (DEF, DEF_PAYLOAD), (CCC, CCC_PAYLOAD)])
    );
    assert_eq!(batch.tracking.len(), 3);
}

#[test]
fn known_posts_emit_nothing_but_the_window_is_still_persisted() {
    let batch = artifacts(&alias_window(), true, &known(&[ABC, DEF, CCC]));
    assert_eq!(batch.posts, alias_posts());
    assert_eq!(batch.notifications, []);
    assert_eq!(batch.tracking, []);
    assert_eq!(batch.watermark, Some(watermark(ABC)));
}

#[test]
fn windows_without_valid_posts_produce_no_artifacts() {
    let invalid = CommunityPayloadV1 {
        channel_id: CHANNEL.to_owned(),
        posts: vec![source("short:zzz"), source("")],
        ..CommunityPayloadV1::default()
    };
    let empty = CommunityPayloadV1 {
        channel_id: CHANNEL.to_owned(),
        ..CommunityPayloadV1::default()
    };
    for payload in [invalid, empty] {
        assert_eq!(
            artifacts(&payload, true, &HashSet::new()),
            CommunityBatch::default()
        );
    }
}
