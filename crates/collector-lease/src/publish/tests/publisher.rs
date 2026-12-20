use std::time::Duration;

use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::{
    CollectResult, JobKind, RetryBounds, RetrySchedule, Revoked, RunOutput,
};
use hololive_collector_youtubejs::youtubejscollector::CursorReader;
use hololive_db::postgres::Querier;
use hololive_model::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, ObservationKind as Kind, Provider,
};
use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;

use super::repository::{Page, counts, publishing};
use crate::fixture::{CHANNEL_A, DEFERRED_STATE};
use crate::publish::{Error, Outcome, Publisher, PublisherConfig};

const CONFIG: PublisherConfig = PublisherConfig {
    db_timeout: Duration::from_secs(5),
    publish_timeout: Duration::from_secs(10),
};

#[test]
fn publish_failures_keep_their_classification_and_revocation() {
    let cases = [
        (
            Error::PayloadTooLarge { index: 0 },
            CollectionErrorCode::ResponseTooLarge,
            FailureClass::ResourceLimit,
        ),
        (
            Error::Invalid("x".to_owned()),
            CollectionErrorCode::InternalInvariant,
            FailureClass::Internal,
        ),
        (
            Error::InvalidResult("invalid set result"),
            CollectionErrorCode::PublishRejected,
            FailureClass::Transient,
        ),
        (
            Error::StaleContract,
            CollectionErrorCode::PublishRejected,
            FailureClass::Protocol,
        ),
        (
            Error::Revoked(Revoked::FenceLost),
            CollectionErrorCode::PublishRejected,
            FailureClass::Transient,
        ),
        (
            Error::Timeout("publish"),
            CollectionErrorCode::PublishRejected,
            FailureClass::Transient,
        ),
    ];
    for (error, code, class) in cases {
        let collected = error.collect_error();
        assert_eq!(
            (collected.code(), collected.class()),
            (code, class),
            "{error}"
        );
        assert!(
            collected.to_string().contains(&error.to_string()),
            "{collected}"
        );
    }
    assert_eq!(
        Error::Revoked(Revoked::FenceLost).revoked(),
        Some(Revoked::FenceLost)
    );
}

#[tokio::test]
async fn contract_snapshots_read_the_current_generation_of_every_emission() {
    let publishing = publishing().await;
    let publisher = Publisher::new(publishing.fixture.pool.clone(), CONFIG);
    let content = JobKind::YoutubejsContent.contract();
    let snapshot = publisher
        .load_contract_snapshot(content)
        .await
        .expect("snapshot");
    for kind in content.emissions() {
        assert!(
            snapshot.generation(*kind).expect("generation") > 0,
            "{kind:?}"
        );
    }
    publishing
        .break_guard(super::repository::Breaker::Contract)
        .await;
    let community = JobKind::CommunityCollect.contract();
    let snapshot = publisher
        .load_contract_snapshot(community)
        .await
        .expect("snapshot");
    assert_eq!(
        snapshot
            .generation(Kind::CommunityPage)
            .expect("generation"),
        2
    );
}

#[tokio::test]
async fn an_empty_complete_publish_touches_nothing() {
    let publishing = publishing().await;
    let publisher = Publisher::new(publishing.fixture.pool.clone(), CONFIG);
    let empty = RunOutput::new(Vec::new(), Duration::ZERO).expect("output");
    let result = publisher
        .publish_complete(&publishing.proof, &empty)
        .await
        .expect("empty");
    assert_eq!(result.results, []);
    assert_eq!(counts(&publishing).await, [0, 0, 0, 0]);
    assert_eq!(publishing.slot().await.0, "ACTIVE");
}

#[tokio::test]
async fn a_partial_result_is_published_and_deferred_until_the_retry() {
    let publishing = publishing().await;
    let publisher = Publisher::new(publishing.fixture.pool.clone(), CONFIG);
    let output = RunOutput::with_cursors(
        vec![publishing.page(&Page::default())],
        vec![r#"{"page": 2}"#.to_owned()],
        Duration::from_secs(1),
    )
    .expect("output");
    let cause = CollectError::new(
        CollectionErrorCode::CollectionTimeout,
        FailureClass::Timeout,
        "page 2 timed out",
    );
    let result = CollectResult::partial(output, cause, &[Kind::VideoList]).expect("partial");
    let retry_at =
        Timestamp::new(OffsetDateTime::now_utc() + time::Duration::minutes(5)).expect("retry");
    let retry = (
        RetrySchedule::at(retry_at).expect("schedule"),
        RetryBounds::new(Duration::from_secs(1), Duration::from_hours(1)).expect("bounds"),
    );
    let deferred = publisher
        .publish_partial(&publishing.proof, &result, retry)
        .await
        .expect("partial publish");
    assert_eq!(deferred.results[0].outcome, Outcome::Inserted);
    let state = publishing
        .fixture
        .pool
        .acquire()
        .await
        .expect("lease")
        .query_one(&DEFERRED_STATE, &[&publishing.proof.job_key])
        .await
        .expect("state");
    assert_eq!(state.get::<_, String>(0), "DEFERRED");
    let cursor = publisher
        .latest_checkpoint_cursor(Provider::YouTubeJs, Kind::CommunityPage, CHANNEL_A)
        .await
        .expect("cursor");
    assert_eq!(cursor.as_deref(), Some(r#"{"page": 2}"#));
}
