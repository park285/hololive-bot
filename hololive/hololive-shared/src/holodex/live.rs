use serde::ser::{SerializeStruct, Serializer};
use serde::{Deserialize, Deserializer, Serialize};

use super::{Client, Error};
use crate::rfc3339::Timestamp;
use crate::strictjson;

const USERS_LIVE: &str = "/users/live";
const ORG_INDIE: &str = "Independents";
const ALLOWED_ORGS: [&str; 4] = ["Hololive", "VSpo", "Independents", "Stellive"];
pub(super) const INDIE_CHANNELS: [&str; 3] = [
    "UCrV1Hf5r8P148idjoSfrGEQ",
    "UCxsZ6NCzjU_t4YSxQLBcM5A",
    "UCt30jJgChL8qeT9VPadidSw",
];
const INDIE_ORG_OVERRIDES: [(&str, &str); 1] = [("UCt30jJgChL8qeT9VPadidSw", "Hololive")];
const HOLOSTARS: &str = "HOLOSTARS";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Channel {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub english_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub photo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub twitter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suborg: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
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
    #[serde(deserialize_with = "nullable")]
    id: String,
    #[serde(deserialize_with = "nullable")]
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
    #[serde(deserialize_with = "nullable")]
    id: String,
    #[serde(deserialize_with = "nullable")]
    title: String,
    channel_id: Option<String>,
    #[serde(deserialize_with = "nullable")]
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
    let mut streams = decode_streams(body)?;
    hydrate_requested(&mut streams, channel_ids);
    streams.retain(hololive);
    Ok(streams)
}

pub(super) fn nullable<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Option::<String>::deserialize(deserializer).map(Option::unwrap_or_default)
}

fn decode<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<Vec<T>, Error> {
    strictjson::decode::<Option<Vec<T>>>(body)
        .map(Option::unwrap_or_default)
        .map_err(|error| Error::Decode(error.to_string()))
}

pub(super) fn decode_streams(body: &[u8]) -> Result<Vec<Stream>, Error> {
    Ok(decode::<StreamWire>(body)?
        .into_iter()
        .filter_map(stream)
        .collect())
}

pub(super) fn decode_channels(body: &[u8]) -> Result<Vec<Channel>, Error> {
    Ok(decode::<ChannelWire>(body)?
        .into_iter()
        .map(Channel::from)
        .collect())
}

pub(super) fn hydrate_requested<S: AsRef<str>>(streams: &mut [Stream], requested: &[S]) {
    let indie: Vec<&str> = requested
        .iter()
        .map(AsRef::as_ref)
        .filter(|id| INDIE_CHANNELS.contains(id))
        .collect();
    for stream in streams {
        if indie.contains(&stream.channel_id.as_str()) {
            hydrate_indie(stream);
        }
    }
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
        .and_then(|text| text.parse().ok())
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

pub(super) fn hololive(stream: &Stream) -> bool {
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

#[derive(Default, Deserialize)]
#[serde(default)]
struct StoredWire {
    #[serde(deserialize_with = "nullable")]
    id: String,
    #[serde(deserialize_with = "nullable")]
    title: String,
    #[serde(deserialize_with = "nullable")]
    channel_id: String,
    #[serde(deserialize_with = "nullable")]
    channel_name: String,
    #[serde(deserialize_with = "nullable")]
    status: String,
    start_scheduled: Option<Timestamp>,
    start_actual: Option<Timestamp>,
    duration: Option<i64>,
    thumbnail: Option<String>,
    link: Option<String>,
    topic_id: Option<String>,
    viewer_count: Option<i64>,
    channel: Option<ChannelWire>,
}

impl From<StoredWire> for Stream {
    fn from(wire: StoredWire) -> Self {
        Self {
            id: wire.id,
            title: wire.title,
            channel_id: wire.channel_id,
            channel_name: wire.channel_name,
            status: wire.status,
            start_scheduled: wire.start_scheduled,
            start_actual: wire.start_actual,
            duration: wire.duration,
            thumbnail: wire.thumbnail.unwrap_or_default(),
            link: wire.link.unwrap_or_default(),
            topic_id: wire.topic_id,
            viewer_count: wire.viewer_count,
            channel: wire.channel.map(Channel::from),
        }
    }
}

pub(super) fn cached_streams(body: &[u8]) -> Option<Vec<Stream>> {
    let wires = strictjson::decode::<Option<Vec<StoredWire>>>(body).ok()??;
    Some(wires.into_iter().map(Stream::from).collect())
}

pub(super) fn cached_channels(body: &[u8]) -> Option<Vec<Channel>> {
    let wires = strictjson::decode::<Option<Vec<ChannelWire>>>(body).ok()??;
    Some(wires.into_iter().map(Channel::from).collect())
}

impl Serialize for Stream {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = serializer.serialize_struct("Stream", 14)?;
        out.serialize_field("id", &self.id)?;
        out.serialize_field("title", &self.title)?;
        out.serialize_field("channel_id", &self.channel_id)?;
        out.serialize_field("channel_name", &self.channel_name)?;
        out.serialize_field("status", &self.status)?;
        optional(&mut out, "start_scheduled", self.start_scheduled.as_ref())?;
        optional(&mut out, "start_actual", self.start_actual.as_ref())?;
        optional(&mut out, "duration", self.duration.as_ref())?;
        out.serialize_field("thumbnail", &self.thumbnail)?;
        out.serialize_field("link", &self.link)?;
        optional(&mut out, "topic_id", self.topic_id.as_ref())?;
        optional(&mut out, "channel", self.channel.as_ref())?;
        optional(&mut out, "viewer_count", self.viewer_count.as_ref())?;
        out.serialize_field("is_premiere", &false)?;
        out.end()
    }
}

fn optional<S: SerializeStruct, T: Serialize>(
    out: &mut S,
    key: &'static str,
    value: Option<&T>,
) -> Result<(), S::Error> {
    match value {
        Some(value) => out.serialize_field(key, value),
        None => out.skip_field(key),
    }
}
