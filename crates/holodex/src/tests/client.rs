use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use hololive_shared::secret::Secret;
use hololive_shared::useragent::KAKAOTALK_ANDROID;
use http::{StatusCode, Version};
use tokio::time::Instant;

use super::server::{Reply, Script, Server, serve};
use crate::metrics::{self, Operation};
use crate::{
    Client, Config, Coordination, CoordinationError, CoordinationFuture, Decision, Error, Limiter,
    SharedState,
};

const H2: &[&[u8]] = &[b"h2"];
const KEY: &str = "holodex-key";

fn config(server: &Server, retries: u32) -> Config {
    let mut config = Config {
        base_url: server.base_url.clone(),
        max_retry_attempts: retries,
        request_delay: Duration::ZERO,
        ..Config::default()
    };
    config.distributed.enabled = false;
    config
}

fn client(server: &Server, config: Config, coordination: Option<Coordination>) -> Client {
    Client::new(config, &Secret::new(KEY), server.client_tls(), coordination).expect("client")
}

fn trusting_both(first: &Server, second: &Server) -> rustls::ClientConfig {
    let mut roots = first.roots.clone();
    roots.roots.extend(second.roots.roots.iter().cloned());
    rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("TLS protocol versions")
    .with_root_certificates(roots)
    .with_no_client_auth()
}

fn always(reply: Reply) -> Script {
    Arc::new(move |_, _| reply.clone())
}

#[tokio::test]
async fn requests_negotiate_http2_and_carry_the_holodex_headers() {
    let server = serve(H2, always(Reply::json("[]"))).await;
    let client = client(&server, config(&server, 3), None);

    let body = client
        .get("/users/live", &[("channels", "UC1,UC2")])
        .await
        .expect("request");

    assert_eq!(&body[..], b"[]");
    let seen = server.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].version, Version::HTTP_2);
    assert_eq!(
        seen[0].path_and_query,
        "/api/v2/users/live?channels=UC1%2CUC2"
    );
    assert_eq!(seen[0].headers["x-apikey"], KEY);
    assert_eq!(seen[0].headers["content-type"], "application/json");
    assert_eq!(seen[0].headers["user-agent"], KAKAOTALK_ANDROID);
}

#[tokio::test]
async fn servers_without_h2_are_refused_instead_of_falling_back() {
    let server = serve(&[b"http/1.1"], always(Reply::json("[]"))).await;
    let client = client(&server, config(&server, 0), None);

    let error = client.get("/users/live", &[]).await.expect_err("h1 only");

    assert!(matches!(error, Error::Transport { .. }), "{error:?}");
    assert!(server.seen().is_empty());
}

#[tokio::test]
async fn server_errors_retry_until_the_circuit_opens_and_then_reject_locally() {
    let server = serve(H2, always(Reply::status(StatusCode::BAD_GATEWAY))).await;
    let client = client(&server, config(&server, 9), None);

    let first = client.get("/users/live", &[]).await.expect_err("5xx");
    let second = client.get("/users/live", &[]).await.expect_err("open");

    assert!(
        matches!(first, Error::Server(StatusCode::BAD_GATEWAY)),
        "{first:?}"
    );
    assert!(matches!(second, Error::CircuitOpen), "{second:?}");
    assert_eq!(server.seen().len(), 3);
}

#[tokio::test]
async fn forbidden_and_other_client_errors_are_not_retried() {
    let server = serve(H2, always(Reply::status(StatusCode::FORBIDDEN))).await;
    let client = client(&server, config(&server, 3), None);

    let error = client.get("/users/live", &[]).await.expect_err("403");

    assert_eq!(error.status(), Some(StatusCode::FORBIDDEN));
    assert_eq!(server.seen().len(), 1);
}

