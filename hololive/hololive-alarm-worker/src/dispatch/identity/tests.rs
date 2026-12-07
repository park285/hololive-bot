use super::{dedupe_key, outbox_request_id, send_units};
use crate::dispatch::payload::{Broadcast, Event, Stream};

const LIVE: &[u8] = include_bytes!("../payload/fixtures/live.json");
const LIVE_CATCHUP: &[u8] = include_bytes!("../payload/fixtures/live_catchup.json");
const SCHEDULE_CHANGE: &[u8] = include_bytes!("../payload/fixtures/schedule_change.json");
const STARTING: &[u8] = include_bytes!("../payload/fixtures/starting.json");
const X_SPACE: &[u8] = include_bytes!("../payload/fixtures/x_space.json");
const CELEBRATION: &[u8] = include_bytes!("../payload/fixtures/celebration.json");
const EVENT_GRADE: &[u8] = include_bytes!("../payload/fixtures/event_grade.json");

struct Vector {
    json: &'static [u8],
    room: &'static str,
    event_key: &'static str,
    category: &'static str,
    group: &'static str,
}

const VECTORS: [Vector; 7] = [
    Vector {
        json: LIVE,
        room: "room 1",
        event_key: "live:UCx:vid1:1778554800:5:LIVE",
        category: "5",
        group: "33a21b451d39efef82dc8ae1ad153b6f07b9edee1cbf3a39a114564d40233474",
    },
    Vector {
        json: LIVE_CATCHUP,
        room: "room 1",
        event_key: "live:UCx:vid2:0:live_catchup:LIVE",
        category: "live_catchup",
        group: "849f1aef38497b558e268f3f5d8d0c996ab0d3d9f73b7109cca81a6378a848b6",
    },
    Vector {
        json: SCHEDULE_CHANGE,
        room: "room 1",
        event_key: "schedule:UCx:vid4:2026-05-12T02:00:00Z:1778554800:30:LIVE",
        category: "30",
        group: "ad6e9922cb593d3809dc5bb16beef927e66626668c9db4f32f3158f451d1c6ec",
    },
    Vector {
        json: STARTING,
        room: "room 2",
        event_key: "live:UCx:vid3:1778554800:0:LIVE",
        category: "0",
        group: "1089048a29954b27dc68edae11d89c3f809e576473e4a02782eddf6c126d80b4",
    },
    Vector {
        json: X_SPACE,
        room: "room 1",
        event_key: "x-space:start:1abcDEF",
        category: "x_space",
        group: "aff3cc8755e582b1657a5866af67d5cd7ed64c9fcf7f88cdceb3bef1aca382ed",
    },
    Vector {
        json: CELEBRATION,
        room: "room 1",
        event_key: "celebration:anniversary:member-101:2026-05-26",
        category: "celebration",
        group: "766c672197a26ca55d9428fc6a5465f0ed650046d9957577a6f54b1662e58963",
    },
    Vector {
        json: EVENT_GRADE,
        room: "room 1",
        event_key: "event-grade:77",
        category: "event_grade",
        group: "04a511efb5e0cd68c8802088e2f5b942fdeea629f4f4d0e80d4011a9bf6b0a18",
    },
];

#[test]
fn ledger_identity_matches_go_vectors() {
    for vector in VECTORS {
        let event = Event::decode(vector.json).expect("fixture decodes");
        let key = event.key();
        assert_eq!(key, vector.event_key);
        assert_eq!(
            dedupe_key(vector.room, &key),
            format!("v2:room:{}:event:{}", vector.room, vector.event_key)
        );
        assert_eq!(event.category(), vector.category, "{key}");
        assert_eq!(
            event.group_key(vector.room),
            format!("alarm-group-v1:{}", vector.group),
            "{key}"
        );
    }
}

#[test]
fn oversized_keys_fall_back_to_digests_like_go() {
    let event = Event::Broadcast(Box::new(Broadcast {
        channel: None,
        stream: Some(Stream {
            id: "s".repeat(600),
            channel_id: "UCx".to_owned(),
            start_scheduled: "2026-05-12T03:00:42.5Z"
                .parse::<hololive_shared::rfc3339::Timestamp>()
                .ok(),
            ..Stream::default()
        }),
        minutes_until: 5,
        ..Broadcast::default()
    }));
    assert_eq!(
        event.key(),
        "event_sha:36f4a084d8c9b03a67e20a55503d69709c46849766d29993f4e072aa956aa27d"
    );
    let room = "r".repeat(760);
    assert_eq!(
        dedupe_key(&room, "live:UCx:vid1:0:5:LIVE"),
        format!(
            "v2:room:{room}:event_sha:fabc3eb3bbbeb0b629532ad1ea88ba6f3af880e3a5d9ee0ead2248f806625e5c"
        )
    );
}

type Unit<'a> = (Vec<&'a str>, &'a str, &'a str);

#[test]
fn send_units_chunk_each_group_in_dedupe_order_like_go() {
    let names: Vec<String> = (0..12).rev().map(|index| format!("d{index:02}")).collect();
    let mut deliveries: Vec<(&str, &str)> = names
        .iter()
        .map(|name| ("group-a", name.as_str()))
        .collect();
    deliveries.push(("group-b", "only"));
    let units = send_units(&deliveries);
    let summary: Vec<Unit<'_>> = units
        .iter()
        .map(|unit| {
            let members = unit
                .members
                .iter()
                .map(|&member| deliveries[member].1)
                .collect();
            (members, unit.key.as_str(), unit.client_request_id.as_str())
        })
        .collect();
    assert_eq!(
        summary,
        [
            (
                vec![
                    "d00", "d01", "d02", "d03", "d04", "d05", "d06", "d07", "d08", "d09"
                ],
                "bafb153f1f612da5ea00cc5f9a13714a15229bfc508771c417f3f4b77e1c3b04",
                "hololive-alarm:bafb153f1f612da5ea00cc5f9a13714a",
            ),
            (
                vec!["d10", "d11"],
                "e0affec59a2f07f531b457c83ac63f5cfe80379b71669033cc76cc1ce53c2007",
                "hololive-alarm:e0affec59a2f07f531b457c83ac63f5c",
            ),
            (
                vec!["only"],
                "fd22ef84b440c3a63c97ae48946ca03f8533a9edd1816773fb30d4ac731e6980",
                "hololive-alarm:fd22ef84b440c3a63c97ae48946ca03f",
            ),
        ]
    );
}

#[test]
fn outbox_request_ids_trim_and_keep_caller_order_like_go() {
    assert_eq!(
        outbox_request_id(" room 1 ", &["k2", " k1 "]),
        "hololive-outbox:6b14dd9d2c8eaf7d219725cb9a468204"
    );
    assert_eq!(
        outbox_request_id("room", &["only"]),
        "hololive-outbox:07a84246e93f0ad89f60c393bc44c3f3"
    );
}
