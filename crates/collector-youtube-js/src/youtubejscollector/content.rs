use std::time::Duration;

use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::{
    CollectResult, JobKind, JobRunner, RunInput, RunOutput, clamp_latency,
    partial_failure_class_allowed,
};
use hololive_model::contracts::sourceobservation::{
    CollectionErrorCode, Envelope, FailureClass, ObservationKind as Kind, Provider,
    VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION,
};
use tokio::time::{Instant, timeout_at};

use super::client::{ContentClient, CursorReader};
use super::livecheck::{request_failed, same_subject};
use super::publication::{self, CONTENT_PUBLICATION_MAX_CALLS, Candidate, Entry, Plan, Stored};
use super::validation::content_identity;
use super::{
    MAX_RESULTS_PER_PAGE, Quality, configuration, emit, mapper, page_limits, pagination_of,
};
use crate::{ContentKind, ContentRequest, ContentResult, VideoLiveCheckRequest};

pub struct ContentRunner<C, R> {
    client: C,
    cursors: R,
    publication_reserve: Duration,
}

struct ListFetch {
    result: ContentResult,
    quality: Quality,
}

struct VideoFetch {
    list: ListFetch,
    prior: Stored,
}

type Observation = (Envelope, String);

#[derive(Clone, Copy)]
enum Budget {
    Unbounded,
    Until(Instant),
    Spent,
}

impl Budget {
    fn spent(self) -> bool {
        match self {
            Self::Unbounded => false,
            Self::Until(deadline) => Instant::now() >= deadline,
            Self::Spent => true,
        }
    }
}

impl<C, R> ContentRunner<C, R> {
    pub const fn new(client: C, cursors: R, publication_reserve: Duration) -> Self {
        Self {
            client,
            cursors,
            publication_reserve,
        }
    }

    fn budget(&self, input: &RunInput) -> Budget {
        input.deadline().map_or(Budget::Unbounded, |deadline| {
            deadline
                .checked_sub(self.publication_reserve)
                .map_or(Budget::Spent, Budget::Until)
        })
    }
}

impl<C: ContentClient, R: CursorReader> JobRunner for ContentRunner<C, R> {
    fn job(&self) -> JobKind {
        JobKind::YoutubejsContent
    }

    async fn collect(&self, input: &RunInput) -> Result<CollectResult, CollectError> {
        let started = std::time::Instant::now();
        let videos = self.video_list(input).await?;
        let shorts = match self.shorts(input).await {
            Ok(shorts) => shorts,
            Err(error) if partial_failure_class_allowed(error.class()) => {
                let observations = self.video_observations(input, videos).await?;
                if observations.is_empty() {
                    return Err(error);
                }
                let output = output(observations, started)?;
                return CollectResult::partial(output, error, &[Kind::ShortsList]);
            }
            Err(error) => return Err(error),
        };
        let mut observations = self.video_observations(input, videos).await?;
        observations.extend(shorts.map(|envelope| (envelope, String::new())));
        output(observations, started).map(CollectResult::complete)
    }
}

fn output(
    observations: Vec<Observation>,
    started: std::time::Instant,
) -> Result<RunOutput, CollectError> {
    let (envelopes, cursors) = observations.into_iter().unzip();
    RunOutput::with_cursors(envelopes, cursors, clamp_latency(started))
}

fn enrichment_timeout() -> CollectError {
    CollectError::new(
        CollectionErrorCode::CollectionTimeout,
        FailureClass::Timeout,
        "video publication enrichment deadline exceeded",
    )
}

impl<C: ContentClient, R: CursorReader> ContentRunner<C, R> {
    async fn video_list(&self, input: &RunInput) -> Result<Option<VideoFetch>, CollectError> {
        let subject = input.subject();
        if !input.allows(Kind::VideoList, subject)? {
            return Ok(None);
        }
        let raw = self
            .cursors
            .latest_checkpoint_cursor(Provider::YouTubeJs, Kind::VideoList, subject)
            .await?;
        let prior = publication::load(raw.as_deref())?;
        if prior.scheduled_for == Some(input.lease().scheduled_for) {
            return Ok(None);
        }
        let list = self
            .fetch(input, Kind::VideoList, ContentKind::Videos)
            .await?;
        Ok(list.map(|list| VideoFetch { list, prior }))
    }

