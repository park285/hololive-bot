use std::sync::Arc;
use std::time::Duration;

use hololive_shared::rfc3339::Timestamp;

use super::{HOLODEX_BUDGET, Streams, fetch, merge_sessions, merge_sorted, without_upcoming};
use crate::checker::Error;
use crate::checker::build::notification;
use crate::checker::sessions::Session;
use crate::checker::testing::{FakeHolodex, at, stream, upcoming};
use crate::dispatch::payload::Stream;

fn owned(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn orphan() -> Stream {
    Stream {
        id: "v-orphan".to_owned(),
        ..Stream::default()
    }
}

#[tokio::test(start_paused = true)]
async fn holodex_streams_are_grouped_by_channel_and_orphans_dropped() {
    let source = FakeHolodex::default();
    let start = at("2026-05-24T10:05:00Z");
    let mut foreign = upcoming("v2", start);
    foreign.channel_id = String::new();
    if let Some(channel) = foreign.channel.as_mut() {
        channel.id = "UCother".to_owned();
    }
    source.set(vec![upcoming("v1", start), foreign.clone(), orphan()]);
    let grouped = fetch(&source, &owned(&["UCchannel"]), HOLODEX_BUDGET)
        .await
        .expect("fetch");
    let expected = Streams::from([
        ("UCchannel".to_owned(), vec![upcoming("v1", start)]),
        ("UCother".to_owned(), vec![foreign]),
    ]);
    assert_eq!(grouped, expected);
    assert_eq!(source.calls(), vec![owned(&["UCchannel"])]);
    assert_eq!(
        fetch(&source, &[], HOLODEX_BUDGET).await.expect("idle"),
        Streams::new()
    );
    assert_eq!(source.calls().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_slow_or_failing_holodex_is_reported_as_an_error() {
    let source = Arc::new(FakeHolodex::default());
    source.delay(HOLODEX_BUDGET + Duration::from_secs(1));
    let slow = fetch(&source, &owned(&["UCchannel"]), HOLODEX_BUDGET).await;
    assert!(matches!(slow, Err(Error::HolodexBudget)), "{slow:?}");
    source.delay(Duration::ZERO);
    source.fail(true);
    let failed = fetch(&source, &owned(&["UCchannel"]), HOLODEX_BUDGET).await;
    assert!(matches!(failed, Err(Error::Holodex(_))), "{failed:?}");
}

#[test]
fn persisted_sessions_fill_gaps_without_overriding_holodex_fields() {
    let start = at("2026-05-24T10:05:00Z");
    let observed = at("2026-05-24T10:01:00Z");
    let mut listed = upcoming("v1", start);
    listed.topic_id = String::new();
    let mut streams = Streams::from([("UCchannel".to_owned(), vec![listed])]);
    let mut persisted = stream("v1", "live", at("2026-05-24T10:00:00Z"));
    persisted.topic_id = "singing".to_owned();
    persisted.title = "persisted".to_owned();
    persisted.is_premiere = true;
    persisted.start_actual = Timestamp::new(observed);
    let extra = upcoming("v2", start);
    let sessions = [
        Session {
            stream: persisted,
            observed_at: Some(observed),
            first_seen: None,
        },
        Session {
            stream: extra.clone(),
            observed_at: Some(observed),
            first_seen: None,
        },
    ];
    let observed_live = merge_sessions(&mut streams, &sessions);
    assert_eq!(
        observed_live,
        std::collections::HashMap::from([("v1".to_owned(), observed)])
    );
    let filled = Stream {
        status: "live".to_owned(),
        topic_id: "singing".to_owned(),
        is_premiere: true,
        start_actual: Timestamp::new(observed),
        ..upcoming("v1", start)
    };
    assert_eq!(streams["UCchannel"], vec![filled, extra]);
}

#[test]
fn due_channels_are_trimmed_unique_and_sorted() {
    assert_eq!(
        merge_sorted(owned(&["UCb", " UCa", ""]), owned(&["UCa", "UCc "])),
        owned(&["UCa", "UCb", "UCc"])
    );
}

#[test]
fn freshly_selected_upcoming_notifications_wait_for_recovery() {
    let start = at("2026-05-24T10:05:00Z");
    let live = notification("room-a", &stream("v1", "live", start), 5, None);
    let soon = notification("room-a", &upcoming("v2", start), 5, None);
    assert_eq!(without_upcoming(vec![live.clone(), soon]), vec![live]);
}
