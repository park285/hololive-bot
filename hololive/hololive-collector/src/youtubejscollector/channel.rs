use std::time::Instant;

use hololive_shared::contracts::sourceobservation::{
    Completeness, Envelope, LiveSnapshotQueryV1, ObservationKind as Kind,
};

use super::client::ChannelClient;
use super::validation::{live_identity, live_schedules, unavailable_sessions};
use super::{Quality, drift, emit, mapper, page_limits, pagination_of};
use crate::collecterr::CollectError;
use crate::collection::{CollectResult, JobKind, JobRunner, RunInput, with_schedule_observations};
use crate::youtubejs::{ChannelRequest, ChannelResult};

pub struct ChannelMetadataRunner<C> {
    client: C,
}

pub struct ChannelLiveRunner<C> {
    client: C,
}

impl<C> ChannelMetadataRunner<C> {
    pub const fn new(client: C) -> Self {
        Self { client }
    }
}

impl<C> ChannelLiveRunner<C> {
    pub const fn new(client: C) -> Self {
        Self { client }
    }
}

async fn fetch_page<C: ChannelClient>(
    client: &C,
    input: &RunInput,
    mut request: ChannelRequest,
) -> Result<(ChannelResult, Quality), CollectError> {
    request.max_success_response_bytes = page_limits(input).1;
    let live = request.schedule_budget() > 0;
    let result = client.fetch_channel(&request).await?;
    live_identity(input.subject(), &result.live_sessions)?;
    unavailable_sessions(input.subject(), live, &result)?;
    let (completeness, continuity) = pagination_of(result.pagination())?;
    let completeness = if result.unavailable_live_sessions.is_empty() {
        completeness
    } else {
        Completeness::Partial
    };
    Ok((
        result,
        Quality {
            completeness,
            continuity,
        },
    ))
}

impl<C: ChannelClient> JobRunner for ChannelMetadataRunner<C> {
    fn job(&self) -> JobKind {
        JobKind::YoutubejsChannelMetadata
    }

    async fn collect(&self, input: &RunInput) -> Result<CollectResult, CollectError> {
        let started = Instant::now();
        let subject = input.subject();
        let profile_enabled = input.allows(Kind::ChannelProfile, subject)?;
        let photo_enabled = input.allows(Kind::ChannelPhoto, subject)?;
        if !profile_enabled && !photo_enabled {
            return CollectResult::complete_from_envelopes(Vec::new(), started);
        }
        let request = ChannelRequest::metadata(subject);
        let (result, quality) = fetch_page(&self.client, input, request).await?;
        let mut envelopes = Vec::new();
        if let Some(profile) = mapper::channel_profile(subject, result.profile)
            && profile_enabled
        {
            envelopes.push(emit(input, Kind::ChannelProfile, &quality, &profile)?);
        }
        if let Some(photo) = mapper::channel_photo(subject, result.photo)
            && photo_enabled
        {
            envelopes.push(emit(input, Kind::ChannelPhoto, &quality, &photo)?);
        }
        CollectResult::complete_from_envelopes(envelopes, started)
    }
}

impl<C: ChannelClient> JobRunner for ChannelLiveRunner<C> {
    fn job(&self) -> JobKind {
        JobKind::YoutubejsChannelLive
    }

    async fn collect(&self, input: &RunInput) -> Result<CollectResult, CollectError> {
        let started = Instant::now();
        if !input.allows(Kind::LiveSnapshot, input.subject())? {
            return CollectResult::complete_from_envelopes(Vec::new(), started);
        }
        let envelopes = self.snapshot(input).await?.into_iter().collect();
        CollectResult::complete_from_envelopes(envelopes, started)
    }
}

impl<C: ChannelClient> ChannelLiveRunner<C> {
    async fn snapshot(&self, input: &RunInput) -> Result<Option<Envelope>, CollectError> {
        let subject = input.subject();
        let slot = input.lease().scheduled_for;
        let request = ChannelRequest::live(subject, Some(slot));
        let (result, quality) = fetch_page(&self.client, input, request).await?;
        live_schedules(&result.live_sessions, slot)?;
        if result.missing_tab {
            return Ok(None);
        }
        input.require_live_snapshot_metadata_generation()?;
        let query = result
            .live_query
            .clone()
            .filter(|query| proven(query, &result, subject))
            .ok_or_else(|| {
                drift("live query proof does not match helper pagination and restrictions")
            })?;
        let (payload, observed) = mapper::live_snapshot(subject, result.live_sessions, query);
        let envelope = emit(input, Kind::LiveSnapshot, &quality, &payload)?;
        with_schedule_observations(envelope, observed).map(Some)
    }
}

fn proven(query: &LiveSnapshotQueryV1, result: &ChannelResult, subject: &str) -> bool {
    query.channel_id == subject
        && query.page_count == i64::from(result.page_count)
        && query.exhausted == result.exhausted
        && query.access_restricted != result.unavailable_live_sessions.is_empty()
}
