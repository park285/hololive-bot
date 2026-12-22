use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;

use crate::fill::Fills;
use crate::live::{cached_streams, decode_streams};
use crate::provider::run_orgs;
use crate::{Channel, Error, InvalidOrg, Org, OrgFailure, SUPPORTED_ORG_PARAMS, Stream};

const GO_RAW: &str = r#"[{"id":"v1","title":"t","channel_id":"UC1","status":"live","start_scheduled":"2024-01-02T03:04:05.000Z","start_actual":"2024-01-02T12:04:05.123+09:00","duration":0,"thumbnail":"","link":null,"topic_id":"singing","live_viewers":12,"channel":{"id":"UC1","name":"N","english_name":"E","photo":"p","org":"Hololive","suborg":"s","group":"g"}},
{"id":"v2","title":"","status":"upcoming","channel":{"id":"UC2","name":""}},
{"id":"v3","title":"x","status":"past"},
{"id":"v4","title":"x","status":"live","channel_id":"UC4","start_scheduled":"bogus","extra":1}]"#;

const GO_STREAMS: &str = r#"[{"id":"v1","title":"t","channel_id":"UC1","channel_name":"N","status":"live","start_scheduled":"2024-01-02T03:04:05Z","start_actual":"2024-01-02T12:04:05.123+09:00","duration":0,"thumbnail":"https://i.ytimg.com/vi/v1/mqdefault.jpg","link":"https://www.youtube.com/watch?v=v1","topic_id":"singing","channel":{"id":"UC1","name":"N","english_name":"E","photo":"p","org":"Hololive","suborg":"s","group":"g"},"viewer_count":12,"is_premiere":false},{"id":"v2","title":"","channel_id":"UC2","channel_name":"","status":"upcoming","thumbnail":"https://i.ytimg.com/vi/v2/mqdefault.jpg","link":"https://www.youtube.com/watch?v=v2","channel":{"id":"UC2","name":""},"is_premiere":false},{"id":"v4","title":"x","channel_id":"UC4","channel_name":"","status":"live","thumbnail":"https://i.ytimg.com/vi/v4/mqdefault.jpg","link":"https://www.youtube.com/watch?v=v4","is_premiere":false}]"#;

#[test]
fn org_parameters_resolve_like_go_aliases() {
    let cases = [
        ("", Ok(Org::Hololive)),
        (" ", Ok(Org::Hololive)),
        ("holo", Ok(Org::Hololive)),
        ("HOLOLIVE", Ok(Org::Hololive)),
        ("hololive!", Ok(Org::Hololive)),
        (" VSpo ", Ok(Org::VSpo)),
        ("stellive", Ok(Org::Stellive)),
        ("indie", Ok(Org::Independents)),
        ("Independents!", Ok(Org::Independents)),
        ("ALL", Ok(Org::All)),
        (" nijisanji ", Err(InvalidOrg("nijisanji".to_owned()))),
        ("holo!!", Err(InvalidOrg("holo!!".to_owned()))),
    ];
    for (text, want) in cases {
        assert_eq!(text.parse::<Org>(), want, "{text:?}");
    }
    assert_eq!(
        InvalidOrg("nijisanji".to_owned()).to_string(),
        "invalid stream org parameter: nijisanji"
    );
    assert_eq!(
        SUPPORTED_ORG_PARAMS,
        ["hololive", "vspo", "stellive", "independents", "all"]
    );
}

#[test]
fn org_cache_keys_and_targets_match_go() {
    let keys: Vec<(String, String)> = [
        Org::Hololive,
        Org::VSpo,
        Org::Stellive,
        Org::Independents,
        Org::All,
    ]
    .map(|org| (org.live_cache_key(), org.upcoming_cache_key(24)))
    .into();
    assert_eq!(
        keys,
        [
            ("live_streams", "upcoming_streams_24"),
            ("live_streams_vspo", "upcoming_streams_vspo_24"),
            ("live_streams_stellive", "upcoming_streams_stellive_24"),
            (
                "live_streams_independents",
                "upcoming_streams_independents_24"
            ),
            ("live_streams_all", "upcoming_streams_all_24"),
        ]
        .map(|(live, upcoming)| (live.to_owned(), upcoming.to_owned()))
    );
    assert_eq!(
        Org::All.targets(),
        [Org::Hololive, Org::VSpo, Org::Stellive, Org::Independents]
    );
    assert_eq!(Org::VSpo.targets(), [Org::VSpo]);
    assert!(Org::Independents.includes(" independents! "));
    assert!(!Org::Independents.includes("Hololive"));
    assert!(Org::All.includes("anything"));
}

#[test]
fn streams_serialize_like_go_domain_streams() {
    let streams = decode_streams(GO_RAW.as_bytes()).expect("decode");

    assert_eq!(serde_json::to_string(&streams).expect("encode"), GO_STREAMS);
}

