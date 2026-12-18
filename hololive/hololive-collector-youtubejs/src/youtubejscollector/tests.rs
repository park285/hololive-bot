use std::sync::Mutex;

use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::{CollectResult, JobKind, JobRunner, RunInput};
use hololive_model::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, ObservationKind as Kind,
};

use super::testkit::{Fail, Fake, input};
use super::{
    ChannelLiveCheckRunner, ChannelLiveRunner, ChannelMetadataRunner, CommunityRunner,
    VideoLiveCheckRunner,
};

async fn run(job: JobKind, fake: &Fake, input: &RunInput) -> Result<CollectResult, CollectError> {
    match job {
        JobKind::CommunityCollect => CommunityRunner::new(fake).collect(input).await,
        JobKind::YoutubejsChannelMetadata => ChannelMetadataRunner::new(fake).collect(input).await,
        JobKind::YoutubejsChannelLive => ChannelLiveRunner::new(fake).collect(input).await,
        JobKind::YoutubejsChannelLiveCheck => {
            ChannelLiveCheckRunner::new(fake).collect(input).await
        }
        JobKind::YoutubejsVideoLive => VideoLiveCheckRunner::new(fake).collect(input).await,
        other => panic!("unexpected job {other:?}"),
    }
}

fn fake(body: &str, fail: Option<(&str, &str)>) -> Fake {
    Fake {
        body: body.to_owned(),
        fail: fail.map(|(code, class)| Fail {
            code: code.to_owned(),
            class: class.to_owned(),
        }),
        requests: Mutex::default(),
    }
}

#[tokio::test]
async fn community_runner_collects_pages_and_rejects_null_rows_or_bad_wire() {
    let empty = r#"{"protocol_version":1,"posts":[],"page_count":1,"exhausted":true,"continuity":"CONTIGUOUS","termination_reason":"exhausted"}"#;
    let client = fake(empty, None);
    let result = run(
        JobKind::CommunityCollect,
        &client,
        &input(JobKind::CommunityCollect, "UC1", 0, &[]),
    )
    .await
    .expect("empty community");
    assert_eq!(result.output().observations().len(), 1);
    assert_eq!(
        result.output().observations()[0].observation_kind,
        Kind::CommunityPage
    );

    let full = r#"{"protocol_version":1,"posts":[{"postId":"Ugkx1","upstreamPostId":"up1","authorId":"UC1","authorName":"Host","contentText":"hello","publishedAt":"2026-08-14T00:00:00Z","likeCount":3}],"page_count":1,"exhausted":true,"continuity":"CONTIGUOUS","termination_reason":"exhausted"}"#;
    let client = fake(full, None);
    let result = run(
        JobKind::CommunityCollect,
        &client,
        &input(JobKind::CommunityCollect, "UC1", 0, &[]),
    )
    .await
    .expect("community post");
    assert!(result.output().observations()[0].payload.contains("Ugkx1"));

    let null_row = r#"{"protocol_version":1,"posts":[null],"page_count":1,"exhausted":true,"continuity":"CONTIGUOUS","termination_reason":"exhausted"}"#;
    let err = run(
        JobKind::CommunityCollect,
        &fake(null_row, None),
        &input(JobKind::CommunityCollect, "UC1", 0, &[]),
    )
    .await
    .expect_err("null row");
    assert_eq!(err.code(), CollectionErrorCode::ParserDrift);

    let unknown_field = r#"{"protocol_version":1,"posts":[],"page_count":1,"exhausted":true,"continuity":"CONTIGUOUS","termination_reason":"exhausted","extra":1}"#;
    let err = run(
        JobKind::CommunityCollect,
        &fake(unknown_field, None),
        &input(JobKind::CommunityCollect, "UC1", 0, &[]),
    )
    .await
    .expect_err("unknown field");
    assert_eq!(err.code(), CollectionErrorCode::HelperProtocolMismatch);
}

