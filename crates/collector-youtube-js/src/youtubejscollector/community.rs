use std::time::Instant;

use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::{CollectResult, JobKind, JobRunner, RunInput};
use hololive_model::contracts::sourceobservation::ObservationKind as Kind;

use super::client::CommunityClient;
use super::validation::community_rows;
use super::{MAX_RESULTS_PER_PAGE, Quality, emit, mapper, page_limits, pagination_of};
use crate::CommunityRequest;

pub struct CommunityRunner<C> {
    client: C,
}

impl<C> CommunityRunner<C> {
    pub const fn new(client: C) -> Self {
        Self { client }
    }
}

impl<C: CommunityClient> JobRunner for CommunityRunner<C> {
    fn job(&self) -> JobKind {
        JobKind::CommunityCollect
    }

    async fn collect(&self, input: &RunInput) -> Result<CollectResult, CollectError> {
        let started = Instant::now();
        let (max_pages, max_success_response_bytes) = page_limits(input);
        let request = CommunityRequest {
            channel_id: input.subject().to_owned(),
            max_results: MAX_RESULTS_PER_PAGE,
            max_pages,
            max_success_response_bytes,
        };
        let result = self.client.fetch_community(&request).await?;
        let page = result.pagination();
        let missing_tab = result.missing_tab;
        let posts = community_rows(result.posts)?;
        if missing_tab {
            return CollectResult::complete_from_envelopes(Vec::new(), started);
        }
        let (completeness, continuity) = pagination_of(page)?;
        let payload = mapper::community(input.subject(), posts, page);
        let quality = Quality {
            completeness,
            continuity,
        };
        let envelope = emit(input, Kind::CommunityPage, &quality, &payload)?;
        CollectResult::complete_from_envelopes(vec![envelope], started)
    }
}
