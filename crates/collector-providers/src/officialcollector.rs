#[cfg(test)]
mod tests;

mod mapper;

use std::time::Instant;

use hololive_collector_core::collecterr::{CollectError, configuration};
use hololive_collector_core::collection::{
    CollectResult, EnvelopeSpec, JobKind, JobRunner, RunInput, SCHEDULE_SUBJECT, envelope,
};
use hololive_collector_core::providerhttp::{
    BaseUrl, Fetch, JsonDocument, JsonRequest, ProviderHttpClient,
};
use hololive_model::contracts::sourceobservation::{
    Completeness, Continuity, ObservationKind as Kind, Provider,
};
use hololive_shared::useragent::KAKAOTALK_ANDROID;
use http::header::{ACCEPT, USER_AGENT};
use http::{HeaderMap, HeaderValue};

pub struct OfficialClient {
    http: ProviderHttpClient,
    base: BaseUrl,
    max_body: u64,
}

impl OfficialClient {
    pub fn new(
        http: ProviderHttpClient,
        base_url: &str,
        max_body: u64,
    ) -> Result<Self, CollectError> {
        if max_body == 0 {
            return Err(configuration(
                "official schedule max response body must be positive",
            ));
        }
        Ok(Self {
            http,
            base: BaseUrl::official_schedule(base_url)?,
            max_body,
        })
    }

    fn request(&self) -> JsonRequest<'static> {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(USER_AGENT, HeaderValue::from_static(KAKAOTALK_ANDROID));
        JsonRequest {
            action: "request official schedule",
            url: self.base.join(&["api", "list", "2"]),
            headers,
            secrets: &[],
            max_body: self.max_body,
        }
    }
}

impl Fetch for OfficialClient {
    async fn fetch(&self) -> Result<JsonDocument, CollectError> {
        self.http.get_json(self.request()).await
    }
}

pub struct OfficialRunner<F> {
    client: F,
}

impl<F> OfficialRunner<F> {
    pub const fn new(client: F) -> Self {
        Self { client }
    }
}

impl<F: Fetch> JobRunner for OfficialRunner<F> {
    fn job(&self) -> JobKind {
        JobKind::OfficialSchedule
    }

    async fn collect(&self, input: &RunInput) -> Result<CollectResult, CollectError> {
        let started = Instant::now();
        let body = self.client.fetch().await?;
        let parsed = mapper::parse_schedule_snapshot(&body)?;
        let completeness = if parsed.dropped == 0 {
            Completeness::Complete
        } else {
            tracing::warn!(
                dropped = parsed.dropped,
                rows = parsed.rows,
                "official schedule rows failed to parse; publishing a partial snapshot"
            );
            Completeness::Partial
        };
        let spec = EnvelopeSpec {
            provider: Provider::HololiveOfficial,
            kind: Kind::Schedule,
            subject: SCHEDULE_SUBJECT,
            generation: input.generation(Kind::Schedule)?,
            lease: input.lease(),
            completeness,
            continuity: Continuity::NotApplicable,
        };
        CollectResult::complete_from_envelopes(vec![envelope(&spec, &parsed.snapshot)?], started)
    }
}
