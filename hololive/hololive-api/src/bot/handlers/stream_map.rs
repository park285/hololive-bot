use std::collections::HashMap;
use std::hash::BuildHasher;

use hololive_shared::holodex;
use hololive_shared::rfc3339::Timestamp;

use crate::bot::{collabmembers, formatter, livequery};

pub fn live_collab_videos(items: &[livequery::Item]) -> Vec<collabmembers::Video> {
    items
        .iter()
        .map(|item| collabmembers::Video {
            id: item.video_id.clone(),
            host_channel_id: item.channel_id.clone(),
        })
        .collect()
}

pub fn collab_videos(streams: &[holodex::Stream]) -> Vec<collabmembers::Video> {
    streams
        .iter()
        .map(|stream| collabmembers::Video {
            id: stream.id.clone(),
            host_channel_id: stream.channel_id.clone(),
        })
        .collect()
}

pub fn to_formatter_streams<S1: BuildHasher, S2: BuildHasher>(
    streams: &[holodex::Stream],
    display_names: &HashMap<String, String, S1>,
    collabs: &HashMap<String, Vec<String>, S2>,
) -> Vec<formatter::Stream> {
    streams
        .iter()
        .map(|stream| {
            let channel_name = display_names
                .get(&stream.channel_id)
                .filter(|name| !name.is_empty())
                .cloned()
                .unwrap_or_else(|| fallback_channel_name(stream));
            let org = stream
                .channel
                .as_ref()
                .and_then(|channel| channel.org.clone())
                .unwrap_or_default();
            formatter::Stream {
                id: stream.id.clone(),
                channel_id: stream.channel_id.clone(),
                channel_name,
                title: stream.title.clone(),
                link: stream.link.clone(),
                is_live: stream.status == "live",
                start_scheduled: stream.start_scheduled.map(Timestamp::get),
                start_actual: stream.start_actual.map(Timestamp::get),
                org,
                collabo_talent_names: collabs.get(&stream.id).cloned().unwrap_or_default(),
            }
        })
        .collect()
}

fn fallback_channel_name(stream: &holodex::Stream) -> String {
    if !stream.channel_name.is_empty() {
        return stream.channel_name.clone();
    }
    stream
        .channel
        .as_ref()
        .map_or_default(|channel| channel.name.clone())
}
