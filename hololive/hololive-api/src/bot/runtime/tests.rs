use std::collections::VecDeque;
use std::future::Future;
use std::num::NonZeroU32;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use hololive_bot_durability::durability::fixture;
use hololive_bot_durability::durability::{
    CommandExecutionStatus, HandoffStatus, InboxMessage, ReplyOutboxEntry, ReplyOutboxRepository,
    ReplyPolicy, Store, SubmitStatus, WebhookNonceStore, message_identity,
};
use hololive_http::httpserver::{Extra, Router, RuntimeRoutes, Trust};
use hololive_shared::health::Health;
use hololive_shared::metrics::Families;
use hololive_shared::secret::Secret;
use hololive_store::iris::Lookup;
use http::header::{CONTENT_TYPE, LOCATION, REFERER, USER_AGENT, VARY};
use http::{Method, Request, StatusCode};
use http_body_util::Empty;
use hyper::body::{Body, Frame};
use iris_client::webhooksign::sign_request;
use iris_client::{
    Error as IrisError, ErrorKind, HEADER_IRIS_MESSAGE_ID, HEADER_IRIS_NONCE, HttpError,
    ReplyAcceptedResponse, ReplyFile, ReplyMeta, ReplyState, ReplyStatusSnapshot, TextOptions,
    TransportError,
};
use kakaotalk_bot::SendReceipt;
use kakaotalk_bot_runtime::{DeliveryOutcome, MockSender, Sender};
use tempfile::TempDir;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use workercontract::Counters;

use super::durable::handoff::{
    HandoffDecision, HandoffOutcome, decide_handoff, next_step, reconcile_batch,
};
use super::durable::maintenance::maintain_once;
use super::durable::outbox::{self, Step};
use super::durable::retry::retry_delay;
use super::durable::{
    DurableConfig, DurableRepos, DurableState, DurableStateInit, Inbound, MessageProcessor,
    ReplyDeliveryClient, inbox::process_next as process_next_inbox,
};
use super::metrics::{DurableMetrics, DurableQueue, OwnershipReason, WebhookMetrics};
use super::shortlink;
use super::webhook::{self, AcceptFn, DurableAdmitter, HandlerParams};
use crate::bot::official;
use crate::bot::orchestration::ProcessError;
use crate::bot::orchestration::transport::{ReplyClient, StoredReply, StoredReplyKind};
use crate::config::WebhookConfig;

const WEBHOOK_TOKEN: &str = "secret-webhook-token";

mod inbox_ownership;
mod official_images;
mod outbox_grants;
mod outbox_readiness;
mod shortlink_scrapers;
mod shutdown_drain;
mod stream_pages;

fn temp_store_path(dir: &TempDir) -> std::path::PathBuf {
    dir.path().join("durable").join("bot.sqlite")
}

async fn open_store() -> (TempDir, Store) {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Store::open(temp_store_path(&dir))
        .await
        .expect("open store");
    (dir, store)
}

fn default_policy() -> ReplyPolicy {
    ReplyPolicy::new(NonZeroU32::new(3).expect("nz"), Duration::from_hours(1)).expect("policy")
}

type TestState = Arc<DurableState<FakeBot, FakeIris>>;
type BotResultQueue = Mutex<Option<Result<(), ProcessError>>>;
type SendResultQueue = Mutex<VecDeque<Result<ReplyAcceptedResponse, IrisError>>>;
type StatusResultQueue = Mutex<VecDeque<Result<ReplyStatusSnapshot, IrisError>>>;

struct FakeBot {
    calls: AtomicUsize,
    hold: Option<Notify>,
    result: BotResultQueue,
}

impl FakeBot {
    fn succeed() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            hold: None,
            result: Mutex::new(Some(Ok(()))),
        }
    }

    fn held() -> Self {
        Self {
            hold: Some(Notify::new()),
            ..Self::succeed()
        }
    }
}

impl MessageProcessor for FakeBot {
    async fn process(&self, _message: &Inbound) -> Result<(), ProcessError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(hold) = &self.hold {
            hold.notified().await;
        }
        self.result
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .unwrap_or(Ok(()))
    }
}

struct ObservedStatus {
    request: String,
    finish: tokio::sync::oneshot::Sender<()>,
}

struct FakeIris {
    unavailable: AtomicBool,
    probes: AtomicUsize,
    probe_wait: Option<Arc<Notify>>,
    send_results: SendResultQueue,
    status_results: StatusResultQueue,
    observe_status: Option<tokio::sync::mpsc::UnboundedSender<ObservedStatus>>,
}

impl FakeIris {
    fn new(
        sends: Vec<Result<ReplyAcceptedResponse, IrisError>>,
        statuses: Vec<Result<ReplyStatusSnapshot, IrisError>>,
    ) -> Self {
        Self {
            unavailable: AtomicBool::new(false),
            probes: AtomicUsize::new(0),
            probe_wait: None,
            send_results: Mutex::new(VecDeque::from(sends)),
            status_results: Mutex::new(VecDeque::from(statuses)),
            observe_status: None,
        }
    }
}

