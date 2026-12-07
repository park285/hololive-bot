use super::live::{self, INDIE_CHANNELS};
use super::{Channel, Client, Error, Org, Stream};

const LIVE: &str = "/live";
const USERS_LIVE: &str = "/users/live";
const CHANNELS: &str = "/channels";
pub(super) const STREAM_LIST_LIMIT: usize = 50;
const MAX_UPCOMING_HOURS: u32 = 168;
const CHANNEL_PAGE: usize = 50;
const MAX_PAGINATION_OFFSET: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Live,
    Upcoming { hours: u32 },
}

impl Status {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Upcoming { .. } => "upcoming",
        }
    }
}

impl Client {
    pub(super) async fn org_streams(&self, org: Org, status: Status) -> Result<Vec<Stream>, Error> {
        if org == Org::Independents {
            return self.independent_streams().await;
        }
        let limit = STREAM_LIST_LIMIT.to_string();
        let body = match status {
            Status::Live => {
                let query = [
                    ("limit", limit.as_str()),
                    ("org", org.name()),
                    ("status", "live"),
                    ("type", "stream"),
                ];
                self.get(LIVE, &query).await?
            }
            Status::Upcoming { hours } => {
                let max = hours.min(MAX_UPCOMING_HOURS).to_string();
                let query = [
                    ("limit", limit.as_str()),
                    ("max_upcoming_hours", max.as_str()),
                    ("order", "asc"),
                    ("org", org.name()),
                    ("sort", "start_scheduled"),
                    ("status", "upcoming"),
                    ("type", "stream"),
                ];
                self.get(LIVE, &query).await?
            }
        };
        Ok(limited(live::decode_streams(&body)?))
    }

    pub(super) async fn channel_schedule(
        &self,
        channel_id: &str,
        hours: u32,
        include_live: bool,
    ) -> Result<Vec<Stream>, Error> {
        let status = if include_live {
            "live,upcoming"
        } else {
            "upcoming"
        };
        let max = hours.to_string();
        let query = [
            ("channel_id", channel_id),
            ("max_upcoming_hours", max.as_str()),
            ("status", status),
            ("type", "stream"),
        ];
        let body = self.get(LIVE, &query).await?;
        live::decode_streams(&body)
    }

    async fn independent_streams(&self) -> Result<Vec<Stream>, Error> {
        let channels = INDIE_CHANNELS.join(",");
        let body = self.get(USERS_LIVE, &[("channels", &channels)]).await?;
        let mut streams = limited(live::decode_streams(&body)?);
        live::hydrate_requested(&mut streams, &INDIE_CHANNELS);
        Ok(streams)
    }

    pub async fn hololive_channels(&self) -> Result<Vec<Channel>, Error> {
        let mut channels = Vec::new();
        let mut offset = 0;
        loop {
            let (page, raw) = self.channel_page(offset).await?;
            channels.extend(page);
            if raw < CHANNEL_PAGE {
                break;
            }
            offset += CHANNEL_PAGE;
            if offset >= MAX_PAGINATION_OFFSET {
                tracing::warn!(offset, "Pagination limit reached");
                break;
            }
        }
        tracing::debug!(total = channels.len(), "Fetched all Hololive channels");
        Ok(channels)
    }

    async fn channel_page(&self, offset: usize) -> Result<(Vec<Channel>, usize), Error> {
        let limit = CHANNEL_PAGE.to_string();
        let offset = offset.to_string();
        let query = [
            ("limit", limit.as_str()),
            ("offset", offset.as_str()),
            ("org", Org::Hololive.name()),
            ("type", "vtuber"),
        ];
        let body = self.get(CHANNELS, &query).await?;
        let channels = live::decode_channels(&body)?;
        let raw = channels.len();
        Ok((channels, raw))
    }
}

pub(super) fn limited(mut streams: Vec<Stream>) -> Vec<Stream> {
    streams.truncate(STREAM_LIST_LIMIT);
    streams
}
