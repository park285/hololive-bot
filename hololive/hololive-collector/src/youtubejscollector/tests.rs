use std::sync::Mutex;

use super::testkit::{Fake, Observed, Row, input, rows};
use super::{
    ChannelLiveCheckRunner, ChannelLiveRunner, ChannelMetadataRunner, CommunityRunner,
    VideoLiveCheckRunner,
};
use crate::collecterr::CollectError;
use crate::collection::{CollectResult, JobKind, JobRunner, RunInput};
use crate::testkit::check_collect;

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

fn observed(result: &CollectResult) -> Vec<Observed> {
    result
        .output()
        .observations()
        .iter()
        .map(|envelope| {
            envelope
                .schedule_observed_at
                .iter()
                .map(|(video, at)| (video.clone(), at.to_string()))
                .collect()
        })
        .collect()
}

async fn replay(row: Row) {
    let job = JobKind::parse(&row.collect.job).expect("job");
    let disabled = row.disabled.clone().unwrap_or_default();
    let input = input(job, &row.subject, row.live_generation, &disabled);
    let fake = Fake {
        body: row.collect.body.clone(),
        fail: row.fail.clone(),
        requests: Mutex::default(),
    };
    let got = run(job, &fake, &input).await;
    let requests = fake.requests.into_inner().expect("requests");
    assert_eq!(
        requests, row.requests,
        "{} {}",
        row.collect.job, row.collect.case
    );
    if let (Ok(result), Some(want)) = (&got, &row.observed) {
        assert_eq!(
            &observed(result),
            want,
            "{} {}",
            row.collect.job,
            row.collect.case
        );
    }
    if DECODE_REJECTED.contains(&row.collect.case.as_str()) {
        check_decode_rejection(&row, got);
    } else {
        check_collect(&row.collect, got);
    }
}

const DECODE_REJECTED: [&str; 1] = ["wire negative schedule lookups"];

fn check_decode_rejection(row: &Row, got: Result<CollectResult, CollectError>) {
    let want = row.collect.error.as_ref().expect("go rejected the row");
    let error = got.expect_err("rust rejects the row");
    assert_eq!(error.code().as_str(), want.code);
    assert_eq!(error.class().as_str(), want.class);
    assert!(
        error
            .to_string()
            .starts_with("decode youtube.js helper success response"),
        "{error}"
    );
}

#[tokio::test]
async fn runners_match_the_go_recording() {
    let mut count = 0;
    for row in rows() {
        replay(row).await;
        count += 1;
    }
    assert_eq!(count, 124);
}
