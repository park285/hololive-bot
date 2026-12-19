use std::time::Instant;

use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::{CollectResult, JobKind, JobRunner, RunInput};
use hololive_model::contracts::sourceobservation::{
    ChannelLiveCheckOutcome, Completeness, Continuity, Envelope, FailureClass,
    ObservationKind as Kind, VIDEO_LIFECYCLE_CONTRACT_GENERATION, VideoAvailability,
};
use serde::Serialize;

use super::client::{ChannelLiveCheckClient, VideoLiveCheckClient};
use super::{Quality, configuration, drift, emit, mapper, page_limits};
use crate::{ChannelLiveCheckRequest, VideoLiveCheckRequest};

pub struct ChannelLiveCheckRunner<C> {
    client: C,
}

pub struct VideoLiveCheckRunner<C> {
    client: C,
}

impl<C> ChannelLiveCheckRunner<C> {
    pub const fn new(client: C) -> Self {
        Self { client }
    }
}

impl<C> VideoLiveCheckRunner<C> {
    pub const fn new(client: C) -> Self {
        Self { client }
    }
}

pub(super) const fn request_failed(error: &CollectError) -> bool {
    error.is_unclassified()
        || matches!(
            error.class(),
            FailureClass::Transient
                | FailureClass::Timeout
                | FailureClass::Cooldown
                | FailureClass::ResourceLimit
                | FailureClass::DataContract
                | FailureClass::Protocol
        )
}

pub(super) fn same_subject(
    field: &str,
    requested: &str,
    returned: &str,
) -> Result<(), CollectError> {
    if requested == returned {
        Ok(())
    } else {
        Err(drift(&format!(
            "youtube.js {field} live check response identity does not match request"
        )))
    }
}

const fn unknown(completeness: Completeness, known: bool) -> Quality {
    Quality {
        completeness: if known {
            completeness
        } else {
            Completeness::Unknown
        },
        continuity: Continuity::NotApplicable,
    }
}

fn emit_or_unknown<T: Serialize>(
    input: &RunInput,
    kind: Kind,
    checked: (&Quality, &T),
    failed: &T,
) -> Result<Envelope, CollectError> {
    match emit(input, kind, checked.0, checked.1) {
        Err(error) if error.class() == FailureClass::DataContract => {
            emit(input, kind, &unknown(Completeness::Unknown, false), failed)
        }
        other => other,
    }
}

impl<C: ChannelLiveCheckClient> JobRunner for ChannelLiveCheckRunner<C> {
    fn job(&self) -> JobKind {
        JobKind::YoutubejsChannelLiveCheck
    }

    async fn collect(&self, input: &RunInput) -> Result<CollectResult, CollectError> {
        let started = Instant::now();
        let subject = input.subject();
        if !input.allows(Kind::ChannelLiveCheck, subject)? {
            return CollectResult::complete_from_envelopes(Vec::new(), started);
        }
        let request = ChannelLiveCheckRequest {
            channel_id: subject.to_owned(),
            max_success_response_bytes: page_limits(input).1,
        };
        let checked = self
            .client
            .fetch_channel_live_check(&request)
            .await
            .and_then(|result| {
                same_subject("channel", subject, &result.channel_id).map(|()| result)
            });
        let failed = mapper::failed_channel_live_check(subject);
        let payload = match checked {
            Ok(result) => mapper::channel_live_check(subject, result),
            Err(error) if request_failed(&error) => failed.clone(),
            Err(error) => return Err(error),
        };
        let known = payload.outcome != Some(ChannelLiveCheckOutcome::Unknown);
        let quality = unknown(Completeness::Complete, known);
        let envelope =
            emit_or_unknown(input, Kind::ChannelLiveCheck, (&quality, &payload), &failed)?;
        CollectResult::complete_from_envelopes(vec![envelope], started)
    }
}

impl<C: VideoLiveCheckClient> JobRunner for VideoLiveCheckRunner<C> {
    fn job(&self) -> JobKind {
        JobKind::YoutubejsVideoLive
    }

    async fn collect(&self, input: &RunInput) -> Result<CollectResult, CollectError> {
        let started = Instant::now();
        let subject = input.subject();
        if !input.allows(Kind::VideoLiveCheck, subject)? {
            return CollectResult::complete_from_envelopes(Vec::new(), started);
        }
        if input.generation(Kind::VideoLiveCheck)? != VIDEO_LIFECYCLE_CONTRACT_GENERATION {
            return Err(configuration(
                "video lifecycle collector requires generation 2",
            ));
        }
        let request = VideoLiveCheckRequest {
            video_id: subject.to_owned(),
            max_success_response_bytes: page_limits(input).1,
        };
        let checked = self
            .client
            .fetch_video_live_check(&request)
            .await
            .and_then(|result| same_subject("video", subject, &result.video_id).map(|()| result));
        let failed = mapper::failed_video_live_check(subject);
        let payload = match checked {
            Ok(result) => mapper::video_live_check(subject, result),
            Err(error) if request_failed(&error) => failed.clone(),
            Err(error) => return Err(error),
        };
        let known = payload.availability != Some(VideoAvailability::Unknown);
        let quality = unknown(Completeness::Partial, known);
        let envelope = emit_or_unknown(input, Kind::VideoLiveCheck, (&quality, &payload), &failed)?;
        CollectResult::complete_from_envelopes(vec![envelope], started)
    }
}
