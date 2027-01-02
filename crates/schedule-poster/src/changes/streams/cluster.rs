use std::collections::{HashMap, HashSet};

use hololive_api_shared::scheduleposter::{JST, OFFICIAL_POST_HEAD, OfficialStream};
use time::{OffsetDateTime, PrimitiveDateTime, Time};

use super::StreamCast;
use crate::changes::ENTRY_HEAD;
use crate::collab::{
    CHANGE_POV_WINDOW, SAME_SLOT_WINDOW, is_free_chat_text, normalize_inline, shares_other_member,
    title_signals_multi_pov, topics_differ,
};
use crate::dates::parse_date;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryRole {
    Guest,
    Host,
}

impl EntryRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Guest => "a guest",
            Self::Host => "the host",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "a guest" => Some(Self::Guest),
            "the host" => Some(Self::Host),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedEntry<'a> {
    pub role: EntryRole,
    pub start: &'a str,
    pub starts_at: Option<OffsetDateTime>,
    pub title: &'a str,
    pub channel: Option<&'a str>,
    pub with: Vec<&'a str>,
}

pub fn parse_jst_clock(text: &str) -> Option<OffsetDateTime> {
    let (day, clock) = text.split_once(' ')?;
    let day = parse_date(day)?;
    let (hour, minute) = clock.split_once(':')?;
    let time = Time::from_hms(hour.parse().ok()?, minute.parse().ok()?, 0).ok()?;
    Some(PrimitiveDateTime::new(day, time).assume_offset(JST))
}

pub fn parse_entry(block: &str) -> Option<ParsedEntry<'_>> {
    let mut lines = block.lines();
    let role = EntryRole::parse(lines.next()?.strip_prefix(ENTRY_HEAD)?.strip_suffix("):")?)?;
    let start = lines
        .next()?
        .strip_prefix("Start: ")?
        .strip_suffix(" JST")?;
    let title = lines.next()?.strip_prefix("Title: ")?;
    let mut channel = None;
    let mut with = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some(value) = line.strip_prefix("Channel: ") {
            channel = Some(value);
        } else if let Some(value) = line.strip_prefix("With: ") {
            with = value
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .collect();
        }
    }
    Some(ParsedEntry {
        role,
        start,
        starts_at: parse_jst_clock(start),
        title,
        channel,
        with,
    })
}

pub fn official_video_id(body: &str) -> Option<&str> {
    let id = body
        .strip_prefix(OFFICIAL_POST_HEAD)?
        .lines()
        .next()?
        .strip_prefix("https://www.youtube.com/watch?v=")?;
    let valid = id.len() == 11
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    valid.then_some(id)
}

pub fn entry_body_lines(entry: &str) -> String {
    entry
        .lines()
        .filter(|line| {
            line.starts_with("Title: ")
                || line.starts_with("Channel: ")
                || line.starts_with("With: ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn semantic_entry_eq(
    left: &ParsedEntry<'_>,
    right: &ParsedEntry<'_>,
    target_channel: &str,
    cast: &StreamCast<'_>,
) -> bool {
    left.role == right.role
        && left.start == right.start
        && normalize_inline(left.title) == normalize_inline(right.title)
        && left.channel.map(normalize_inline) == right.channel.map(normalize_inline)
        && cast.cast_key_set(&left.with, left.channel, target_channel)
            == cast.cast_key_set(&right.with, right.channel, target_channel)
}

pub struct StreamCluster<'a> {
    pub streams: Vec<&'a OfficialStream>,
    pub target_hosts: bool,
    pub starts_at: OffsetDateTime,
    pub host_channels: Vec<String>,
    pub participant_channels: Vec<String>,
    pub external_guests: Vec<String>,
    pub topic_id: String,
    pub multi_pov: bool,
}

impl<'a> StreamCluster<'a> {
    fn from_stream(
        stream: &'a OfficialStream,
        target_channel: &str,
        cast: &StreamCast<'_>,
    ) -> Self {
        let mut cluster = Self {
            streams: Vec::new(),
            target_hosts: false,
            starts_at: stream.starts_at,
            host_channels: Vec::new(),
            participant_channels: vec![target_channel.to_owned()],
            external_guests: Vec::new(),
            topic_id: String::new(),
            multi_pov: false,
        };
        cluster.absorb(stream, target_channel, cast);
        cluster
    }

    fn absorb(&mut self, stream: &'a OfficialStream, target_channel: &str, cast: &StreamCast<'_>) {
        self.streams.push(stream);
        if stream.channel_id == target_channel {
            self.target_hosts = true;
        }
        if !stream.channel_id.is_empty() && !self.host_channels.contains(&stream.channel_id) {
            self.host_channels.push(stream.channel_id.clone());
        }
        if self.topic_id.is_empty() && !stream.topic_id.is_empty() {
            self.topic_id.clone_from(&stream.topic_id);
        }
        if !stream.channel_id.is_empty() && !self.participant_channels.contains(&stream.channel_id)
        {
            self.participant_channels.push(stream.channel_id.clone());
        }
        let mut external_keys: HashSet<String> = self
            .external_guests
            .iter()
            .map(|name| normalize_inline(name).to_lowercase())
            .collect();
        for guest in &stream.guests {
            let resolved = cast.resolve(guest);
            if resolved.is_empty() {
                let normalized = normalize_inline(guest);
                let key = normalized.to_lowercase();
                if !key.is_empty() && external_keys.insert(key) {
                    self.external_guests.push(normalized);
                }
            } else if !self.participant_channels.iter().any(|ch| ch == resolved) {
                self.participant_channels.push(resolved.to_owned());
            }
        }
        self.participant_channels.sort_unstable();
        self.external_guests
            .sort_unstable_by_key(|name| name.to_lowercase());
        self.multi_pov = self.target_hosts
            || self.host_channels.len() > 1
            || self
                .streams
                .iter()
                .any(|item| title_signals_multi_pov(&item.title));
    }

    pub fn primary_guest_stream(&self, target_channel: &str) -> Option<&'a OfficialStream> {
        self.streams
            .iter()
            .copied()
            .filter(|stream| stream.channel_id != target_channel)
            .min_by(|a, b| {
                a.starts_at
                    .cmp(&b.starts_at)
                    .then_with(|| a.video_id.cmp(&b.video_id))
            })
    }

    pub fn stream_by_video(&self, video_id: &str) -> Option<&'a OfficialStream> {
        self.streams
            .iter()
            .copied()
            .find(|stream| stream.video_id == video_id)
    }

    pub fn single_host(&self) -> Option<&str> {
        (!self.multi_pov)
            .then(|| self.host_channels.first().map(String::as_str))
            .flatten()
    }

    pub fn matches_parsed(
        &self,
        parsed: &ParsedEntry<'_>,
        target_channel: &str,
        cast: &StreamCast<'_>,
    ) -> bool {
        let Some(starts_at) = parsed.starts_at else {
            return false;
        };
        let delta = (self.starts_at - starts_at).abs();
        if delta > CHANGE_POV_WINDOW {
            return false;
        }
        if delta <= SAME_SLOT_WINDOW {
            return true;
        }
        let parsed_channels = cast.resolved_channels(&parsed.with, parsed.channel, target_channel);
        shares_other_member(&self.participant_channels, &parsed_channels, target_channel)
    }
}

