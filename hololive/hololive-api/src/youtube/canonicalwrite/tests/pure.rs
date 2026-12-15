use std::time::{Duration, UNIX_EPOCH};

use hololive_shared::contracts::youtube::OutboxKind;

use super::{new_short, video};
use crate::youtube::canonicalwrite::derive::alarm_states;
use crate::youtube::canonicalwrite::validate;
use crate::youtube::model::Tracking;

#[test]
fn a_listed_short_without_a_canonical_id_fails_validation() {
    let malformed = video("community:bad", true, None);
    let listed = video("short-1", true, None);
    let notification = new_short(&listed, "short:short-1");
    let validated = validate::shorts(&[malformed, listed], &[notification]);
    assert!(validated.is_err(), "{validated:?}");
}

fn row(kind: OutboxKind, content_id: &str, seconds: u64) -> Tracking {
    Tracking {
        kind,
        content_id: content_id.to_owned(),
        channel_id: " channel-1 ".to_owned(),
        actual_published_at: None,
        detected_at: UNIX_EPOCH + Duration::from_secs(seconds),
        alarm_sent_at: None,
    }
}

type Key = (OutboxKind, String, String, String, u64);

#[test]
fn alarm_states_cover_shorts_and_posts_sorted_by_kind_and_post_id() {
    let tracking = [
        row(OutboxKind::NewShort, "short:b", 1),
        row(OutboxKind::NewVideo, "video-1", 2),
        row(OutboxKind::CommunityPost, " post-2 ", 3),
        row(OutboxKind::NewShort, "a", 4),
        row(OutboxKind::CommunityPost, "short:invalid", 5),
        row(OutboxKind::NewShort, "short:b", 6),
    ];
    let keys: Vec<Key> = alarm_states(&tracking)
        .into_iter()
        .map(|state| {
            let seconds = state
                .detected_at
                .duration_since(UNIX_EPOCH)
                .expect("epoch")
                .as_secs();
            (
                state.kind,
                state.post_id,
                state.content_id,
                state.channel_id,
                seconds,
            )
        })
        .collect();
    let expected = [
        (OutboxKind::CommunityPost, "community:post-2", "post-2", 3),
        (OutboxKind::NewShort, "short:a", "a", 4),
        (OutboxKind::NewShort, "short:b", "short:b", 1),
        (OutboxKind::NewShort, "short:b", "short:b", 6),
    ]
    .map(|(kind, post, content, seconds)| {
        (
            kind,
            post.to_owned(),
            content.to_owned(),
            "channel-1".to_owned(),
            seconds,
        )
    });
    assert_eq!(keys, expected);
}
