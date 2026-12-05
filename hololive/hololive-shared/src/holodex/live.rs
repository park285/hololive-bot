use serde::Deserialize;

use super::{Client, Error};
use crate::rfc3339::Timestamp;
use crate::strictjson;

const USERS_LIVE: &str = "/users/live";
const ORG_INDIE: &str = "Independents";
const ALLOWED_ORGS: [&str; 4] = ["Hololive", "VSpo", "Independents", "Stellive"];
const INDIE_CHANNELS: [&str; 3] = [
    "UCrV1Hf5r8P148idjoSfrGEQ",
    "UCxsZ6NCzjU_t4YSxQLBcM5A",
    "UCt30jJgChL8qeT9VPadidSw",
];
const INDIE_ORG_OVERRIDES: [(&str, &str); 1] = [("UCt30jJgChL8qeT9VPadidSw", "Hololive")];
const HOLOSTARS: &str = "HOLOSTARS";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub english_name: Option<String>,
    pub photo: Option<String>,
    pub twitter: Option<String>,
    pub org: Option<String>,
    pub suborg: Option<String>,
    pub group: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stream {
    pub id: String,
    pub title: String,
    pub channel_id: String,
    pub channel_name: String,
    pub status: String,
    pub start_scheduled: Option<Timestamp>,
    pub start_actual: Option<Timestamp>,
    pub duration: Option<i64>,
    pub thumbnail: String,
    pub link: String,
    pub topic_id: Option<String>,
    pub viewer_count: Option<i64>,
    pub channel: Option<Channel>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ChannelWire {
    id: String,
    name: String,
    english_name: Option<String>,
    photo: Option<String>,
    twitter: Option<String>,
    org: Option<String>,
    suborg: Option<String>,
    group: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct StreamWire {
    id: String,
    title: String,
    channel_id: Option<String>,
    status: String,
    start_scheduled: Option<String>,
    start_actual: Option<String>,
    duration: Option<i64>,
    link: Option<String>,
    thumbnail: Option<String>,
    topic_id: Option<String>,
    live_viewers: Option<i64>,
    channel: Option<ChannelWire>,
}

impl From<ChannelWire> for Channel {
    fn from(wire: ChannelWire) -> Self {
        Self {
            id: wire.id,
            name: wire.name,
            english_name: wire.english_name,
            photo: wire.photo,
            twitter: wire.twitter,
            org: wire.org,
            suborg: wire.suborg,
            group: wire.group,
        }
    }
}

impl Client {
    pub async fn live_status(&self, channel_ids: &[String]) -> Result<Vec<Stream>, Error> {
        if channel_ids.is_empty() {
            return Ok(Vec::new());
        }
        let channels = channel_ids.join(",");
        let body = self.get(USERS_LIVE, &[("channels", &channels)]).await?;
        let streams = map_live_status(channel_ids, &body)?;
        tracing::debug!(
            requested_channels = channel_ids.len(),
            streams_found = streams.len(),
            "GetChannelsLiveStatus completed"
        );
        Ok(streams)
    }
}

pub(super) fn map_live_status(channel_ids: &[String], body: &[u8]) -> Result<Vec<Stream>, Error> {
    let wires: Vec<StreamWire> =
        strictjson::decode(body).map_err(|error| Error::Decode(error.to_string()))?;
    let indie: Vec<&str> = channel_ids
        .iter()
        .map(String::as_str)
        .filter(|id| INDIE_CHANNELS.contains(id))
        .collect();
    Ok(wires
        .into_iter()
        .filter_map(stream)
        .map(|mut stream| {
            if indie.contains(&stream.channel_id.as_str()) {
                hydrate_indie(&mut stream);
            }
            stream
        })
        .filter(hololive)
        .collect())
}

fn stream(wire: StreamWire) -> Option<Stream> {
    let channel_id = wire.channel_id.filter(|id| !id.is_empty()).or_else(|| {
        wire.channel
            .as_ref()
            .map(|channel| channel.id.clone())
            .filter(|id| !id.is_empty())
    });
    let Some(channel_id) = channel_id else {
        tracing::warn!(stream_id = %wire.id, title = %wire.title, "Stream missing ChannelID - skipping");
        return None;
    };
    let thumbnail = wire
        .thumbnail
        .filter(|thumbnail| !thumbnail.is_empty())
        .unwrap_or_else(|| format!("https://i.ytimg.com/vi/{}/mqdefault.jpg", wire.id));
    let link = wire
        .link
        .filter(|link| !link.is_empty())
        .unwrap_or_else(|| format!("https://www.youtube.com/watch?v={}", wire.id));
    let channel_name = wire
        .channel
        .as_ref()
        .map_or_else(String::new, |channel| channel.name.clone());
    Some(Stream {
        start_scheduled: timestamp(wire.start_scheduled.as_deref()),
        start_actual: timestamp(wire.start_actual.as_deref()),
        id: wire.id,
        title: wire.title,
        channel_id,
        channel_name,
        status: wire.status,
        duration: wire.duration,
        thumbnail,
        link,
        topic_id: wire.topic_id,
        viewer_count: wire.live_viewers,
        channel: wire.channel.map(Channel::from),
    })
}

fn timestamp(text: Option<&str>) -> Option<Timestamp> {
    text.filter(|text| !text.is_empty())
        .and_then(Timestamp::parse)
}

fn hydrate_indie(stream: &mut Stream) {
    let channel = stream.channel.get_or_insert_with(|| Channel {
        id: stream.channel_id.clone(),
        name: stream.channel_name.clone(),
        ..Channel::default()
    });
    if let Some((_, org)) = INDIE_ORG_OVERRIDES
        .iter()
        .find(|(id, _)| *id == stream.channel_id)
    {
        channel.org = Some((*org).to_owned());
    } else if channel.org.as_deref().is_none_or(str::is_empty) {
        channel.org = Some(ORG_INDIE.to_owned());
    }
}

fn hololive(stream: &Stream) -> bool {
    let Some(channel) = &stream.channel else {
        tracing::debug!(id = %stream.id, "Filtered out stream without channel info");
        return false;
    };
    if !channel
        .org
        .as_deref()
        .is_some_and(|org| ALLOWED_ORGS.contains(&org))
    {
        tracing::debug!(channel = %stream.channel_name, org = channel.org.as_deref().unwrap_or_default(), "Filtered out stream from non-allowed org");
        return false;
    }
    if holostars(channel) {
        tracing::debug!(channel = %stream.channel_name, "Filtered out HOLOSTARS stream");
        return false;
    }
    true
}

fn holostars(channel: &Channel) -> bool {
    let named =
        |text: Option<&str>| text.is_some_and(|text| text.to_uppercase().contains(HOLOSTARS));
    named(channel.suborg.as_deref())
        || named(Some(&channel.name))
        || named(channel.english_name.as_deref())
}
