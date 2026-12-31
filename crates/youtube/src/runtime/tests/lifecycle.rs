use std::assert_matches;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use hololive_model::contracts::sourceobservation::{ObservationKind, Status};
use hololive_shared::failure::render;
use hololive_youtube_observation::{ClaimWork, DeadLetterInput, ReleaseInput, RetryInput};
use tokio::sync::Notify;

use super::super::CLAIM_KINDS;
use super::super::error::Error;
use super::fake::{
    Fake, FakeProjector, Hook, Recorder, Started, fake_config, fatal, harness, harness_with, on,
    retryable, work,
};

const fn claimed(kind: ObservationKind) -> bool {
    match kind {
        ObservationKind::CommunityPage
        | ObservationKind::VideoList
        | ObservationKind::ShortsList
        | ObservationKind::LiveSnapshot
        | ObservationKind::ChannelProfile
        | ObservationKind::ChannelPhoto
        | ObservationKind::Schedule
        | ObservationKind::ChannelLiveCheck
        | ObservationKind::VideoLiveCheck => true,
    }
}

#[test]
fn claim_kinds_cover_every_observation_kind() {
    let all = [
        ObservationKind::CommunityPage,
        ObservationKind::VideoList,
        ObservationKind::ShortsList,
        ObservationKind::LiveSnapshot,
        ObservationKind::ChannelProfile,
        ObservationKind::ChannelPhoto,
        ObservationKind::Schedule,
        ObservationKind::ChannelLiveCheck,
        ObservationKind::VideoLiveCheck,
    ];
    let missing: Vec<_> = all
        .into_iter()
        .filter(|kind| claimed(*kind) && !CLAIM_KINDS.contains(kind))
        .collect();
    assert_eq!(missing, Vec::new());
}

fn stalled_consume(
    entered: &Arc<Notify>,
) -> Hook<hololive_youtube_observation::Claim, Result<(), hololive_youtube_observation::Error>> {
    let entered = Arc::clone(entered);
    on(move |_| {
        let entered = Arc::clone(&entered);
        async move {
            entered.notify_one();
            std::future::pending().await
        }
    })
}

fn recorded_retry(
    retries: &Recorder<RetryInput>,
    status: Status,
) -> Hook<RetryInput, Result<Status, hololive_youtube_observation::Error>> {
    let retries = retries.clone();
    on(move |input| {
        retries.push(input);
        std::future::ready(Ok(status))
    })
}

type ClaimHook = Hook<(), Result<Vec<ClaimWork>, hololive_youtube_observation::Error>>;

fn batch_once(claims: Vec<ClaimWork>) -> ClaimHook {
    let calls = AtomicUsize::new(0);
    on(move |()| {
        let first = calls.fetch_add(1, Ordering::SeqCst) == 0;
        std::future::ready(Ok(if first { claims.clone() } else { Vec::new() }))
    })
}

fn recorded_release(
    releases: &Recorder<ReleaseInput>,
) -> Hook<ReleaseInput, Result<(), hololive_youtube_observation::Error>> {
    let releases = releases.clone();
    on(move |input| {
        releases.push(input);
        std::future::ready(Ok(()))
    })
}

fn released(releases: &Recorder<ReleaseInput>) -> Vec<i64> {
    let mut ids: Vec<_> = releases
        .take()
        .into_iter()
        .map(|input| input.observation_id)
        .collect();
    ids.sort_unstable();
    ids
}

#[tokio::test(start_paused = true)]
async fn shutdown_stops_claiming_and_releases_the_abandoned_consume() {
    let entered = Arc::new(Notify::new());
    let releases = Recorder::default();
    let claims = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&claims);
    let fake = Fake {
        claim: on(move |()| {
            counted.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok(vec![work(7, "ab", "UC_TEST")]))
        }),
        consume: stalled_consume(&entered),
        release: recorded_release(&releases),
        ..Fake::default()
    };
    let started = harness(fake).spawn();
    entered.notified().await;
    let handle = super::super::Handle(Arc::clone(&started.supervisor.shared));
    let result = started.stop().await;
    let held = claims.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(claims.load(Ordering::SeqCst), held);
    assert!(!handle.ready());
    assert_eq!(released(&releases), vec![7]);
}