fn stream_channels(
    stream: &OfficialStream,
    target_channel: &str,
    cast: &StreamCast<'_>,
) -> Vec<String> {
    let mut channels = vec![target_channel.to_owned()];
    if !stream.channel_id.is_empty() && !channels.contains(&stream.channel_id) {
        channels.push(stream.channel_id.clone());
    }
    for guest in &stream.guests {
        let resolved = cast.resolve(guest);
        if !resolved.is_empty() && !channels.iter().any(|ch| ch == resolved) {
            channels.push(resolved.to_owned());
        }
    }
    channels
}

fn same_cluster_pov(
    cluster: &StreamCluster<'_>,
    stream: &OfficialStream,
    channels: &[String],
    target_channel: &str,
) -> bool {
    let delta = (cluster.starts_at - stream.starts_at).abs();
    if delta > CHANGE_POV_WINDOW || topics_differ(&cluster.topic_id, &stream.topic_id) {
        return false;
    }
    delta <= SAME_SLOT_WINDOW
        || shares_other_member(&cluster.participant_channels, channels, target_channel)
}

pub fn build_clusters<'a>(
    streams: &'a HashMap<String, OfficialStream>,
    target_channel: &str,
    cast: &StreamCast<'_>,
    now: OffsetDateTime,
    until: OffsetDateTime,
) -> Vec<StreamCluster<'a>> {
    let mut candidates: Vec<&'a OfficialStream> = streams
        .values()
        .filter(|stream| {
            stream.starts_at > now
                && stream.starts_at < until
                && !is_free_chat_text(&stream.topic_id, &stream.title)
                && cast.joins(stream, target_channel)
        })
        .collect();
    candidates.sort_unstable_by(|a, b| {
        (a.channel_id != target_channel)
            .cmp(&(b.channel_id != target_channel))
            .then_with(|| a.starts_at.cmp(&b.starts_at))
            .then_with(|| a.video_id.cmp(&b.video_id))
    });
    let mut clusters: Vec<StreamCluster<'a>> = Vec::new();
    for stream in candidates {
        let channels = stream_channels(stream, target_channel, cast);
        let best = clusters
            .iter()
            .enumerate()
            .filter(|(_, cluster)| same_cluster_pov(cluster, stream, &channels, target_channel))
            .min_by_key(|(idx, cluster)| {
                (
                    (cluster.starts_at - stream.starts_at).abs(),
                    cluster.starts_at,
                    *idx,
                )
            })
            .map(|(idx, _)| idx);
        if let Some(idx) = best {
            clusters[idx].absorb(stream, target_channel, cast);
        } else {
            clusters.push(StreamCluster::from_stream(stream, target_channel, cast));
        }
    }
    clusters
}