#[tokio::test]
async fn retry_after_holds_the_next_attempt_and_is_published() {
    let script: Script = Arc::new(|index, _| {
        if index == 0 {
            Reply {
                headers: vec![("retry-after", "1".to_owned())],
                ..Reply::status(StatusCode::TOO_MANY_REQUESTS)
            }
        } else {
            Reply::json("[]")
        }
    });
    let server = serve(H2, script).await;
    let shared = Fake::new(Vec::new());
    let mut config = config(&server, 3);
    config.distributed.enabled = true;
    let client = client(&server, config, Some(shared.coordination()));
    let started = Instant::now();

    client
        .get("/users/live", &[])
        .await
        .expect("after cooldown");

    assert!(started.elapsed() >= Duration::from_secs(1));
    assert_eq!(server.seen().len(), 2);
    let extended = shared.extended();
    assert_eq!(extended.len(), 1);
    assert_eq!(extended[0].0, "holodex:api:cooldown");
}

#[tokio::test]
async fn rate_limit_exhaustion_reports_the_429() {
    let server = serve(H2, always(Reply::status(StatusCode::TOO_MANY_REQUESTS))).await;
    let client = client(&server, config(&server, 1), None);

    let error = client
        .get("/users/live", &[("channels", "UC1")])
        .await
        .expect_err("429");

    assert_eq!(error.status(), Some(StatusCode::TOO_MANY_REQUESTS));
    assert!(!error.to_string().contains("channels"), "{error}");
    assert_eq!(server.seen().len(), 2);
}

#[tokio::test]
async fn redirects_are_rejected_without_following_them() {
    let server = serve(H2, always(Reply::status(StatusCode::OK))).await;
    let target = format!("{}/elsewhere", server.base_url);
    let redirecting = serve(
        H2,
        always(Reply {
            headers: vec![("location", target)],
            ..Reply::status(StatusCode::FOUND)
        }),
    )
    .await;
    let client = Client::new(
        config(&redirecting, 3),
        &Secret::new(KEY),
        trusting_both(&redirecting, &server),
        None,
    )
    .expect("client");

    let error = client.get("/users/live", &[]).await.expect_err("302");

    assert_eq!(error.status(), Some(StatusCode::FOUND));
    assert_eq!(redirecting.seen().len(), 1);
    assert!(server.seen().is_empty());
}

#[tokio::test]
async fn oversized_responses_fail_without_a_retry() {
    let server = serve(H2, always(Reply::json("[1,2,3]"))).await;
    let mut config = config(&server, 3);
    config.max_response_body_bytes = 4;
    let client = client(&server, config, None);

    let error = client.get("/users/live", &[]).await.expect_err("too large");

    assert!(matches!(error, Error::Body(_)), "{error:?}");
    assert_eq!(server.seen().len(), 1);
}

#[tokio::test]
async fn slow_attempts_stop_after_three_timeouts() {
    let server = serve(
        H2,
        Arc::new(|_, path| Reply {
            delay: if path.contains("/users/live") {
                Duration::from_secs(5)
            } else {
                Duration::ZERO
            },
            ..Reply::json("[]")
        }),
    )
    .await;
    let mut config = config(&server, 9);
    config.per_attempt_timeout = Duration::from_millis(200);
    let client = client(&server, config, None);
    client.get("/channels", &[]).await.expect("connection");

    let error = client
        .get("/users/live", &[("channels", "UC1")])
        .await
        .expect_err("timeouts");

    assert!(error.is_timeout(), "{error:?}");
    assert!(!error.to_string().contains("channels"));
    let slow = server
        .seen()
        .into_iter()
        .filter(|seen| seen.path_and_query.contains("/users/live"))
        .count();
    assert_eq!(slow, 3);
}

#[tokio::test]
async fn distributed_denial_waits_for_retry_after_on_the_path_bucket() {
    let server = serve(H2, always(Reply::json("[]"))).await;
    let shared = Fake::new(vec![
        Decision {
            allowed: false,
            retry_after: Duration::from_millis(50),
            current: 10,
            limit: 10,
        },
        allowed(),
    ]);
    let mut config = config(&server, 0);
    config.distributed.enabled = true;
    let client = client(&server, config, Some(shared.coordination()));

    client.get("/users/live", &[]).await.expect("allowed");

    assert_eq!(
        shared.buckets(),
        ["holodex:api:users:live", "holodex:api:users:live"]
    );
    assert_eq!(server.seen().len(), 1);
}

