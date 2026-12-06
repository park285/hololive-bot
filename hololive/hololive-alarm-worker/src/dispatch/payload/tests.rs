use hololive_shared::rfc3339::Timestamp;

use super::{
    Broadcast, Celebration, CelebrationKind, Channel, DeliveryContext, Event, EventGrade, Outcome,
    Region, Stream, XSpace,
};

const LIVE: &[u8] = include_bytes!("fixtures/live.json");
const LIVE_CATCHUP: &[u8] = include_bytes!("fixtures/live_catchup.json");
const SCHEDULE_CHANGE: &[u8] = include_bytes!("fixtures/schedule_change.json");
const STARTING: &[u8] = include_bytes!("fixtures/starting.json");
const X_SPACE: &[u8] = include_bytes!("fixtures/x_space.json");
const CELEBRATION: &[u8] = include_bytes!("fixtures/celebration.json");
const ESCAPED_TITLE: &[u8] = include_bytes!("fixtures/escaped_title.json");
const EVENT_GRADE: &[u8] = include_bytes!("fixtures/event_grade.json");
const STREAM_EDGES: &[u8] = include_bytes!("fixtures/stream_edges.json");
const CELEBRATION_ZERO: &[u8] = include_bytes!("fixtures/celebration_zero.json");
const XSPACE_ZERO: &[u8] = include_bytes!("fixtures/xspace_zero.json");

fn at(text: &str) -> Timestamp {
    Timestamp::parse(text).expect("fixture timestamp")
}

fn assert_bytes(event: &Event, expected: &[u8]) {
    let payload = event.payload();
    assert_eq!(
        String::from_utf8_lossy(&payload.json),
        String::from_utf8_lossy(expected)
    );
}