    async fn shorts(&self, input: &RunInput) -> Result<Option<Envelope>, CollectError> {
        if !input.allows(Kind::ShortsList, input.subject())? {
            return Ok(None);
        }
        let Some(list) = self
            .fetch(input, Kind::ShortsList, ContentKind::Shorts)
            .await?
        else {
            return Ok(None);
        };
        let page = list.result.pagination();
        let payload = mapper::shorts_list(input.subject(), list.result.items, page);
        emit(input, Kind::ShortsList, &list.quality, &payload).map(Some)
    }

    async fn fetch(
        &self,
        input: &RunInput,
        kind: Kind,
        tab: ContentKind,
    ) -> Result<Option<ListFetch>, CollectError> {
        let generation = input.generation(kind)?;
        if kind == Kind::VideoList && generation != VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION {
            return Err(configuration(
                "video list collector requires publication contract generation 2",
            ));
        }
        let (max_pages, max_success_response_bytes) = page_limits(input);
        let request = ContentRequest {
            channel_id: input.subject().to_owned(),
            kind: tab,
            max_results: MAX_RESULTS_PER_PAGE,
            max_pages,
            max_success_response_bytes,
        };
        let result = self.client.fetch_content(&request).await?;
        content_identity(input.subject(), &result.items)?;
        if result.missing_tab {
            return Ok(None);
        }
        let (completeness, continuity) = pagination_of(result.pagination())?;
        Ok(Some(ListFetch {
            result,
            quality: Quality {
                completeness,
                continuity,
            },
        }))
    }

    async fn video_observations(
        &self,
        input: &RunInput,
        videos: Option<VideoFetch>,
    ) -> Result<Vec<Observation>, CollectError> {
        let Some(VideoFetch { list, prior }) = videos else {
            return Ok(Vec::new());
        };
        let subject = input.subject();
        let mut plan = publication::plan(&list.result.items, &prior);
        self.enrich(input, &list.result, &mut plan).await?;
        let (publications, mut cursor) = plan.finish();
        cursor.scheduled_for = input.lease().scheduled_for.utc();
        let page = list.result.pagination();
        let payload = mapper::video_list(subject, list.result.items, publications, page);
        let envelope = emit(input, Kind::VideoList, &list.quality, &payload)?;
        Ok(vec![(envelope, publication::marshal(cursor)?)])
    }

    async fn enrich(
        &self,
        input: &RunInput,
        list: &ContentResult,
        plan: &mut Plan,
    ) -> Result<(), CollectError> {
        let budget = self.budget(input);
        let batch: Vec<Candidate> = plan
            .candidates
            .drain(..)
            .take(CONTENT_PUBLICATION_MAX_CALLS)
            .collect();
        for candidate in &batch {
            if budget.spent() {
                break;
            }
            let video_id = &list.items[candidate.position].video_id;
            let entry = self.attempt(input, video_id, budget).await?;
            let resolved = entry.publication.is_some();
            plan.record(candidate, entry);
            if !resolved {
                break;
            }
        }
        Ok(())
    }

    async fn attempt(
        &self,
        input: &RunInput,
        video_id: &str,
        budget: Budget,
    ) -> Result<Entry, CollectError> {
        let request = VideoLiveCheckRequest {
            video_id: video_id.to_owned(),
            max_success_response_bytes: page_limits(input).1,
        };
        let call = self.client.fetch_video_live_check(&request);
        let fetched = match budget {
            Budget::Until(deadline) => timeout_at(deadline, call)
                .await
                .unwrap_or_else(|_| Err(enrichment_timeout())),
            Budget::Unbounded | Budget::Spent => call.await,
        };
        let checked = fetched
            .and_then(|result| same_subject("video", video_id, &result.video_id).map(|()| result));
        match checked {
            Ok(result) => {
                let classified =
                    publication::classify(&result, input.subject(), publication::now()?);
                publication::entry(video_id, Some(classified))
            }
            Err(error) if request_failed(&error) => publication::entry(video_id, None),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests;
