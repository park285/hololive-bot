use std::sync::Arc;

use super::server::{Reply, serve};
use crate::holodex::live::map_live_status;
use crate::holodex::{Channel, Client, Config, Stream};
use crate::rfc3339::Timestamp;
use crate::secret::Secret;

const BODY: &str = r#"[
  {"id":"live1","title":"Holo","channel_id":"UCholo","status":"live",
   "start_scheduled":"2026-12-05T10:00:00Z","start_actual":"2026-12-05T10:01:02.5+09:00",
   "duration":0,"live_viewers":1234,"topic_id":"singing",
   "channel":{"id":"UCholo","name":"Holo Member","org":"Hololive","photo":"p"}},
  {"id":"nochannel","title":"Missing","status":"live"},
  {"id":"fromchannel","title":"Nested","status":"upcoming","start_scheduled":"not a time",
   "thumbnail":"","link":"https://example.test/watch",
   "channel":{"id":"UCnested","name":"Nested","org":"VSpo"}},
  {"id":"stars","title":"Stars","channel_id":"UCstars","status":"live",
   "channel":{"id":"UCstars","name":"Star","suborg":"z HoloStars","org":"Hololive"}},
  {"id":"other","title":"Other","channel_id":"UCother","status":"live",
   "channel":{"id":"UCother","name":"Other","org":"Nijisanji"}},
  {"id":"indie1","title":"Indie","channel_id":"UCrV1Hf5r8P148idjoSfrGEQ","status":"live"},
  {"id":"indie2","title":"Override","channel_id":"UCt30jJgChL8qeT9VPadidSw","status":"live",
   "channel":{"id":"UCt30jJgChL8qeT9VPadidSw","name":"Override","org":"Somewhere"}},
  {"id":"indie3","title":"Unrequested","channel_id":"UCxsZ6NCzjU_t4YSxQLBcM5A","status":"live"}
]"#;

fn requested() -> Vec<String> {
    [
        "UCholo",
        "UCnested",
        "UCrV1Hf5r8P148idjoSfrGEQ",
        "UCt30jJgChL8qeT9VPadidSw",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn channel(id: &str, name: &str, org: &str) -> Channel {
    Channel {
        id: id.to_owned(),
        name: name.to_owned(),
        org: Some(org.to_owned()),
        ..Channel::default()
    }
}

#[test]
fn live_status_maps_and_filters_streams_like_go() {
    let streams = map_live_status(&requested(), BODY.as_bytes()).expect("mapped");
    let ids: Vec<&str> = streams.iter().map(|stream| stream.id.as_str()).collect();

    assert_eq!(ids, ["live1", "fromchannel", "indie1", "indie2"]);
    assert_eq!(
        streams[0],
        Stream {
            id: "live1".to_owned(),
            title: "Holo".to_owned(),
            channel_id: "UCholo".to_owned(),
            channel_name: "Holo Member".to_owned(),
            status: "live".to_owned(),
            start_scheduled: Timestamp::parse("2026-12-05T10:00:00Z"),
            start_actual: Timestamp::parse("2026-12-05T10:01:02.5+09:00"),
            duration: Some(0),
            thumbnail: "https://i.ytimg.com/vi/live1/mqdefault.jpg".to_owned(),
            link: "https://www.youtube.com/watch?v=live1".to_owned(),
            topic_id: Some("singing".to_owned()),
            viewer_count: Some(1234),
            channel: Some(Channel {
                photo: Some("p".to_owned()),
                ..channel("UCholo", "Holo Member", "Hololive")
            }),
        }
    );
    assert!(streams[0].start_actual.is_some());
}

#[test]
fn live_status_fills_defaults_and_hydrates_independent_channels() {
    let streams = map_live_status(&requested(), BODY.as_bytes()).expect("mapped");

    assert_eq!(streams[1].channel_id, "UCnested");
    assert_eq!(streams[1].start_scheduled, None);
    assert_eq!(
        streams[1].thumbnail,
        "https://i.ytimg.com/vi/fromchannel/mqdefault.jpg"
    );
    assert_eq!(streams[1].link, "https://example.test/watch");
    assert_eq!(
        streams[2].channel,
        Some(channel("UCrV1Hf5r8P148idjoSfrGEQ", "", "Independents"))
    );
    assert_eq!(
        streams[3].channel,
        Some(channel("UCt30jJgChL8qeT9VPadidSw", "Override", "Hololive"))
    );
}

#[test]
fn live_status_rejects_bodies_go_json_v2_rejects() {
    for body in [
        r#"{"id":"x"}"#,
        r#"[{"id":"x","id":"y"}]"#,
        r#"[{"id":"x","duration":1.5}]"#,
        "[",
    ] {
        assert!(
            map_live_status(&requested(), body.as_bytes()).is_err(),
            "{body}"
        );
    }
    assert_eq!(
        map_live_status(&requested(), b"null").expect("null").len(),
        0
    );
}

#[tokio::test]
async fn live_status_without_channels_sends_no_request() {
    let server = serve(&[b"h2"], Arc::new(|_, _| Reply::json("[]"))).await;
    let mut config = Config {
        base_url: server.base_url.clone(),
        ..Config::default()
    };
    config.distributed.enabled = false;
    let client =
        Client::new(config, &Secret::new("key"), server.client_tls(), None).expect("client");

    let streams = client.live_status(&[]).await.expect("empty");
    let fetched = client.live_status(&requested()).await.expect("fetched");

    assert_eq!(streams, []);
    assert_eq!(fetched, []);
    assert_eq!(server.seen().len(), 1);
}