impl ReplyClient for FakeIris {
    fn send_message(
        &self,
        _room: &str,
        _message: &str,
        _options: &TextOptions,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> {
        std::future::ready(
            self.send_results
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front()
                .expect("send result"),
        )
    }

    fn send_rich_text(
        &self,
        _room: &str,
        _markdown: &str,
        _options: &TextOptions,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send {
        std::future::ready(Ok(ReplyAcceptedResponse::default()))
    }

    fn send_image(
        &self,
        _room: &str,
        _image: Bytes,
        _options: &iris_client::ImageOptions,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send {
        std::future::ready(Ok(ReplyAcceptedResponse::default()))
    }

    fn send_multiple_images(
        &self,
        _room: &str,
        _images: &[Bytes],
        _meta: &ReplyMeta,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send {
        std::future::ready(Ok(ReplyAcceptedResponse::default()))
    }

    fn send_file(
        &self,
        _room: &str,
        _file: &ReplyFile,
        _options: &iris_client::FileOptions,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send {
        std::future::ready(Ok(ReplyAcceptedResponse::default()))
    }
}

impl ReplyDeliveryClient for FakeIris {
    async fn probe_ready(&self) -> Result<(), IrisError> {
        self.probes.fetch_add(1, Ordering::Relaxed);
        if let Some(wait) = &self.probe_wait {
            wait.notified().await;
        }
        if self.unavailable.load(Ordering::Relaxed) {
            return Err(IrisError::http(HttpError::new(
                503,
                "/ready",
                "unavailable",
            )));
        }
        Ok(())
    }

    async fn get_reply_status(&self, request_id: &str) -> Result<ReplyStatusSnapshot, IrisError> {
        if let Some(observe) = &self.observe_status {
            let (finish, resume) = tokio::sync::oneshot::channel();
            observe
                .send(ObservedStatus {
                    request: request_id.to_owned(),
                    finish,
                })
                .expect("observer");
            let _ = resume.await;
            return Ok(status_snapshot(
                request_id,
                ReplyState::HandoffCompleted,
                None,
            ));
        }
        self.status_results
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .expect("status result")
    }
}

fn test_durable_config() -> DurableConfig {
    DurableConfig {
        inbox_workers: 1,
        outbox_workers: 1,
        inbox_enabled: true,
        outbox_enabled: true,
        handler_timeout: Duration::from_secs(5),
        dispatch_budget: Duration::from_secs(5),
        outbox_claim_lease: Duration::from_secs(10),
        heartbeat_every: Duration::from_millis(40),
        claim_lease: Duration::from_secs(5),
        ownership_safety_margin: Duration::from_millis(500),
        heartbeat_retry_delay: Duration::from_millis(20),
        heartbeat_attempt_budget: Duration::from_secs(2),
        inbox_poll_every: Duration::from_millis(50),
        outbox_poll_every: Duration::from_millis(50),
        maintenance_every: Duration::from_millis(100),
        inbox_retry_after: Duration::from_millis(50),
        outbox_retry_after: Duration::from_millis(100),
        inbox_max_attempts: NonZeroU32::new(3).expect("nz"),
        outbox_max_attempts: NonZeroU32::new(3).expect("nz"),
        settlement_timeout: Duration::from_secs(5),
        terminal_retention: Duration::from_hours(24 * 14),
        manual_review_retention: Duration::from_hours(24 * 30),
    }
}

fn build_state(
    store: &Store,
    config: DurableConfig,
    bot: Arc<FakeBot>,
    iris: Arc<FakeIris>,
) -> TestState {
    let outbox = ReplyOutboxRepository::new(store.clone(), default_policy());
    let repos = DurableRepos::new(store, outbox);
    DurableState::new(DurableStateInit {
        config,
        repos,
        bot,
        iris,
        official: None,
        outbox_wake: Arc::new(Notify::new()),
        outbox_totals: Arc::new(Counters::default()),
        metrics: Arc::new(DurableMetrics::default()),
    })
}

fn runtime_with_extra(extra: Extra) -> Router {
    Router::runtime(
        Arc::new(Health::new("test")),
        hololive_http::exposition::Sources::default().metrics(),
        RuntimeRoutes {
            api_key: Secret::new("api-secret"),
            extra: Some(extra),
            trust: Trust::RemoteAddrOnly,
            ..RuntimeRoutes::default()
        },
    )
}

async fn assert_shortlink_redirect(router: &Router) {
    let req = Request::builder()
        .method(Method::GET)
        .uri("/l/dQw4w9WgXcQ")
        .header(USER_AGENT, "KAKAOTALK 26.1.0")
        .body(Empty::<Bytes>::new())
        .expect("req");
    let reply = router.respond(req, None).await;
    assert_eq!(reply.status(), StatusCode::FOUND);
    assert_eq!(reply.headers().get(REFERER), None);
    for (name, expected) in [
        (LOCATION.as_str(), "https://youtube.com/watch?v=dQw4w9WgXcQ"),
        ("referrer-policy", "no-referrer"),
        (VARY.as_str(), "User-Agent"),
        ("cache-control", "no-store, max-age=0"),
        ("pragma", "no-cache"),
    ] {
        assert_eq!(reply.headers()[name], expected);
    }
    let robots = reply.headers()["x-robots-tag"].to_str().expect("robots");
    assert!(robots.contains("noindex"));
}

#[tokio::test]
async fn shortlink_redirects_blocks_scraper_and_respects_closing() {
    let closing = Arc::new(AtomicBool::new(false));
    let router = runtime_with_extra(shortlink::extra(Arc::clone(&closing)));
    assert_shortlink_redirect(&router).await;

    for method in [Method::GET, Method::HEAD] {
        let scraper = Request::builder()
            .method(method)
            .uri("/l/dQw4w9WgXcQ")
            .header(USER_AGENT, "facebookexternalhit/1.1; KakaoTalk-Scrap/1.0")
            .body(Empty::<Bytes>::new())
            .expect("req");
        let denied = router.respond(scraper, None).await;
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        assert!(denied.headers().get(LOCATION).is_none());
    }

    let bad = Request::builder()
        .method(Method::GET)
        .uri("/l/not-valid")
        .body(Empty::<Bytes>::new())
        .expect("req");
    assert_eq!(
        router.respond(bad, None).await.status(),
        StatusCode::NOT_FOUND
    );

    closing.store(true, Ordering::Release);
    let closed_req = Request::builder()
        .method(Method::GET)
        .uri("/l/dQw4w9WgXcQ")
        .body(Empty::<Bytes>::new())
        .expect("req");
    assert_eq!(
        router.respond(closed_req, None).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

fn signed_webhook_request(message_id: &str, body: &'static str) -> Request<Bytes> {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri("https://bot.example/webhook/iris")
        .header(CONTENT_TYPE, "application/json")
        .header(HEADER_IRIS_MESSAGE_ID, message_id)
        .body(Bytes::from_static(body.as_bytes()))
        .expect("request");
    sign_request(&mut req, WEBHOOK_TOKEN).expect("sign request");
    req
}

struct WebhookHarness {
    totals: Arc<Counters>,
    metrics: Arc<WebhookMetrics>,
    handler: Arc<webhook::WebhookHandler>,
    router: Router,
}

fn build_webhook_harness(store: &Store) -> WebhookHarness {
    let wake = Arc::new(Notify::new());
    let totals = Arc::new(Counters::default());
    let metrics = Arc::new(WebhookMetrics::default());
    let accept: AcceptFn = Arc::new(|_| true);
    let admitter = DurableAdmitter::new(
        hololive_bot_durability::durability::InboxRepository::new(store.clone()),
        wake,
        Some(accept),
        Arc::clone(&totals),
    );
    let cfg = WebhookConfig {
        max_body_bytes: 256,
        dedup_timeout: Duration::from_secs(2),
    };
    let handler = webhook::build_handler(HandlerParams {
        token: WEBHOOK_TOKEN,
        webhook: cfg,
        admitter,
        nonce_store: WebhookNonceStore::new(store.clone()),
        metrics: &metrics,
    })
    .expect("handler");
    let closing = Arc::new(AtomicBool::new(false));
    let router = runtime_with_extra(webhook::extra_route(Arc::clone(&handler), closing));
    WebhookHarness {
        totals,
        metrics,
        handler,
        router,
    }
}

async fn assert_oversize_and_get_rejected(router: &Router) {
    let huge = "x".repeat(512);
    let mut big_req = Request::builder()
        .method(Method::POST)
        .uri("https://bot.example/webhook/iris")
        .header(CONTENT_TYPE, "application/json")
        .header(HEADER_IRIS_MESSAGE_ID, "m-big")
        .body(Bytes::from(format!(
            r#"{{"messageId":"m-big","text":"{huge}"}}"#
        )))
        .expect("req");
    sign_request(&mut big_req, WEBHOOK_TOKEN).expect("sign");
    assert_eq!(
        router
            .respond(big_req.map(http_body_util::Full::new), None)
            .await
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let get_req = Request::builder()
        .method(Method::GET)
        .uri("https://bot.example/webhook/iris")
        .body(http_body_util::Full::new(Bytes::new()))
        .expect("req");
    assert_eq!(
        router.respond(get_req, None).await.status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
}

#[tokio::test]
async fn webhook_route_admits_dedupes_enforces_limit_and_reports_metrics() {
    let (_dir, store) = open_store().await;
    let harness = build_webhook_harness(&store);
    let body = r#"{"messageId":"m-1","text":"!라이브","room":"100","sender":"u","userId":"u1"}"#;
    let first = signed_webhook_request("m-1", body);
    let nonce = first.headers()[HEADER_IRIS_NONCE]
        .to_str()
        .expect("nonce")
        .to_owned();
    assert_ne!(nonce, "");
    assert_eq!(
        harness
            .router
            .respond(first.map(http_body_util::Full::new), None)
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(harness.totals.snapshot().admissions.accepted, 1);

    let dup_req = signed_webhook_request("m-1", body);
    assert_eq!(
        harness
            .router
            .respond(dup_req.map(http_body_util::Full::new), None)
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(harness.totals.snapshot().admissions.duplicate, 1);

    assert_oversize_and_get_rejected(&harness.router).await;
    let mut families = Families::default();
    harness.metrics.export(&mut families);
    let rendered = String::from_utf8(families.render()).expect("utf8");
    assert!(rendered.contains("hololive_bot_webhook_accepted_total 1\n"));
    assert!(rendered.contains("hololive_bot_webhook_duplicates_total 1\n"));
    assert!(rendered.contains("hololive_bot_webhook_signature_v3_validated_total 2\n"));
    assert!(rendered.contains("hololive_bot_webhook_bad_request_total 1\n"));

    harness.handler.close().await;
    store.close().await.expect("close");
}

struct TimedOutBody;

impl Body for TimedOutBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        Poll::Ready(Some(Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "request body read timed out",
        ))))
    }
}

#[tokio::test]
async fn webhook_body_read_timeout_is_request_timeout() {
    let (_dir, store) = open_store().await;
    let harness = build_webhook_harness(&store);
    let mut unsigned = signed_webhook_request("m-unsigned", r#"{"messageId":"m-unsigned"}"#);
    unsigned.headers_mut().remove("x-iris-signature");
    let reply = harness
        .router
        .respond(unsigned.map(|_| TimedOutBody), None)
        .await;
    assert_eq!(reply.status(), StatusCode::UNAUTHORIZED);
    let signed = signed_webhook_request("m-slow", r#"{"messageId":"m-slow"}"#);
    let reply = harness
        .router
        .respond(signed.map(|_| TimedOutBody), None)
        .await;
    assert_eq!(reply.status(), StatusCode::REQUEST_TIMEOUT);
    assert_eq!(harness.totals.snapshot().admissions.accepted, 0);
    harness.handler.close().await;
    store.close().await.expect("close");
}

async fn admit_test_inbox(
    state: &DurableState<FakeBot, FakeIris>,
    id: &str,
    room: &str,
    payload: &str,
) {
    state
        .repos
        .inbox
        .admit(&InboxMessage {
            message_id: message_identity(id),
            room_id: room.to_owned(),
            ordering_key: format!("room:{room}"),
            payload: payload.to_owned(),
        })
        .await
        .expect("admit");
}

#[tokio::test]
async fn durable_inbox_executes_handles_poison_and_cancels_on_lost_lease() {
    let (_dir, store) = open_store().await;
    let bot = Arc::new(FakeBot::succeed());
    let state = build_state(
        &store,
        test_durable_config(),
        Arc::clone(&bot),
        Arc::new(FakeIris::new(vec![], vec![])),
    );
    let ok_payload = r#"{"messageId":"m-ok","text":"hi","room":"10","sender":"s","userId":"u"}"#;
    admit_test_inbox(&state, "m-ok", "10", ok_payload).await;
    admit_test_inbox(&state, "m-bad", "11", "{}").await;

    let stop = CancellationToken::new();
    let wake = Arc::clone(&state.wakeups.inbox);
    assert!(process_next_inbox(&state, &stop, &wake).await);
    assert!(process_next_inbox(&state, &stop, &wake).await);
    assert!(!process_next_inbox(&state, &stop, &wake).await);
    assert_eq!(bot.calls.load(Ordering::SeqCst), 1);
    let cmd = state
        .repos
        .commands
        .state(&message_identity("m-ok"))
        .await
        .expect("cmd state")
        .expect("row");
    assert_eq!(cmd.status, CommandExecutionStatus::Succeeded);
    let totals = state.inbox_totals.snapshot();
    assert_eq!(totals.attempts.success, 1);
    assert_eq!(totals.attempts.failed, 1);
    store.close().await.expect("close");
}

#[tokio::test]
async fn durable_inbox_cancels_when_ownership_unconfirmed() {
    let (_dir, store) = open_store().await;
    let config = test_durable_config();
    let lease = config.claim_lease;
    let bot = Arc::new(FakeBot::held());
    let mut state = build_state(
        &store,
        config,
        Arc::clone(&bot),
        Arc::new(FakeIris::new(vec![], vec![])),
    );
    let before = time::OffsetDateTime::now_utc();
    Arc::get_mut(&mut state).expect("exclusive state").now = Arc::new(move || {
        if bot.calls.load(Ordering::SeqCst) == 0 {
            before
        } else {
            time::OffsetDateTime::now_utc() + lease
        }
    });
    let payload = r#"{"messageId":"m-unc","text":"hi","room":"12","sender":"s","userId":"u"}"#;
    admit_test_inbox(&state, "m-unc", "12", payload).await;
    let stop = CancellationToken::new();
    let wake = Arc::clone(&state.wakeups.inbox);
    assert!(process_next_inbox(&state, &stop, &wake).await);
    assert_eq!(state.bot.calls.load(Ordering::SeqCst), 1);
    assert_eq!(state.inbox_totals.snapshot().attempts.canceled, 1);
    let mut fam = Families::default();
    state.metrics.export(&mut fam);
    let text = String::from_utf8(fam.render()).expect("utf8");
    assert!(
        text.contains(
            r#"bot_durable_ownership_cancellation_total{reason="ownership_unconfirmed"} 1"#
        )
    );
    assert!(text.contains("bot_durable_command_outcome_unknown_total 1"));
    store.close().await.expect("close");
}

fn accepted_reply(request_id: &str) -> ReplyAcceptedResponse {
    let mut accepted = ReplyAcceptedResponse::default();
    accepted.success = true;
    accepted.delivery = "queued".to_owned();
    accepted.request_id = request_id.to_owned();
    accepted
}

fn status_snapshot(
    request_id: &str,
    state: ReplyState,
    reason: Option<&str>,
) -> ReplyStatusSnapshot {
    let mut snapshot = ReplyStatusSnapshot::default();
    snapshot.request_id = request_id.to_owned();
    snapshot.state = state;
    snapshot.reason = reason.map(str::to_owned);
    snapshot
}

fn sample_text_reply_json() -> String {
    serde_json::to_string(&StoredReply {
        file_name: String::new(),
        kind: StoredReplyKind::Text,
        message: "hello".to_owned(),
        thread_id: String::new(),
        image_content_type: String::new(),
    })
    .expect("json")
}

async fn process_next_outbox(state: &TestState, stop: &CancellationToken, wake: &Notify) -> bool {
    loop {
        match outbox::process_next(state, stop, wake).await {
            Step::Idle => return false,
            Step::Progress => return true,
            Step::Probing => {
                wake.notify_one();
                state
                    .iris_gate
                    .refresh(state.iris.as_ref(), stop, &state.metrics)
                    .await;
            }
        }
    }
}

async fn stage_handoff(state: &TestState, stop: &CancellationToken, i: usize) {
    let entry = ReplyOutboxEntry {
        message_id: message_identity(&format!("m-{i}")),
        phase: "reply".to_owned(),
        ordinal: 0,
        room_id: (100 + i).to_string(),
        payload: sample_text_reply_json(),
        images: Vec::new(),
        client_request_id: format!("req_out_{i:04}"),
    };
    state.repos.outbox.insert(&entry).await.expect("insert");
    assert!(process_next_outbox(state, stop, &state.wakeups.outbox).await);
}

fn observed_handoffs(
    store: &Store,
    count: usize,
    config: DurableConfig,
) -> (
    TestState,
    tokio::sync::mpsc::UnboundedReceiver<ObservedStatus>,
) {
    let (observe, seen) = tokio::sync::mpsc::unbounded_channel();
    let sends = (0..count)
        .map(|i| Ok(accepted_reply(&format!("iris-{i}"))))
        .collect();
    let mut iris = FakeIris::new(sends, vec![]);
    iris.observe_status = Some(observe);
    (
        build_state(store, config, Arc::new(FakeBot::succeed()), Arc::new(iris)),
        seen,
    )
}

#[tokio::test]
async fn a_slow_status_does_not_hold_the_next_handoff_batch_past_the_write_deadline() {
    let (_dir, store) = open_store().await;
    let budget = Duration::from_secs(1);
    let (state, mut seen) = observed_handoffs(
        &store,
        33,
        DurableConfig {
            settlement_timeout: budget,
            ..test_durable_config()
        },
    );
    let stop = CancellationToken::new();
    for i in 0..33 {
        stage_handoff(&state, &stop, i).await;
    }
    tokio::time::sleep(Duration::from_millis(270)).await;
    let run = reconcile_batch(&state, &stop);
    tokio::pin!(run);
    let observe_all = async {
        let mut batch = std::collections::HashMap::new();
        for _ in 0..32 {
            let status = seen.recv().await.expect("status request");
            assert!(batch.insert(status.request, status.finish).is_none());
        }
        tokio::time::sleep(budget + Duration::from_millis(50)).await;
        batch
            .remove("iris-1")
            .expect("first released check")
            .send(())
            .expect("release");
        let last = seen.recv().await.expect("refill");
        assert_eq!(last.request, "iris-32");
        (batch, last)
    };
    let _held = tokio::select! {
        held = observe_all => held,
        _ = &mut run => panic!("the slow query must still be running"),
        () = tokio::time::sleep(Duration::from_secs(4)) => panic!("refill waited for the slow query"),
    };
    stop.cancel();
    assert!(run.await);
    store.close().await.expect("close");
}

#[tokio::test]
async fn a_finished_check_does_not_block_new_rooms_while_another_check_is_live() {
    let (_dir, store) = open_store().await;
    let elapsed = Arc::new(AtomicU64::new(0));
    let clock = Arc::clone(&elapsed);
    let start = time::OffsetDateTime::now_utc();
    let store =
        store.with_clock(move || start + Duration::from_millis(clock.load(Ordering::SeqCst)));
    let (state, mut seen) = observed_handoffs(&store, 3, test_durable_config());
    let producer = build_state(
        &store,
        test_durable_config(),
        Arc::clone(&state.bot),
        Arc::clone(&state.iris),
    );
    let stop = CancellationToken::new();
    stage_handoff(&producer, &stop, 0).await;
    elapsed.store(300, Ordering::SeqCst);
    let run = reconcile_batch(&state, &stop);
    tokio::pin!(run);
    let overlap = async {
        let first = seen.recv().await.expect("first");
        assert_eq!(first.request, "iris-0");
        elapsed.store(10_000, Ordering::SeqCst);
        stage_handoff(&producer, &stop, 1).await;
        elapsed.store(10_300, Ordering::SeqCst);
        state.wakeups.handoff.notify_one();
        let second = seen.recv().await.expect("second");
        assert_eq!(second.request, "iris-1");
        elapsed.store(16_000, Ordering::SeqCst);
        stage_handoff(&producer, &stop, 2).await;
        elapsed.store(16_300, Ordering::SeqCst);
        first.finish.send(()).expect("complete first");
        let third = seen.recv().await.expect("automatic refill");
        assert_eq!(third.request, "iris-2");
        assert_eq!(
            outbox_row(&store, "message:m-0").await.0,
            "handoff_completed"
        );
        (second, third)
    };
    let _held = tokio::select! {
        held = overlap => held,
        _ = &mut run => panic!("the second check must still be running"),
        () = tokio::time::sleep(Duration::from_secs(4)) => panic!("completed claim blocked the third room"),
    };
    stop.cancel();
    assert!(run.await);
    store.close().await.expect("close");
}

#[tokio::test]
async fn durable_outbox_and_handoff_cover_dispatch_decisions_and_maintenance() {
    let (_dir, store) = open_store().await;
    let iris = Arc::new(FakeIris::new(
        vec![Ok(accepted_reply("iris-req-1"))],
        vec![Ok(status_snapshot(
            "iris-req-1",
            ReplyState::HandoffCompleted,
            None,
        ))],
    ));
    let state = build_state(
        &store,
        test_durable_config(),
        Arc::new(FakeBot::succeed()),
        iris,
    );
    let entry = ReplyOutboxEntry {
        message_id: message_identity("m-out"),
        phase: "reply".to_owned(),
        ordinal: 0,
        room_id: "100".to_owned(),
        payload: sample_text_reply_json(),
        images: Vec::new(),
        client_request_id: "req_out_0001".to_owned(),
    };
    state.repos.outbox.insert(&entry).await.expect("insert");

    let stop = CancellationToken::new();
    let wake = Arc::clone(&state.wakeups.outbox);
    assert!(process_next_outbox(&state, &stop, &wake).await);
    assert_eq!(state.outbox_totals.snapshot().attempts.success, 1);

    tokio::time::sleep(Duration::from_millis(270)).await;
    assert!(reconcile_batch(&state, &stop).await);
    maintain_once(&state).await;
    state.metrics.record_claim_idle(DurableQueue::ReplyHandoff);
    state
        .metrics
        .record_ownership_cancellation(OwnershipReason::Lost);

    let mut families = Families::default();
    state.metrics.export(&mut families);
    let text = String::from_utf8(families.render()).expect("utf8");
    assert!(text.contains("bot_reply_outbox_manual_review_snapshot_success 1"));
    assert!(text.contains(r#"bot_durable_claim_idle_total{queue="reply_handoff"} 1"#));
    assert!(
        text.contains(r#"bot_durable_ownership_cancellation_total{reason="ownership_lost"} 1"#)
    );
    assert_eq!(next_step(Duration::ZERO), Duration::from_millis(250));
    store.close().await.expect("close");
}

#[test]
fn retry_delay_doubles_per_attempt_and_adds_the_drawn_jitter() {
    assert_eq!(
        retry_delay(SubmitStatus::Dead, 1, Duration::from_secs(1), u64::MAX),
        Duration::ZERO
    );
    assert_eq!(
        retry_delay(
            SubmitStatus::RetryablePreDispatch,
            2,
            Duration::from_secs(1),
            0
        ),
        Duration::from_secs(2)
    );
    assert_eq!(
        retry_delay(SubmitStatus::OutcomeUnknown, 2, Duration::from_secs(1), 500),
        Duration::from_millis(2500)
    );
}

#[test]
fn handoff_decision_covers_iris_errors_and_failed_statuses() {
    let base_claim = fixture::handoff_claim(1, Duration::from_secs(1), false);
    let not_found = IrisError::http(HttpError::new(404, "/status", "not found"));
    assert_eq!(
        decide_handoff(
            &base_claim,
            Lookup::Failed(&not_found),
            Duration::from_secs(30),
            3
        ),
        HandoffDecision::Settle(HandoffOutcome {
            status: HandoffStatus::ManualReview,
            last_error: "handoff_status_missing",
        })
    );
    let mismatch = IrisError::transport(TransportError::new(
        "get_reply_status",
        "/status",
        true,
        Some(IrisError::from_kind(ErrorKind::ReplyStatusIdentityMismatch)),
    ));
    assert_eq!(
        decide_handoff(
            &base_claim,
            Lookup::Failed(&mismatch),
            Duration::from_secs(30),
            3
        ),
        HandoffDecision::Settle(HandoffOutcome {
            status: HandoffStatus::ManualReview,
            last_error: "handoff_outcome_unknown",
        })
    );
    let room_not_joined = status_snapshot("req-1", ReplyState::Failed, Some("room_not_joined"));
    assert_eq!(
        decide_handoff(
            &base_claim,
            Lookup::Found(&room_not_joined),
            Duration::from_secs(30),
            3
        ),
        HandoffDecision::Settle(HandoffOutcome {
            status: HandoffStatus::Dead,
            last_error: "handoff_room_not_joined",
        })
    );
}

#[test]
fn handoff_decision_covers_retries_exhaustion_and_horizon() {
    let base_claim = fixture::handoff_claim(1, Duration::from_secs(1), false);
    let failed_retry = status_snapshot("req-1", ReplyState::Failed, None);
    assert_eq!(
        decide_handoff(
            &base_claim,
            Lookup::Found(&failed_retry),
            Duration::from_secs(30),
            3
        ),
        HandoffDecision::Settle(HandoffOutcome {
            status: HandoffStatus::RetryablePreDispatch,
            last_error: "handoff_failed",
        })
    );
    let exhausted = fixture::handoff_claim(3, Duration::from_secs(1), false);
    assert_eq!(
        decide_handoff(
            &exhausted,
            Lookup::Found(&failed_retry),
            Duration::from_secs(30),
            3
        ),
        HandoffDecision::Settle(HandoffOutcome {
            status: HandoffStatus::Dead,
            last_error: "handoff_failed",
        })
    );
    let pending = status_snapshot("req-1", ReplyState::InFlight, None);
    assert_eq!(
        decide_handoff(
            &base_claim,
            Lookup::Found(&pending),
            Duration::from_secs(30),
            3
        ),
        HandoffDecision::Reschedule
    );
    let past_horizon = fixture::handoff_claim(1, Duration::from_secs(30), false);
    assert_eq!(
        decide_handoff(
            &past_horizon,
            Lookup::Found(&pending),
            Duration::from_secs(30),
            3
        ),
        HandoffDecision::Settle(HandoffOutcome {
            status: HandoffStatus::ManualReview,
            last_error: "handoff_unconfirmed",
        })
    );
}

#[test]
fn handoff_decision_counts_replay_grants_and_stops_after_the_replay_window() {
    let failed = status_snapshot("req-1", ReplyState::Failed, None);
    for (attempts, replay_window_closed, grants, status) in [
        (1, true, 0, HandoffStatus::Dead),
        (3, false, 1, HandoffStatus::RetryablePreDispatch),
        (4, false, 1, HandoffStatus::Dead),
    ] {
        let mut claim =
            fixture::handoff_claim(attempts, Duration::from_secs(1), replay_window_closed);
        claim.operator_replay_grants = grants;
        assert_eq!(
            decide_handoff(&claim, Lookup::Found(&failed), Duration::from_secs(30), 3),
            HandoffDecision::Settle(HandoffOutcome {
                status,
                last_error: "handoff_failed",
            }),
            "attempts={attempts} grants={grants}"
        );
    }
}

fn official_callback_json(token: &str) -> String {
    let received_at_ms = u64::try_from(
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("clock")
            .as_millis(),
    )
    .expect("millis");
    let reply = official::CallbackReply::build(
        official::components(&[official::Item::Text("hello".to_owned())], false),
        official::Callback {
            token: token.to_owned(),
            received_at_ms,
        },
        false,
    )
    .expect("reply");
    serde_json::to_string(&reply).expect("json")
}

async fn outbox_row(store: &Store, message_id: &'static str) -> (String, bool) {
    fixture::read(store, move |connection| {
        connection.query_row(
            "SELECT status, payload IS NULL FROM bot_reply_outbox WHERE message_id = ?1",
            [message_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    })
    .await
    .expect("outbox row")
}

fn official_state(store: &Store, mock: &Arc<MockSender>) -> TestState {
    let outbox = ReplyOutboxRepository::new(store.clone(), default_policy());
    DurableState::new(DurableStateInit {
        config: test_durable_config(),
        repos: DurableRepos::new(store, outbox),
        bot: Arc::new(FakeBot::succeed()),
        iris: Arc::new(FakeIris::new(Vec::new(), Vec::new())),
        official: Some(Sender::from_mock(Arc::clone(mock))),
        outbox_wake: Arc::new(Notify::new()),
        outbox_totals: Arc::new(Counters::default()),
        metrics: Arc::new(DurableMetrics::default()),
    })
}

type OfficialRow<'a> = (&'a str, &'a str, &'a str);

async fn stage_official_rows(state: &DurableState<FakeBot, FakeIris>, rows: &[OfficialRow<'_>]) {
    for (message_id, room_id, token) in rows {
        state
            .repos
            .outbox
            .insert(&ReplyOutboxEntry {
                message_id: (*message_id).to_owned(),
                phase: "reply".to_owned(),
                ordinal: 0,
                room_id: (*room_id).to_owned(),
                payload: official_callback_json(token),
                images: Vec::new(),
                client_request_id: format!("hololive:v1:{message_id}:reply:0"),
            })
            .await
            .expect("insert");
    }
}

#[tokio::test]
async fn official_outbox_settles_callback_receipts_without_iris() {
    let (_dir, store) = open_store().await;
    let mock = MockSender::new();
    let receipt = |total, sent| SendReceipt {
        total,
        sent,
        failed: total - sent,
    };
    mock.push_callback_outcome(DeliveryOutcome::AllSent(receipt(1, 1)));
    mock.push_callback_outcome(DeliveryOutcome::PartialSuccess(receipt(2, 1)));
    mock.push_callback_outcome(DeliveryOutcome::NotSent {
        detail: "connect refused".to_owned(),
    });
    let state = official_state(&store, &mock);
    let rows = [
        ("message:kakao:1", "kakao:group-1", "cb-token-0001"),
        ("message:kakao:2", "kakao:group-2", "cb-token-0002"),
        ("message:kakao:3", "kakao:group-3", "cb-token-0003"),
        ("message:kakao:4", "kakao:group-4", "bad token"),
    ];
    stage_official_rows(&state, &rows).await;

    let stop = CancellationToken::new();
    let wake = Arc::clone(&state.wakeups.outbox);
    for _ in rows {
        assert!(process_next_outbox(&state, &stop, &wake).await);
    }

    let expected = [
        ("message:kakao:1", "handoff_completed", true),
        ("message:kakao:2", "dead", true),
        ("message:kakao:3", "retryable_pre_dispatch", false),
        ("message:kakao:4", "manual_review", false),
    ];
    for (message_id, status, payload_cleared) in expected {
        assert_eq!(
            outbox_row(&store, message_id).await,
            (status.to_owned(), payload_cleared),
            "{message_id}"
        );
    }
    assert_eq!(state.iris.probes.load(Ordering::Relaxed), 0);
    let mut families = Families::default();
    state.metrics.export(&mut families);
    let text = String::from_utf8(families.render()).expect("metrics");
    assert!(text.contains(r#"bot_reply_outbox_dead_total{route="kakao",stage="dispatch"} 1"#));
    assert!(text.contains(r#"bot_reply_outbox_dead_total{route="iris",stage="dispatch"} 0"#));
    let callbacks = mock.recorded_callbacks();
    assert_eq!(callbacks.len(), 3);
    assert_eq!(
        serde_json::to_value(&callbacks[0]).expect("json")["template"]["outputs"][0]["simpleText"]
            ["text"],
        "hello"
    );
    store.close().await.expect("close");
}

async fn stage_official_pushes(state: &DurableState<FakeBot, FakeIris>, rooms: &[&str]) {
    let push = official::PushReply::build(official::components(
        &[official::Item::Text("새 일정".to_owned())],
        false,
    ))
    .expect("push reply");
    let payload = serde_json::to_string(&push).expect("push json");
    for (index, room_id) in rooms.iter().enumerate() {
        state
            .repos
            .outbox
            .insert(&ReplyOutboxEntry {
                message_id: format!("schedule-notice:1:{room_id}"),
                phase: "reply".to_owned(),
                ordinal: 0,
                room_id: (*room_id).to_owned(),
                payload: payload.clone(),
                images: Vec::new(),
                client_request_id: format!("hololive:v1:notice-{index}:reply:0"),
            })
            .await
            .expect("insert");
    }
}

#[tokio::test]
async fn empty_official_receipts_neither_confirm_nor_retry_callbacks_and_pushes() {
    let receipt = kakaotalk_bot::wire::decode_send_response(
        StatusCode::OK,
        br#"{"totalCount":0,"sendCount":0,"errorCount":0}"#,
    )
    .expect("valid empty receipt");
    assert_official_settlements(
        DeliveryOutcome::from_receipt(receipt),
        "dead",
        true,
        "delivered nothing sent=0 total=0",
    )
    .await;
}

#[tokio::test]
async fn partial_official_receipts_keep_provider_counts_without_replaying() {
    let receipt = kakaotalk_bot::wire::decode_send_response(
        StatusCode::OK,
        br#"{"totalCount":3,"sendCount":1,"errorCount":2}"#,
    )
    .expect("partial receipt");
    assert_official_settlements(
        DeliveryOutcome::from_receipt(receipt),
        "dead",
        true,
        "partially delivered sent=1 total=3",
    )
    .await;
}

#[tokio::test]
async fn inconsistent_official_receipts_preserve_callbacks_and_pushes_for_review() {
    let error = kakaotalk_bot::wire::decode_send_response(
        StatusCode::OK,
        br#"{"totalCount":1,"sendCount":0,"errorCount":0}"#,
    )
    .expect_err("inconsistent counts");
    let kakaotalk_bot::wire::DecodeError::OutcomeUnknown(unknown) = error else {
        panic!("unexpected rejection: {error}");
    };
    assert_official_settlements(
        DeliveryOutcome::OutcomeUnknown(unknown),
        "manual_review",
        false,
        "outcome unknown:",
    )
    .await;
}

async fn assert_official_settlements(
    outcome: DeliveryOutcome,
    status: &str,
    payload_cleared: bool,
    diagnostic: &str,
) {
    let (_dir, store) = open_store().await;
    let mock = MockSender::new();
    mock.push_callback_outcome(outcome.clone());
    mock.push_send_outcome(outcome);
    let state = official_state(&store, &mock);
    stage_official_rows(
        &state,
        &[("message:kakao:1", "kakao:group-1", "cb-token-0001")],
    )
    .await;
    stage_official_pushes(&state, &["kakao:group-2"]).await;

    let stop = CancellationToken::new();
    let wake = &state.wakeups.outbox;
    assert!(process_next_outbox(&state, &stop, wake).await);
    assert!(process_next_outbox(&state, &stop, wake).await);
    assert!(!process_next_outbox(&state, &stop, wake).await);
    assert_eq!(mock.recorded_callbacks().len(), 1);
    assert_eq!(mock.recorded_sends().len(), 1);
    assert_official_rows(&store, status, payload_cleared, diagnostic).await;
    store.close().await.expect("close");
}

async fn assert_official_rows(
    store: &Store,
    status: &str,
    payload_cleared: bool,
    diagnostic: &str,
) {
    for (id, route) in [
        ("message:kakao:1", "callback"),
        ("message:schedule-notice:1:kakao:group-2", "push"),
    ] {
        let (actual, cleared, error): (String, bool, String) = fixture::read(store, move |conn| {
            conn.query_row(
                "SELECT status, payload IS NULL, last_error FROM bot_reply_outbox WHERE message_id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
        })
        .await
        .expect("official settlement");
        assert_eq!(actual, status, "{id}");
        assert_eq!(cleared, payload_cleared, "{id}");
        assert!(
            error.starts_with(&format!("kakao {route} {diagnostic}")),
            "{id}: {error}"
        );
        assert!(!error.contains("cb-token-0001"));
    }
}

#[tokio::test]
async fn official_outbox_pushes_staged_notices_to_their_group() {
    let (_dir, store) = open_store().await;
    let mock = MockSender::new();
    let receipt = kakaotalk_bot::wire::decode_send_response(
        StatusCode::OK,
        br#"{"totalCount":2,"sendCount":2,"errorCount":0}"#,
    )
    .expect("complete push receipt");
    mock.push_send_outcome(DeliveryOutcome::from_receipt(receipt));
    mock.push_send_outcome(DeliveryOutcome::NotSent {
        detail: "connect refused".to_owned(),
    });
    let state = official_state(&store, &mock);
    stage_official_pushes(&state, &["kakao:group-1", "kakao:group-2"]).await;

    let stop = CancellationToken::new();
    let wake = Arc::clone(&state.wakeups.outbox);
    assert!(process_next_outbox(&state, &stop, &wake).await);
    assert!(process_next_outbox(&state, &stop, &wake).await);

    assert_eq!(
        outbox_row(&store, "message:schedule-notice:1:kakao:group-1").await,
        ("handoff_completed".to_owned(), true)
    );
    assert_eq!(
        outbox_row(&store, "message:schedule-notice:1:kakao:group-2").await,
        ("retryable_pre_dispatch".to_owned(), false)
    );
    let sends = mock.recorded_sends();
    let groups: Vec<&str> = sends.iter().map(|send| send.group_key.as_str()).collect();
    assert_eq!(groups, ["group-1", "group-2"]);
    assert_eq!(mock.recorded_callbacks(), Vec::new());
    store.close().await.expect("close");
}