#[tokio::test]
async fn distributed_denial_without_retry_after_fails_the_request() {
    let server = serve(H2, always(Reply::json("[]"))).await;
    let shared = Fake::new(vec![Decision {
        allowed: false,
        retry_after: Duration::ZERO,
        current: 11,
        limit: 10,
    }]);
    let mut config = config(&server, 0);
    config.distributed.enabled = true;
    let client = client(&server, config, Some(shared.coordination()));

    let error = client.get("/users/live", &[]).await.expect_err("denied");

    assert!(matches!(error, Error::RateLimiter(_)), "{error:?}");
    assert!(server.seen().is_empty());
}

#[tokio::test]
async fn an_open_shared_circuit_rejects_without_a_request() {
    let server = serve(H2, always(Reply::json("[]"))).await;
    let shared = Fake::new(Vec::new());
    shared.set_deadline(
        "holodex:api:circuit_open",
        SystemTime::now() + Duration::from_secs(10),
    );
    let mut config = config(&server, 3);
    config.distributed.enabled = true;
    let client = client(&server, config, Some(shared.coordination()));

    let error = client
        .get("/users/live", &[])
        .await
        .expect_err("shared open");

    assert!(matches!(error, Error::CircuitOpen), "{error:?}");
    assert!(server.seen().is_empty());
}

#[tokio::test]
async fn a_local_circuit_opening_publishes_the_shared_circuit_once() {
    let server = serve(H2, always(Reply::status(StatusCode::SERVICE_UNAVAILABLE))).await;
    let shared = Fake::new(Vec::new());
    let mut config = config(&server, 9);
    config.distributed.enabled = true;
    let client = client(&server, config, Some(shared.coordination()));

    client.get("/users/live", &[]).await.expect_err("5xx");

    assert_eq!(shared.opened(), ["holodex:api:circuit_open"]);
}

#[tokio::test]
async fn unavailable_shared_state_falls_back_to_local_state() {
    let server = serve(H2, always(Reply::json("[]"))).await;
    let shared = Fake::new(Vec::new());
    shared.fail_reads();
    let mut config = config(&server, 0);
    config.distributed.enabled = true;
    let client = client(&server, config, Some(shared.coordination()));
    let before = metrics::count(Operation::CooldownRead);

    client.get("/users/live", &[]).await.expect("local state");

    assert!(metrics::count(Operation::CooldownRead) > before);
    assert_eq!(server.seen().len(), 1);
}

#[tokio::test]
async fn hung_shared_state_reads_fall_back_to_local_state_within_a_bound() {
    let server = serve(H2, always(Reply::json("[]"))).await;
    let shared = Fake::new(Vec::new());
    shared.hang_reads();
    let mut config = config(&server, 0);
    config.distributed.enabled = true;
    let client = client(&server, config, Some(shared.coordination()));
    let before = metrics::count(Operation::CooldownRead);

    tokio::time::timeout(Duration::from_secs(10), client.get("/users/live", &[]))
        .await
        .expect("bounded")
        .expect("local state");

    assert!(metrics::count(Operation::CooldownRead) > before);
    assert_eq!(server.seen().len(), 1);
}

