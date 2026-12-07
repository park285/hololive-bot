use std::collections::VecDeque;
use std::future::{self, Future};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hololive_shared::valkey::Error as ValkeyError;
use iris_client::Error as IrisError;
use tokio_util::sync::CancellationToken;

use super::support::{FakeRoomDir, MemoryOutbox, StubService};
use crate::bot::handlers::{NoticeDeps, ScheduleNoticeRepo, SchedulePosterNotifier};
use crate::bot::orchestration::lifecycle::{
    BotLifecycle, IrisReady, LifecycleConfig, LifecycleError, ReadyCache,
};
use crate::bot::orchestration::notice_runner::NoticeRunner;
use crate::bot::orchestration::transport::{NoticeReplySink, OutboxTransport};
use crate::scheduleposter::{self, Card, CardRequest, Notice, NoticeStatus};

type NoticeQueue = Mutex<VecDeque<Result<Option<Notice>, scheduleposter::Error>>>;

struct StubValkey(bool);

impl ReadyCache for StubValkey {
    fn ping(&self) -> impl Future<Output = Result<(), ValkeyError>> + Send {
        future::ready(if self.0 {
            Ok(())
        } else {
            Err(ValkeyError::NotReady)
        })
    }
}

struct StubIris {
    attempts_to_ready: Option<usize>,
    calls: AtomicUsize,
}

impl IrisReady for StubIris {
    fn ping(&self) -> impl Future<Output = Result<(), IrisError>> + Send {
        let count = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        future::ready(match self.attempts_to_ready {
            Some(target) if count >= target => Ok(()),
            _ => Err(IrisError::invalid_input("not ready")),
        })
    }
}

fn fast_config() -> LifecycleConfig {
    LifecycleConfig {
        valkey_timeout: Duration::from_millis(50),
        iris_wait_timeout: Duration::from_millis(80),
        iris_ping_interval: Duration::from_millis(10),
        iris_ping_timeout: Duration::from_millis(20),
    }
}

#[tokio::test]
async fn lifecycle_fails_fast_on_valkey_and_warns_through_iris_timeout() {
    let failing = BotLifecycle::with_config(
        StubValkey(false),
        StubIris {
            attempts_to_ready: Some(1),
            calls: AtomicUsize::new(0),
        },
        "http://iris",
        fast_config(),
    );
    let token = CancellationToken::new();
    let err = failing
        .start(&token)
        .await
        .expect_err("valkey fail must be fatal");
    assert!(matches!(err, LifecycleError::ValkeyNotReady(_)));

    let tolerant = BotLifecycle::with_config(
        StubValkey(true),
        StubIris {
            attempts_to_ready: None,
            calls: AtomicUsize::new(0),
        },
        "http://iris",
        fast_config(),
    );
    let token = CancellationToken::new();
    let cancel = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        cancel.cancel();
    });
    tolerant
        .start(&token)
        .await
        .expect("iris timeout must warn and continue until cancelled");
}

struct ScriptedNotices(NoticeQueue);

impl ScheduleNoticeRepo for ScriptedNotices {
    fn claim_notice(
        &self,
        _lease: Duration,
    ) -> impl Future<Output = Result<Option<Notice>, scheduleposter::Error>> + Send {
        future::ready(
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front()
                .unwrap_or(Ok(None)),
        )
    }

    fn notice_change_posts(
        &self,
        _n: &Notice,
    ) -> impl Future<Output = Result<Vec<i64>, scheduleposter::Error>> + Send {
        future::ready(Ok(Vec::new()))
    }

    fn settle_notice(
        &self,
        _n: &Notice,
        _s: NoticeStatus,
        _r: i32,
    ) -> impl Future<Output = Result<(), scheduleposter::Error>> + Send {
        future::ready(Ok(()))
    }

    fn member_poster_rows(
        &self,
        _poster_id: i64,
        _request: &CardRequest,
    ) -> impl Future<Output = Result<Option<Card>, scheduleposter::Error>> + Send {
        future::ready(Ok(None))
    }
}

#[tokio::test]
async fn notice_runner_drains_and_stops_on_cancellation() {
    let outbox = Arc::new(MemoryOutbox::default());
    let transport = Arc::new(OutboxTransport::new(outbox, None::<FakeRoomDir>, false));
    let notifier = SchedulePosterNotifier::new(NoticeDeps {
        notices: ScriptedNotices(Mutex::new(VecDeque::from([Ok(None)]))),
        lookup: StubService::default(),
        cards: StubService::default(),
        rooms: StubService::default(),
        sink: NoticeReplySink::new(transport),
    });
    let runner = NoticeRunner::with_interval(notifier, Duration::from_secs(60));
    let shutdown = CancellationToken::new();
    let trigger = shutdown.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        trigger.cancel();
    });
    runner.run(&shutdown).await;
}
