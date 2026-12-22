#[cfg(test)]
mod tests;

mod mapper;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use hololive_model::contracts::sourceobservation::{
    Completeness, Continuity, Envelope, ObservationKind as Kind, Provider,
};
use hololive_shared::secret::Secret;
use hololive_shared::useragent::KAKAOTALK_ANDROID;
use http::header::{ACCEPT, USER_AGENT};
use http::{HeaderMap, HeaderName, HeaderValue};
use reqwest::Url;
use serde::Serialize;

use hololive_collector_core::collecterr::{CollectError, configuration};
use hololive_collector_core::collection::{
    CollectResult, EnvelopeSpec, JobKind, JobRunner, RunInput, SCHEDULE_SUBJECT, envelope,
};
use hololive_collector_core::providerhttp::{
    BaseUrl, Fetch, JsonDocument, JsonRequest, ProviderHttpClient,
};
use mapper::{LiveRow, live_payload, parse_live_rows, photo_payload, schedule_payload};

const API_KEY: HeaderName = HeaderName::from_static("x-apikey");

pub struct HolodexClient {
    http: ProviderHttpClient,
    base: BaseUrl,
    api_key: Secret,
    max_body: u64,
}

impl HolodexClient {
    pub fn new(
        http: ProviderHttpClient,
        base_url: &str,
        api_key: &str,
        max_body: u64,
    ) -> Result<Self, CollectError> {
        if max_body == 0 {
            return Err(configuration("holodex max response body must be positive"));
        }
        Ok(Self {
            http,
            base: BaseUrl::holodex(base_url)?,
            api_key: Secret::new(api_key.trim()),
            max_body,
        })
    }

    fn request<'a>(&self, secrets: &'a [&'a str]) -> Result<JsonRequest<'a>, CollectError> {
        Ok(JsonRequest {
            action: "request holodex live",
            url: self.endpoint(),
            headers: self.headers()?,
            secrets,
            max_body: self.max_body,
        })
    }

    fn endpoint(&self) -> Url {
        let mut url = self.base.join(&["live"]);
        url.query_pairs_mut()
            .append_pair("org", "Hololive")
            .append_pair("status", "live,upcoming")
            .append_pair("include", "mentions");
        url
    }

    fn headers(&self) -> Result<HeaderMap, CollectError> {
        if self.api_key.is_empty() {
            return Err(configuration("holodex api key is not configured"));
        }
        let mut key = HeaderValue::from_str(self.api_key.expose())
            .map_err(|_| configuration("holodex api key is not a valid header value"))?;
        key.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(API_KEY, key);
        headers.insert(USER_AGENT, HeaderValue::from_static(KAKAOTALK_ANDROID));
        Ok(headers)
    }
}

impl Fetch for HolodexClient {
    async fn fetch(&self) -> Result<JsonDocument, CollectError> {
        let secrets = [self.api_key.expose()];
        self.http.get_json(self.request(&secrets)?).await
    }
}

pub struct HolodexRunner<F> {
    client: F,
    job: JobKind,
}

impl<F> HolodexRunner<F> {
    pub const fn live(client: F) -> Self {
        Self {
            client,
            job: JobKind::HolodexLive,
        }
    }

    pub const fn metadata(client: F) -> Self {
        Self {
            client,
            job: JobKind::HolodexMetadata,
        }
    }

    pub const fn schedule(client: F) -> Self {
        Self {
            client,
            job: JobKind::HolodexSchedule,
        }
    }
}

impl<F: Fetch> JobRunner for HolodexRunner<F> {
    fn job(&self) -> JobKind {
        self.job
    }

    async fn collect(&self, input: &RunInput) -> Result<CollectResult, CollectError> {
        let started = Instant::now();
        let body = self.client.fetch().await?;
        let rows = parse_live_rows(&body)?;
        let envelopes = build_batch(input, &rows)?;
        CollectResult::complete_from_envelopes(envelopes, started)
    }
}

fn build_batch(input: &RunInput, rows: &[LiveRow]) -> Result<Vec<Envelope>, CollectError> {
    let job = input.job();
    let mut allowed = BTreeSet::new();
    for &kind in job.roster_kinds() {
        allowed.extend(input.roster(kind)?.iter().map(String::as_str));
    }
    let mut envelopes = Vec::new();
    if job.emits(Kind::LiveSnapshot) || job.emits(Kind::ChannelPhoto) {
        channel_envelopes(input, rows, &allowed, &mut envelopes)?;
    }
    if job.emits(Kind::Schedule) {
        let payload = schedule_payload(rows, &allowed);
        if !payload.items.is_empty() {
            envelopes.extend(emit(input, Kind::Schedule, SCHEDULE_SUBJECT, &payload)?);
        }
    }
    Ok(envelopes)
}

fn channel_envelopes(
    input: &RunInput,
    rows: &[LiveRow],
    allowed: &BTreeSet<&str>,
    out: &mut Vec<Envelope>,
) -> Result<(), CollectError> {
    if input.job().emits(Kind::LiveSnapshot) {
        input.require_live_snapshot_metadata_generation()?;
    }
    let mut by_channel: BTreeMap<&str, Vec<&LiveRow>> = BTreeMap::new();
    for row in rows
        .iter()
        .filter(|row| allowed.contains(row.channel_id.as_str()))
    {
        by_channel.entry(&row.channel_id).or_default().push(row);
    }
    for (channel, sessions) in &by_channel {
        out.extend(channel_kinds(input, channel, sessions)?);
    }
    Ok(())
}

fn channel_kinds(
    input: &RunInput,
    channel: &str,
    sessions: &[&LiveRow],
) -> Result<Vec<Envelope>, CollectError> {
    let job = input.job();
    let mut out = Vec::new();
    if job.emits(Kind::LiveSnapshot) {
        let payload = live_payload(channel, sessions);
        out.extend(emit(input, Kind::LiveSnapshot, channel, &payload)?);
    }
    if job.emits(Kind::ChannelPhoto)
        && let Some(photo) = photo_payload(channel, sessions)?
    {
        out.extend(emit(input, Kind::ChannelPhoto, channel, &photo)?);
    }
    Ok(out)
}

fn emit<T: Serialize>(
    input: &RunInput,
    kind: Kind,
    subject: &str,
    payload: &T,
) -> Result<Option<Envelope>, CollectError> {
    if !input.allows(kind, subject)? {
        return Ok(None);
    }
    let spec = EnvelopeSpec {
        provider: Provider::Holodex,
        kind,
        subject,
        generation: input.generation(kind)?,
        lease: input.lease(),
        completeness: Completeness::Partial,
        continuity: Continuity::NotApplicable,
    };
    envelope(&spec, payload).map(Some)
}