#[test]
fn null_strings_and_null_bodies_decode_to_zero_values_like_go() {
    let streams = decode_streams(
        br#"[{"id":"v","title":null,"status":null,"channel_id":"U","channel":null}]"#,
    )
    .expect("decode");

    assert_eq!(streams.len(), 1);
    assert_eq!(
        (streams[0].title.as_str(), streams[0].status.as_str()),
        ("", "")
    );
    assert_eq!(decode_streams(b"null").expect("null").len(), 0);
    for rejected in [
        &b"{}"[..],
        br#"[{"id":"v","id":"w","channel_id":"U"}]"#,
        br#"[{"id":"v","duration":1.5,"channel_id":"U"}]"#,
    ] {
        assert!(decode_streams(rejected).is_err());
    }
}

#[test]
fn cached_streams_round_trip_and_decode_null_strings_as_empty() {
    let cached = cached_streams(GO_STREAMS.as_bytes()).expect("cached");
    assert_eq!(serde_json::to_string(&cached).expect("encode"), GO_STREAMS);

    let nulls = cached_streams(
        br#"[{"id":"v","title":null,"channel_id":"U","thumbnail":null,"link":null,"channel":{"id":"U","name":null},"is_premiere":false}]"#,
    )
    .expect("cached");
    assert_eq!(nulls.len(), 1);
    assert_eq!(
        [&nulls[0].title, &nulls[0].thumbnail, &nulls[0].link],
        ["", "", ""]
    );
    assert_eq!(
        nulls[0].channel,
        Some(Channel {
            id: "U".to_owned(),
            ..Channel::default()
        })
    );

    assert_eq!(cached_streams(b"null"), None);
    assert_eq!(cached_streams(br#"[{"id":"v""#), None);
}

fn stream(id: &str) -> Stream {
    decode_streams(format!(r#"[{{"id":"{id}","channel_id":"UC"}}]"#).as_bytes())
        .expect("decode")
        .remove(0)
}

type Outcome = Result<String, (Org, bool)>;

#[tokio::test]
async fn org_fetches_keep_target_order_and_count_panics_as_failures() {
    let targets = [Org::Hololive, Org::VSpo, Org::Stellive, Org::Independents];

    let fetched = run_orgs(&targets, 2, |org| async move {
        match org {
            Org::VSpo => panic!("org fetch panicked"),
            Org::Stellive => Err(Error::Server(http::StatusCode::BAD_GATEWAY)),
            other => Ok(vec![stream(other.name())]),
        }
    })
    .await;

    let summary: Vec<Outcome> = fetched
        .into_iter()
        .map(|outcome| match outcome {
            Ok(streams) => Ok(streams[0].id.clone()),
            Err(OrgFailure::Panicked { org }) => Err((org, true)),
            Err(OrgFailure::Request { org, .. }) => Err((org, false)),
        })
        .collect();
    assert_eq!(
        summary,
        [
            Ok("Hololive".to_owned()),
            Err((Org::VSpo, true)),
            Err((Org::Stellive, false)),
            Ok("Independents".to_owned()),
        ]
    );
}

#[tokio::test]
async fn org_fetches_respect_the_parallelism_limit() {
    let targets = [Org::Hololive, Org::VSpo, Org::Stellive, Org::Independents];
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));

    let fetched = run_orgs(&targets, 2, |_| {
        let active = Arc::clone(&active);
        let peak = Arc::clone(&peak);
        async move {
            let now = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(20)).await;
            active.fetch_sub(1, Ordering::SeqCst);
            Ok(Vec::new())
        }
    })
    .await;

    assert_eq!(fetched.len(), 4);
    assert_eq!(peak.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn fill_slots_serialize_one_key_and_are_released_even_when_waiters_are_dropped() {
    let fills = Fills::default();
    let owner = fills.acquire("live_streams").await;
    let other = fills.acquire("live_streams_vspo").await;
    let waiter =
        tokio::time::timeout(Duration::from_millis(20), fills.acquire("live_streams")).await;

    assert!(waiter.is_err());
    assert_eq!(fills.pending(), 2);
    drop(owner);
    let follower = fills.acquire("live_streams").await;
    drop((follower, other));
    assert_eq!(fills.pending(), 0);
}

#[test]
fn upcoming_selection_uses_the_time_of_filtering() {
    let now = OffsetDateTime::now_utc();
    let at = |offset: Duration, past: bool| {
        Timestamp::new(if past { now - offset } else { now + offset })
    };
    let mut streams: Vec<Stream> = ["delayed", "soon", "later", "started", "unscheduled"]
        .iter()
        .map(|id| Stream {
            status: "upcoming".to_owned(),
            ..stream(id)
        })
        .collect();
    streams[0].start_scheduled = at(Duration::from_hours(1), true);
    streams[1].start_scheduled = at(Duration::from_hours(2), false);
    streams[2].start_scheduled = at(Duration::from_hours(48), false);
    streams[3].start_actual = at(Duration::from_mins(1), true);

    let within = crate::provider::keep_upcoming(streams.clone(), 24);
    let unbounded = crate::provider::keep_upcoming(streams, 0);

    let ids = |streams: Vec<Stream>| {
        streams
            .into_iter()
            .map(|stream| stream.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(within), ["soon", "unscheduled"]);
    assert_eq!(ids(unbounded), ["soon", "later", "unscheduled"]);
}