#[tokio::test]
async fn channel_live_and_metadata_runners_validate_wire_and_schedule_reuse() {
    let live_with_reuse = r#"{"protocol_version":1,"page_count":1,"exhausted":true,"continuity":"CONTIGUOUS","termination_reason":"exhausted","schedule_lookups":1,"live_query":{"channel_id":"UC1","source":"streams","page_count":1,"exhausted":true,"access_restricted":false,"statuses":["LIVE","UPCOMING","ENDED"]},"live_sessions":[{"video_id":"v1","channel_id":"UC1","status":"UPCOMING","title":"Soon","scheduled_at":"2026-08-14T03:00:00Z","schedule_observed_at":"2026-08-14T00:00:00Z"}]}"#;
    let result = run(
        JobKind::YoutubejsChannelLive,
        &fake(live_with_reuse, None),
        &input(JobKind::YoutubejsChannelLive, "UC1", 0, &[]),
    )
    .await
    .expect("channel live");
    assert_eq!(result.output().observations().len(), 1);
    assert_eq!(
        result.output().observations()[0]
            .schedule_observed_at
            .get("v1")
            .map(ToString::to_string)
            .as_deref(),
        Some("2026-08-14T00:00:00Z")
    );

    let metadata = r#"{"protocol_version":1,"page_count":1,"exhausted":true,"continuity":"NOT_APPLICABLE","termination_reason":"exhausted","profile":{"handle":"@uc1","description":"desc","joined_date":"2020-01-01"},"photo":[{"kind":"avatar","url":"https://yt3.googleusercontent.com/a=s88","width":88,"height":88}]}"#;
    let result = run(
        JobKind::YoutubejsChannelMetadata,
        &fake(metadata, None),
        &input(JobKind::YoutubejsChannelMetadata, "UC1", 0, &[]),
    )
    .await
    .expect("channel metadata");
    assert_eq!(result.output().observations().len(), 2);

    let negative_lookups = r#"{"protocol_version":1,"page_count":1,"exhausted":true,"continuity":"CONTIGUOUS","termination_reason":"exhausted","schedule_lookups":-1,"live_query":{"source":"streams_tab","page_count":1,"exhausted":true,"access_restricted":false,"statuses":["LIVE","UPCOMING"]},"live_sessions":[]}"#;
    let err = run(
        JobKind::YoutubejsChannelLive,
        &fake(negative_lookups, None),
        &input(JobKind::YoutubejsChannelLive, "UC1", 0, &[]),
    )
    .await
    .expect_err("negative schedule lookups");
    assert_eq!(
        (err.code(), err.class()),
        (
            CollectionErrorCode::HelperProtocolMismatch,
            FailureClass::Protocol
        )
    );
    assert!(
        err.to_string()
            .starts_with("decode youtube.js helper success response"),
        "{err}"
    );
}

#[tokio::test]
async fn live_check_runners_emit_observations_and_degrade_recoverable_failures() {
    let ch_ok = r#"{"protocol_version":1,"channel_id":"UC1","outcome":"LIVE_VIDEO_SELECTED","channel_identity_confirmed":true,"selected_video_id":"v1"}"#;
    let vid_ok = r#"{"protocol_version":1,"video_id":"v1","channel_id":"UC1","identity_confirmed":true,"is_live":true,"is_upcoming":false,"is_live_content":true,"is_private":false,"started_at":"2026-08-14T00:00:00Z","availability":"PUBLIC","method":"player_public"}"#;
    for (job, subject, body) in [
        (JobKind::YoutubejsChannelLiveCheck, "UC1", ch_ok),
        (JobKind::YoutubejsVideoLive, "v1", vid_ok),
    ] {
        let result = run(job, &fake(body, None), &input(job, subject, 0, &[]))
            .await
            .expect("live check");
        assert_eq!(result.output().observations().len(), 1);
    }

    for (code, class) in [
        ("collection_timeout", "TIMEOUT"),
        ("parser_drift", "DATA_CONTRACT"),
        ("cooldown", "COOLDOWN"),
    ] {
        for (job, subject) in [
            (JobKind::YoutubejsChannelLiveCheck, "UC1"),
            (JobKind::YoutubejsVideoLive, "v1"),
        ] {
            let result = run(
                job,
                &fake("", Some((code, class))),
                &input(job, subject, 0, &[]),
            )
            .await
            .unwrap_or_else(|error| panic!("{job} {code}: {error}"));
            assert!(
                result.output().observations()[0]
                    .payload
                    .contains("UNKNOWN"),
                "{job} {code}"
            );
        }
    }
}

#[tokio::test]
async fn non_degradable_and_community_failures_propagate() {
    for (code, class) in [
        ("collection_timeout", "TIMEOUT"),
        ("parser_drift", "DATA_CONTRACT"),
        ("cooldown", "COOLDOWN"),
    ] {
        let err = run(
            JobKind::CommunityCollect,
            &fake("", Some((code, class))),
            &input(JobKind::CommunityCollect, "UC1", 0, &[]),
        )
        .await
        .expect_err("community should not degrade");
        assert_eq!(err.code().as_str(), code);
    }

    for (code, class) in [
        ("configuration_error", "CONFIGURATION"),
        ("collection_canceled", "CANCELED"),
    ] {
        for (job, subject) in [
            (JobKind::YoutubejsChannelLiveCheck, "UC1"),
            (JobKind::YoutubejsVideoLive, "v1"),
        ] {
            let err = run(
                job,
                &fake("", Some((code, class))),
                &input(job, subject, 0, &[]),
            )
            .await
            .expect_err("non-degradable failure");
            assert_eq!(err.code().as_str(), code, "{job}");
        }
    }
}