#[tokio::test(start_paused = true)]
async fn first_transient_claim_error_keeps_claiming() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&attempts);
    let fake = Fake {
        claim: on(move |()| {
            let first = counted.fetch_add(1, Ordering::SeqCst) == 0;
            std::future::ready(if first {
                Err(retryable())
            } else {
                Ok(Vec::new())
            })
        }),
        ..Fake::default()
    };
    let started = harness(fake).spawn();
    tokio::time::sleep(Duration::from_millis(80)).await;
    let running = !started.task.is_finished();
    let result = started.stop().await;
    assert!(running);
    assert!(attempts.load(Ordering::SeqCst) >= 2);
    assert!(result.is_ok(), "{result:?}");
}

#[tokio::test]
async fn unknown_claim_error_fails_the_supervisor() {
    let fake = Fake {
        claim: on(|()| std::future::ready(Err(fatal("unexpected claim failure")))),
        ..Fake::default()
    };
    let started = harness(fake).spawn();
    let handle = super::super::Handle(Arc::clone(&started.supervisor.shared));
    let error = started.finished().await.expect_err("supervisor failure");
    let Error::Stopped(failures) = &error else {
        panic!("{error:?}");
    };
    assert_matches!(
        failures.first(),
        Some(Error::Loop {
            action: "claim community observations",
            ..
        }),
    );
    assert!(render(&error).contains("unexpected claim failure"));
    assert!(!handle.ready());
}

fn single_worker_release(
    release: Hook<ReleaseInput, Result<(), hololive_youtube_observation::Error>>,
    entered: &Arc<Notify>,
) -> Started {
    let mut config = fake_config();
    config.consumer_workers = 1;
    let fake = Fake {
        claim: batch_once(vec![work(1, "ab", "UC_A"), work(2, "cd", "UC_B")]),
        consume: stalled_consume(entered),
        release,
        ..Fake::default()
    };
    harness_with(fake, config).spawn()
}

#[tokio::test(start_paused = true)]
async fn shutdown_releases_unsent_and_abandoned_claims() {
    let entered = Arc::new(Notify::new());
    let releases = Recorder::default();
    let started = single_worker_release(recorded_release(&releases), &entered);
    entered.notified().await;
    let result = started.stop().await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(released(&releases), vec![1, 2]);
}

#[tokio::test(start_paused = true)]
async fn shutdown_returns_release_failures() {
    let entered = Arc::new(Notify::new());
    let release = on(|_| std::future::ready(Err(fatal("release failed"))));
    let started = single_worker_release(release, &entered);
    entered.notified().await;
    let error = started.stop().await.expect_err("release failure");
    let Error::Stopped(failures) = &error else {
        panic!("{error:?}");
    };
    let released: Vec<_> = failures
        .iter()
        .filter_map(|failure| match failure {
            Error::Release { observation_id, .. } => Some(*observation_id),
            _ => None,
        })
        .collect();
    assert_eq!(released, vec![1, 2]);
    assert!(render(&error).contains("release failed"));
}

#[tokio::test]
async fn transient_consume_error_retries_with_the_claim_interval() {
    let retries = Recorder::default();
    let fake = Fake {
        consume: on(|_| std::future::ready(Err(retryable()))),
        retry: recorded_retry(&retries, Status::Pending),
        ..Fake::default()
    };
    let harness = harness(fake);
    let mut claim = work(12, "ab", "UC_RETRY");
    claim.attempt_count = 7;
    harness.supervisor.process(&claim).await.expect("process");
    let input = retries.take().pop().expect("retry");
    assert_eq!(
        (
            input.observation_id,
            input.attempt_count,
            input.delay,
            input.error_code.as_str()
        ),
        (12, 7, Duration::from_millis(20), "youtube_plane_retry")
    );
}

