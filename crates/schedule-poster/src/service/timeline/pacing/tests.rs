use std::time::Duration;

use tokio::time::{Instant, advance};

use super::Pacing;
use crate::metrics::{Metrics, TimelineTask};

#[tokio::test(start_paused = true)]
async fn coincident_waiters_use_separate_slots_and_normal_admission_resumes() {
    let pacing = Pacing::default();
    let metrics = Metrics::default();
    pacing.failed("a");
    advance(Duration::from_secs(30)).await;
    assert!(!pacing.failed("b"));
    let start = Instant::now();
    let deadline = start + Duration::from_secs(60);
    let request = async |task| {
        pacing.wait(&metrics, task, deadline).await;
        start.elapsed()
    };
    assert_eq!(request(TimelineTask::Collect).await, Duration::ZERO);
    assert!(pacing.failed("a"));
    let (first, second) =
        tokio::join!(biased; request(TimelineTask::Collect), request(TimelineTask::Changes));
    assert_eq!(
        (first, second),
        (Duration::from_secs(3), Duration::from_secs(6))
    );
    advance(Duration::from_secs(24)).await;
    let (first, second) = tokio::join!(
        request(TimelineTask::Changes),
        request(TimelineTask::Collect)
    );
    assert_eq!(
        (first, second),
        (Duration::from_secs(30), Duration::from_secs(30))
    );
}