type Fixture = (&'static str, &'static [u8], &'static str);

const ROUND_TRIPS: [Fixture; 9] = [
    (
        "live",
        LIVE,
        "5f1a8437a8b0fd683eb6ab9b12fa8bc4ccefc1570b5d0584ae3501b5cd8e0fa1",
    ),
    (
        "live_catchup",
        LIVE_CATCHUP,
        "684d2b5944b7d3c70c9ce2b3c5d4df867ee3d4f858b35fa3ee9161b2eb6256ab",
    ),
    (
        "schedule_change",
        SCHEDULE_CHANGE,
        "cb2300dbc9a2884dcb831336b315008495fee45c7d57feaea0b45bb03a352a42",
    ),
    (
        "starting",
        STARTING,
        "06590abd9125b8376488b029e2df45a0aca9d7c4a4d6c24f6a7c06e4155fb7b3",
    ),
    (
        "x_space",
        X_SPACE,
        "b710d83c5391746eaec9791e6c76d595ea78d82c5b676cc04a9c02e729f6c110",
    ),
    (
        "celebration",
        CELEBRATION,
        "53ee1dec4096857074a36d188be0bb7bfb41468d09f5d2dfc9cd62d4e36edebc",
    ),
    (
        "escaped_title",
        ESCAPED_TITLE,
        "ca347050837f141f5f09ea545861b9669a6023450d06b42009b38166065ffb69",
    ),
    (
        "event_grade",
        EVENT_GRADE,
        "c0a4490764e803b0e07ded346eff350e85a2e2906457d12f9a3e1e66c0d93d10",
    ),
    (
        "stream_edges",
        STREAM_EDGES,
        "270a7291cca5462d0d82ff7f67fb305822c392b93ddfd32f4aa9944ee78557b5",
    ),
];

#[test]
fn go_payloads_round_trip_to_the_same_bytes_and_hash() {
    for (name, json, hash) in ROUND_TRIPS {
        let event = Event::decode(json).unwrap_or_else(|error| panic!("{name}: {error}"));
        let payload = event.payload();
        assert_eq!(
            String::from_utf8_lossy(&payload.json),
            String::from_utf8_lossy(json),
            "{name}"
        );
        assert_eq!(payload.hash, hash, "{name}");
    }
}

fn pekora() -> Channel {
    Channel {
        id: "UCx".to_owned(),
        name: "페코라".to_owned(),
        english_name: "Pekora".to_owned(),
        photo: "https://p/x.jpg".to_owned(),
        org: "Hololive".to_owned(),
        ..Channel::default()
    }
}

#[test]
fn a_fully_populated_broadcast_matches_go() {
    let stream = Stream {
        id: "vid1".to_owned(),
        title: "방송 <제목> & \"인용\"".to_owned(),
        channel_id: "UCx".to_owned(),
        channel_name: "페코라".to_owned(),
        status: "upcoming".to_owned(),
        start_scheduled: Some(at("2026-05-12T03:00:42.5Z")),
        start_actual: None,
        duration: Some(3600),
        thumbnail: "https://t/1.jpg".to_owned(),
        link: "https://youtu.be/vid1".to_owned(),
        topic_id: "minecraft".to_owned(),
        channel: Some(pekora()),
        is_premiere: true,
        collabo_talent_names: vec!["a".to_owned(), "b".to_owned()],
    };
    let event = Event::Broadcast(Box::new(Broadcast {
        channel: Some(pekora()),
        stream: Some(stream),
        minutes_until: 5,
        ..Broadcast::default()
    }));
    assert_bytes(&event, LIVE);
}

#[test]
fn empty_optional_stream_fields_are_omitted_and_control_characters_escaped_like_go() {
    let channel = Channel {
        id: "UCx".to_owned(),
        name: "n".to_owned(),
        ..Channel::default()
    };
    let stream = Stream {
        id: "v".to_owned(),
        title: "a\u{1}b\u{8}c\u{c}d\u{7f}e\tf\ng\rh\u{2029}i\\j/k\u{0}l".to_owned(),
        channel_id: "UCx".to_owned(),
        channel_name: "c".to_owned(),
        status: "upcoming".to_owned(),
        start_scheduled: Some(at("2026-05-12T03:00:00.123456789+05:30")),
        start_actual: Some(at("2026-05-12T03:00:00-03:30")),
        duration: Some(0),
        channel: Some(channel.clone()),
        ..Stream::default()
    };
    let event = Event::Broadcast(Box::new(Broadcast {
        channel: Some(channel),
        stream: Some(stream),
        minutes_until: -2,
        ..Broadcast::default()
    }));
    assert_bytes(&event, STREAM_EDGES);
}

#[test]
fn source_events_match_go() {
    let celebration = Celebration {
        kind: CelebrationKind::Anniversary,
        member_id: 101,
        member_name: "Test".to_owned(),
        channel_id: "UC_test".to_owned(),
        photo: "https://p/m.jpg".to_owned(),
        ordinal: 3,
        years: 3,
        date: "2026-05-26".to_owned(),
    };
    assert_bytes(&Event::Celebration(celebration), CELEBRATION);
    let space = XSpace {
        space_id: "1abcDEF".to_owned(),
        creator_id: "123".to_owned(),
        channel_id: "UC_test".to_owned(),
        title: "이야기".to_owned(),
        started_at: at("2026-05-12T03:01:00+09:00"),
    };
    assert_bytes(&Event::XSpace(space), X_SPACE);
    let grade = EventGrade {
        request_id: 77,
        region: Region::Jp,
        score: 91,
        outcome: Outcome::Top(10),
    };
    assert_bytes(&Event::EventGrade(grade), EVENT_GRADE);
}

#[test]
fn zero_source_fields_encode_like_go_but_do_not_decode() {
    let celebration = Celebration {
        kind: CelebrationKind::Birthday,
        member_id: 0,
        member_name: "m".to_owned(),
        channel_id: "UCy".to_owned(),
        photo: String::new(),
        ordinal: 0,
        years: 0,
        date: "2026-01-02".to_owned(),
    };
    assert_bytes(&Event::Celebration(celebration), CELEBRATION_ZERO);
    let space = XSpace {
        space_id: "1a".to_owned(),
        creator_id: "1".to_owned(),
        channel_id: "UCz".to_owned(),
        title: String::new(),
        started_at: Timestamp::default(),
    };
    assert_bytes(&Event::XSpace(space), XSPACE_ZERO);
    assert!(Event::decode(CELEBRATION_ZERO).is_err());
    assert!(Event::decode(XSPACE_ZERO).is_err());
}

#[test]
fn payloads_whose_source_and_alarm_type_disagree_are_rejected() {
    for json in [
        r#"{"notification":{"alarm_type":"BIRTHDAY","channel":null,"stream":null,"minutes_until":0},"version":1}"#,
        r#"{"notification":{"channel":null,"stream":null,"minutes_until":0},"version":1}"#,
        r#"{"notification":{"alarm_type":"LIVE","channel":{"id":"UCx","name":""},"stream":null,"minutes_until":0},"source_kind":"x_space","x_space":{"space_id":"1a","creator_id":"1","channel_id":"UCz","title":"","started_at":"2026-05-12T03:00:00Z"},"version":1}"#,
        r#"{"notification":{"alarm_type":"EVENT_GRADE","channel":null,"stream":null,"minutes_until":0},"source_kind":"event_grade","event_grade":{"request_id":1,"region":"kr","score":1,"outcome":"top1"},"version":1}"#,
        r#"{"notification":{"alarm_type":"COMMUNITY","channel":null,"stream":null,"minutes_until":0},"version":1}"#,
    ] {
        assert!(Event::decode(json.as_bytes()).is_err(), "{json}");
    }
}

#[test]
fn outcomes_accept_only_canonical_ranks() {
    for (text, outcome) in [
        ("top1", Some(Outcome::Top(1))),
        ("top2147483647", Some(Outcome::Top(2_147_483_647))),
        ("outside", Some(Outcome::Outside)),
        ("boundary", Some(Outcome::Boundary)),
        ("unavailable", Some(Outcome::Unavailable)),
        ("top0", None),
        ("top010", None),
        ("top+5", None),
        ("top2147483648", None),
        ("top", None),
        ("Top1", None),
    ] {
        assert_eq!(text.parse::<Outcome>().ok(), outcome, "{text}");
    }
}

#[test]
fn delivery_context_omits_empty_users_like_go() {
    let users = DeliveryContext {
        users: vec!["u1".to_owned(), "u2".to_owned()],
    };
    assert_eq!(
        serde_json::to_string(&users).expect("encode"),
        r#"{"users":["u1","u2"]}"#
    );
    assert_eq!(
        serde_json::to_string(&DeliveryContext::default()).expect("encode"),
        "{}"
    );
}