#[tokio::test]
async fn construction_rejects_invalid_configuration() {
    let server = serve(H2, always(Reply::json("[]"))).await;
    let mut no_slots = config(&server, 0);
    no_slots.max_concurrent_requests = 0;
    let mut too_many = config(&server, 10);
    too_many.max_concurrent_requests = 1;
    let mut needs_shared = config(&server, 0);
    needs_shared.distributed.enabled = true;
    let mut no_timeout = config(&server, 0);
    no_timeout.timeout = Duration::ZERO;
    let mut no_attempt_timeout = config(&server, 0);
    no_attempt_timeout.per_attempt_timeout = Duration::ZERO;
    let mut no_body = config(&server, 0);
    no_body.max_response_body_bytes = 0;
    let base = |base_url: String| Config {
        base_url,
        ..config(&server, 0)
    };
    let plaintext = base(server.base_url.replacen("https://", "http://", 1));
    let credentials = base(
        server
            .base_url
            .replacen("https://", "https://user:pass@", 1),
    );
    let query = base(format!("{}?key=1", server.base_url));

    for config in [
        no_slots,
        too_many,
        needs_shared,
        no_timeout,
        no_attempt_timeout,
        no_body,
        plaintext,
        credentials,
        query,
    ] {
        let built = Client::new(config, &Secret::new(KEY), server.client_tls(), None);
        assert!(matches!(built, Err(Error::Config(_))));
    }
    let blank = Client::new(
        config(&server, 0),
        &Secret::new(" "),
        server.client_tls(),
        None,
    );
    assert!(matches!(blank, Err(Error::Config(_))));
}

fn allowed() -> Decision {
    Decision {
        allowed: true,
        retry_after: Duration::ZERO,
        current: 1,
        limit: 10,
    }
}

#[derive(Default)]
struct FakeState {
    decisions: Vec<Decision>,
    buckets: Vec<String>,
    extended: Vec<(String, SystemTime)>,
    opened: Vec<String>,
    deadlines: Vec<(String, SystemTime)>,
    fail_reads: bool,
    hang_reads: bool,
}

#[derive(Clone)]
struct Fake(Arc<Mutex<FakeState>>);

impl Fake {
    fn new(decisions: Vec<Decision>) -> Self {
        Self(Arc::new(Mutex::new(FakeState {
            decisions,
            ..FakeState::default()
        })))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn coordination(&self) -> Coordination {
        Coordination {
            limiter: Arc::new(self.clone()),
            state: Arc::new(self.clone()),
        }
    }

    fn buckets(&self) -> Vec<String> {
        self.state().buckets.clone()
    }

    fn extended(&self) -> Vec<(String, SystemTime)> {
        self.state().extended.clone()
    }

    fn opened(&self) -> Vec<String> {
        self.state().opened.clone()
    }

    fn set_deadline(&self, key: &str, until: SystemTime) {
        self.state().deadlines.push((key.to_owned(), until));
    }

    fn fail_reads(&self) {
        self.state().fail_reads = true;
    }

    fn hang_reads(&self) {
        self.state().hang_reads = true;
    }
}

impl Limiter for Fake {
    fn allow<'a>(
        &'a self,
        bucket: &'a str,
        _limit: i64,
        _window: Duration,
    ) -> CoordinationFuture<'a, Decision> {
        let mut state = self.state();
        state.buckets.push(bucket.to_owned());
        let decision = if state.decisions.is_empty() {
            allowed()
        } else {
            state.decisions.remove(0)
        };
        Box::pin(async move { Ok(decision) })
    }
}

impl SharedState for Fake {
    fn extend<'a>(&'a self, key: &'a str, until: SystemTime) -> CoordinationFuture<'a, ()> {
        self.state().extended.push((key.to_owned(), until));
        Box::pin(async { Ok(()) })
    }

    fn open_once<'a>(&'a self, key: &'a str, _until: SystemTime) -> CoordinationFuture<'a, bool> {
        let mut state = self.state();
        let first = !state.opened.iter().any(|opened| opened == key);
        state.opened.push(key.to_owned());
        Box::pin(async move { Ok(first) })
    }

    fn deadline<'a>(&'a self, key: &'a str) -> CoordinationFuture<'a, Option<SystemTime>> {
        let state = self.state();
        if state.hang_reads {
            return Box::pin(std::future::pending());
        }
        let result = if state.fail_reads {
            Err(CoordinationError("valkey unavailable".into()))
        } else {
            Ok(state
                .deadlines
                .iter()
                .find(|(stored, _)| stored == key)
                .map(|(_, until)| *until))
        };
        Box::pin(async move { result })
    }
}
