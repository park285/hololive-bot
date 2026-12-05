use std::collections::{HashMap, HashSet};

use hololive_shared::rfc3339::Timestamp;
use time::Duration;

use super::{Evidence, missing, since, windows};
use crate::checker::scan::Streams;
use crate::checker::sessions::{Session, Settlements, Windows};
use crate::checker::testing::{at, stream};

const NOW: &str = "2026-05-24T10:00:00Z";

fn rooms(values: &[&str]) -> HashSet<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn evidence_windows_open_a_day_before_the_actual_start_or_first_sighting() {
    let now = at(NOW);
    let mut live = stream("v1", "live", now);
    let seen = now - Duration::minutes(3);
    assert_eq!(since(&live, Some(seen), now), seen - Duration::hours(24));
    assert_eq!(since(&live, None, now), now - Duration::hours(24));
    let actual = now - Duration::minutes(10);
    live.start_actual = Timestamp::new(actual);
    assert_eq!(since(&live, Some(seen), now), actual - Duration::hours(24));
    live.start_actual = Timestamp::new(now + Duration::minutes(1));
    assert_eq!(since(&live, Some(seen), now), seen - Duration::hours(24));
}

#[test]
fn windows_cover_only_live_streams_and_keep_the_earliest_since() {
    let now = at(NOW);
    let seen = now - Duration::minutes(5);
    let streams = Streams::from([(
        "UCchannel".to_owned(),
        vec![
            stream("v1", "live", now),
            stream("v2", "upcoming", now),
            stream("", "live", now),
        ],
    )]);
    let sessions = [
        Session {
            stream: stream("v1", "live", now),
            observed_at: None,
            first_seen: Some(seen),
        },
        Session {
            stream: stream("v1", "live", now),
            observed_at: None,
            first_seen: Some(seen - Duration::minutes(1)),
        },
    ];
    let expected = Windows::from([(
        "v1".to_owned(),
        seen - Duration::minutes(1) - Duration::hours(24),
    )]);
    assert_eq!(windows(&streams, &sessions, now), expected);
}

#[test]
fn settled_rooms_count_sent_and_terminal_failures() {
    let rooms_list = [
        "room-a".to_owned(),
        "room-b".to_owned(),
        "room-c".to_owned(),
    ];
    let sent = rooms(&["room-a"]);
    let failed = rooms(&["room-b"]);
    assert_eq!(missing(&rooms_list, &[Some(&sent), Some(&failed)]), 1);
    assert_eq!(missing(&rooms_list, &[Some(&sent), None]), 2);
    let evidence = Evidence {
        settled: Settlements {
            sent: HashMap::from([("v1".to_owned(), sent)]),
            failed: HashMap::from([
                ("v1".to_owned(), failed),
                ("v2".to_owned(), rooms(&["room-c"])),
            ]),
        },
        ..Evidence::default()
    };
    assert!(evidence.has_any());
    let settled = evidence.settled_rooms();
    assert_eq!(settled["v1"], rooms(&["room-a", "room-b"]));
    assert_eq!(settled["v2"], rooms(&["room-c"]));
    assert!(!Evidence::default().has_any());
}
