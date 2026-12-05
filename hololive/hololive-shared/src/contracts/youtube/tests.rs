use serde::Deserialize;
use time::macros::datetime;

use super::{Community, OutboxKind, Short, Thumbnail, Video, decode};
use crate::rfc3339::Timestamp;

const VIDEO: &str = concat!(
    r#"{"video_id":"vid00000001","channel_id":"UCabc","title":"새 영상 \"제목\" <b>","#,
    r#""published_at":"2026-09-01T12:30:00Z","is_short":false,"is_live_replay":false,"view_count":0,"#,
    r#""first_seen_at":"0001-01-01T00:00:00Z","last_seen_at":"0001-01-01T00:00:00Z","#,
    r#""scheduled_start_at":"2026-09-02T09:00:00Z","is_premiere":true}"#
);
const SHORT: &str = concat!(
    r#"{"video_id":"shrt0000002","channel_id":"UCabc","title":"short full","#,
    r#""thumbnail":[{"url":"https://example.com/t.jpg","width":120,"height":90}],"duration":"0:59","#,
    r#""published_text":"2 days ago","published_at":"2026-09-01T12:30:00Z","is_short":true,"is_live_replay":false,"#,
    r#""view_count":42,"first_seen_at":"2026-09-03T01:02:03.000004Z","last_seen_at":"2026-09-03T01:02:03.000004Z","#,
    r#""canonical_post_id":"short:shrt0000002"}"#
);
const COMMUNITY: &str = concat!(
    r#"{"post_id":"UgkxPOST1","channel_id":"UCabc","author_name":"author","#,
    r#""author_photo":[{"url":"https://example.com/p.jpg","width":1,"height":1}],"content_text":"본문 & <tag>","#,
    r#""published_text":"1 hour ago","published_at":"2026-09-01T12:30:00Z","like_count":3,"comment_count":0,"#,
    r#""images":[{"url":"https://example.com/a.jpg","width":10,"height":20}],"attached_video":"vidattach01","#,
    r#""first_seen_at":"2026-09-03T01:02:03.000004Z","last_seen_at":"2026-09-03T01:02:03.000004Z","#,
    r#""canonical_post_id":"community:UgkxPOST1"}"#
);
const PRODUCED: &str = include_str!("testdata/go.jsonl");

#[derive(Deserialize)]
struct Produced {
    name: String,
    kind: OutboxKind,
    payload: String,
    stored: String,
}

fn reencoded(kind: OutboxKind, payload: &str) -> String {
    let encoded = match kind {
        OutboxKind::NewShort => serde_json::to_string(&decode::<Short>(payload).expect("short")),
        OutboxKind::CommunityPost => {
            serde_json::to_string(&decode::<Community>(payload).expect("community"))
        }
        OutboxKind::NewVideo | OutboxKind::LiveStream => {
            serde_json::to_string(&decode::<Video>(payload).expect("video"))
        }
    };
    encoded.expect("encode payload")
}

#[test]
fn go_contract_vectors_round_trip_byte_for_byte() {
    for (kind, payload) in [
        (OutboxKind::NewVideo, VIDEO),
        (OutboxKind::NewShort, SHORT),
        (OutboxKind::CommunityPost, COMMUNITY),
    ] {
        assert_eq!(reencoded(kind, payload), payload, "{kind}");
    }
}

fn produced() -> Vec<Produced> {
    PRODUCED
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("produced vector"))
        .collect()
}

fn assert_round_trips(produced: &Produced) {
    for (source, origin) in [(&produced.payload, "producer"), (&produced.stored, "jsonb")] {
        let encoded = reencoded(produced.kind, source);
        assert_eq!(encoded, produced.payload, "{} from {origin}", produced.name);
    }
}

#[test]
fn payloads_written_by_the_go_producers_decode_and_round_trip_byte_for_byte() {
    let produced = produced();
    produced.iter().for_each(assert_round_trips);
    let mut kinds: Vec<OutboxKind> = produced.iter().map(|vector| vector.kind).collect();
    kinds.sort();
    kinds.dedup();
    assert_eq!(kinds, OutboxKind::ALL.to_vec());
}

#[test]
fn go_contract_vectors_decode_their_typed_fields() {
    let video = decode::<Video>(VIDEO).expect("video");
    assert_eq!(video.is_premiere, Some(true));
    assert_eq!(
        video.scheduled_start_at.map(Timestamp::get),
        Some(datetime!(2026-09-02 09:00:00 UTC))
    );
    assert!(video.fields.first_seen_at.is_zero());
}

#[test]
fn go_contract_vectors_decode_short_and_community_fields() {
    let short = decode::<Short>(SHORT).expect("short");
    assert_eq!(short.canonical_post_id, "short:shrt0000002");
    assert_eq!(
        short.fields.thumbnail,
        [Thumbnail {
            url: "https://example.com/t.jpg".to_owned(),
            width: 120,
            height: 90,
        }]
    );
    let as_video = decode::<Video>(SHORT).expect("short as video");
    assert_eq!(as_video.fields, short.fields);
    let community = decode::<Community>(COMMUNITY).expect("community");
    assert_eq!(community.canonical_post_id, "community:UgkxPOST1");
    assert_eq!(community.content_text, "본문 & <tag>");
}

#[test]
fn nulls_and_absent_fields_decode_as_go_zero_values() {
    let video = decode::<Video>(
        r#"{"title":"t","video_id":null,"thumbnail":null,"published_at":null,"is_premiere":null}"#,
    )
    .expect("video");
    assert_eq!(video.fields.video_id, "");
    assert_eq!(video.fields.thumbnail, Vec::<Thumbnail>::new());
    assert_eq!(video.fields.published_at, None);
    assert_eq!(video.is_premiere, None);
    assert_eq!(decode::<Video>("null"), Some(Video::default()));
    assert_eq!(decode::<Video>(r#"{"view_count":"many"}"#), None);
    assert_eq!(decode::<Community>("not json"), None);
}
