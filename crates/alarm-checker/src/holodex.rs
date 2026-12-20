use std::future::Future;

use hololive_alarm_core::payload::{Channel, Stream};

pub trait LiveSource: Send + Sync + 'static {
    fn live_status(
        &self,
        channels: &[String],
    ) -> impl Future<Output = Result<Vec<Stream>, hololive_holodex::Error>> + Send;
}

impl LiveSource for hololive_holodex::Client {
    async fn live_status(
        &self,
        channels: &[String],
    ) -> Result<Vec<Stream>, hololive_holodex::Error> {
        let streams = Self::live_status(self, channels).await?;
        Ok(streams.into_iter().map(stream).collect())
    }
}

fn stream(source: hololive_holodex::Stream) -> Stream {
    Stream {
        id: source.id,
        title: source.title,
        channel_id: source.channel_id,
        channel_name: source.channel_name,
        status: source.status,
        start_scheduled: source.start_scheduled,
        start_actual: source.start_actual,
        duration: source.duration,
        thumbnail: source.thumbnail,
        link: source.link,
        topic_id: source.topic_id.unwrap_or_default(),
        channel: source.channel.map(channel),
        is_premiere: false,
        collabo_talent_names: Vec::new(),
    }
}

fn channel(source: hololive_holodex::Channel) -> Channel {
    Channel {
        id: source.id,
        name: source.name,
        english_name: source.english_name.unwrap_or_default(),
        photo: source.photo.unwrap_or_default(),
        twitter: source.twitter.unwrap_or_default(),
        org: source.org.unwrap_or_default(),
        suborg: source.suborg.unwrap_or_default(),
        group: source.group.unwrap_or_default(),
    }
}