#[tokio::test]
async fn full_claim_batch_triggers_an_immediate_claim() {
    let mut config = fake_config();
    config.claim_interval = Duration::from_hours(1);
    config.claim_batch_size = 4;
    config.consumer_workers = 4;
    let second = Arc::new(Notify::new());
    let signal = Arc::clone(&second);
    let calls = AtomicUsize::new(0);
    let fake = Fake {
        claim: on(move |()| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            if call == 1 {
                signal.notify_one();
            }
            let claims = if call == 0 {
                (1..=4).map(|id| work(id, "ab", "UC")).collect()
            } else {
                Vec::new()
            };
            std::future::ready(Ok(claims))
        }),
        ..Fake::default()
    };
    let started = harness_with(fake, config).spawn();
    let waited = tokio::time::timeout(Duration::from_secs(1), second.notified()).await;
    let result = started.stop().await;
    assert!(waited.is_ok(), "full batch did not trigger a second claim");
    assert!(result.is_ok(), "{result:?}");
}

#[tokio::test]
async fn unknown_consume_error_dead_letters_without_retry() {
    let retries = Recorder::default();
    let dead_letters: Recorder<DeadLetterInput> = Recorder::default();
    let recorded = dead_letters.clone();
    let fake = Fake {
        consume: on(|_| std::future::ready(Err(fatal("unexpected canonical write failure")))),
        retry: recorded_retry(&retries, Status::Pending),
        dead_letter: on(move |input| {
            recorded.push(input);
            std::future::ready(Ok(()))
        }),
        ..Fake::default()
    };
    let harness = harness(fake);
    harness
        .supervisor
        .process(&work(13, "cd", "UC_FATAL"))
        .await
        .expect("process");
    let letters = dead_letters.take();
    assert_eq!((retries.take().len(), letters.len()), (0, 1));
    assert_eq!(letters[0].error_code, "youtube_plane_fatal");
    assert!(
        letters[0]
            .error_detail
            .contains("unexpected canonical write failure")
    );
    assert!(harness.supervisor.shared.degraded());
}

#[tokio::test]
async fn retry_reporting_dead_letter_degrades_the_plane() {
    let retries = Recorder::default();
    let fake = Fake {
        consume: on(|_| std::future::ready(Err(retryable()))),
        retry: recorded_retry(&retries, Status::DeadLetter),
        ..Fake::default()
    };
    let harness = harness(fake);
    harness
        .supervisor
        .process(&work(16, "cd", "UC_DLQ"))
        .await
        .expect("process");
    assert!(harness.supervisor.shared.degraded());
}

#[tokio::test]
async fn lost_claim_is_not_retried() {
    let retries = Recorder::default();
    let fake = Fake {
        consume: on(|_| std::future::ready(Err(hololive_youtube_observation::Error::ClaimLost))),
        retry: recorded_retry(&retries, Status::Pending),
        ..Fake::default()
    };
    let harness = harness(fake);
    harness
        .supervisor
        .process(&work(14, "ef", "UC_LOST"))
        .await
        .expect("process");
    assert_eq!(retries.take(), Vec::new());
    assert_eq!(harness.supervisor.in_flight(), Vec::new());
}

#[test]
fn forgetting_a_stale_claim_keeps_the_new_token() {
    let harness = harness(Fake::default());
    let old = work(21, "ab", "UC");
    let new = work(21, "cd", "UC");
    harness.supervisor.remember(&old);
    harness.supervisor.remember(&new);
    harness.supervisor.forget(&old);
    assert_eq!(harness.supervisor.in_flight(), vec![new]);
}

#[tokio::test]
async fn running_plane_publishes_readiness_and_removes_it_on_exit() {
    let harness = harness(Fake::default());
    harness.supervisor.shared.projection_degraded(true);
    let health = Arc::clone(&harness.health);
    let started = harness.spawn();
    while started.component().is_none() {
        tokio::task::yield_now().await;
    }
    let component = started.component().expect("component");
    let (_, ready) = health.readiness();
    let result = started.stop().await;
    assert!(component.ready && component.degraded && ready);
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(super::fake::component(&health), None);
}

#[tokio::test]
async fn refresh_success_clears_projection_degradation() {
    let harness = harness(Fake::default());
    harness.supervisor.shared.projection_degraded(true);
    let mut projector = FakeProjector::default();
    let result = harness.supervisor.refresh_projection(&mut projector).await;
    assert!(result.is_ok(), "{result:?}");
    assert!(!harness.supervisor.shared.degraded());
}
