use std::assert_matches;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use hololive_api_shared::gemini;
use hololive_bot_commands::handlers::ThumbnailDownloader;
use hololive_bot_commands::thumbnails::{Thumbnail, ThumbnailError};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::super::{Judge, Worker, WorkerError};
use super::{FakeJudge, FakeStore, FakeThumbnails, test_now, unknown_rows};

#[derive(Clone, Default)]
struct BlockingThumbnails {
    started: Arc<Notify>,
}

impl ThumbnailDownloader for BlockingThumbnails {
    async fn download(
        &self,
        _video_id: &str,
        _thumbnail_url: &str,
    ) -> Result<Thumbnail, ThumbnailError> {
        self.started.notify_one();
        std::future::pending::<()>().await;
        Ok(Thumbnail {
            data: Bytes::new(),
            content_type: "image/jpeg",
        })
    }
}

#[derive(Clone, Default)]
struct BlockingJudge {
    started: Arc<Notify>,
}

impl Judge for BlockingJudge {
    async fn decide(&self, _request: &gemini::Request) -> Result<gemini::Response, gemini::Error> {
        self.started.notify_one();
        std::future::pending::<()>().await;
        Ok(gemini::Response::default())
    }
}

fn spawn_cancel_after_notify(started: Arc<Notify>, cancel: CancellationToken) {
    tokio::spawn(async move {
        started.notified().await;
        cancel.cancel();
    });
}

#[tokio::test(start_paused = true)]
async fn cancel_during_pace_gap_returns_cancelled_immediately() {
    let store = FakeStore::with_rows(unknown_rows(2));
    let mut worker = Worker::with_parts(store, FakeJudge::default(), FakeThumbnails::default());
    worker.set_clock(test_now);
    worker.set_gap(Duration::from_secs(60));
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        trigger.cancel();
    });
    let outcome = tokio::time::timeout(Duration::from_secs(2), worker.pass(&cancel))
        .await
        .expect("must not wait for full gap");
    assert_matches!(outcome, Err(WorkerError::Cancelled));
}

#[tokio::test]
async fn cancel_while_downloading_thumbnail_returns_cancelled() {
    let store = FakeStore::with_rows(unknown_rows(1));
    let thumbs = BlockingThumbnails::default();
    let started = Arc::clone(&thumbs.started);
    let mut worker = Worker::with_parts(store, FakeJudge::default(), thumbs);
    worker.set_clock(test_now);
    worker.set_gap(Duration::ZERO);
    let cancel = CancellationToken::new();
    spawn_cancel_after_notify(started, cancel.clone());
    let outcome = tokio::time::timeout(Duration::from_secs(2), worker.pass(&cancel))
        .await
        .expect("must abort thumbnail download");
    assert_matches!(outcome, Err(WorkerError::Cancelled));
}

#[tokio::test]
async fn cancel_while_judge_deciding_returns_cancelled() {
    let store = FakeStore::with_rows(unknown_rows(1));
    let judge = BlockingJudge::default();
    let started = Arc::clone(&judge.started);
    let mut worker = Worker::with_parts(store, judge, FakeThumbnails::default());
    worker.set_clock(test_now);
    worker.set_gap(Duration::ZERO);
    let cancel = CancellationToken::new();
    spawn_cancel_after_notify(started, cancel.clone());
    let outcome = tokio::time::timeout(Duration::from_secs(2), worker.pass(&cancel))
        .await
        .expect("must abort judge call");
    assert_matches!(outcome, Err(WorkerError::Cancelled));
}
