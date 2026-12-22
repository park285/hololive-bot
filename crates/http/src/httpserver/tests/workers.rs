use std::sync::Arc;
use std::time::SystemTime;

use hololive_shared::health::Health;
use hololive_shared::secret::Secret;
use http::{Method, StatusCode};
use serde_json::Value;
use workercontract::{
    ExecutorSnapshot, Identity, ProfileFileChecker, QueueSnapshot, QueueTarget, QueueValues,
    Registration, Registry, RegistryBuilder, SampleTime, Totals, load_profile_file,
};

use super::golden::{API_KEY, body_text, header, metrics, send};
use crate::httpserver::{Metrics, Router, RuntimeRoutes};

const PROFILE: &str = r#"{"contract_version":1,"service":"svc","role":"worker","profile_id":"fixture","workers":{"solo":{"executor":{"enabled":true,"configured_workers":1,"attempt_timeout":{"mode":"fixed","milliseconds":1000}},"queue":{"capacity":{"mode":"bounded","items":10},"max_age":{"mode":"fixed","milliseconds":1000}},"settings":{}}}}"#;

fn registry(executor: Option<ExecutorSnapshot>) -> Registry {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("profile.json");
    std::fs::write(&path, PROFILE).expect("write profile");
    let identity = Identity {
        service: "svc",
        role: "worker",
        worker_ids: &["solo"],
    };
    let loaded = load_profile_file(path, identity).expect("profile");
    let checker = Arc::new(ProfileFileChecker::new(&loaded, SystemTime::now()));
    let sampled = SampleTime::now();
    let mut builder = RegistryBuilder::new(loaded, checker);
    builder
        .register(Registration {
            worker_id: "solo".to_owned(),
            queue_target: QueueTarget::Memory,
            per_job_deadline_validated: false,
            executor: Some(Box::new(move || executor)),
            queue: Some(Box::new(move || {
                QueueSnapshot::current(QueueValues::default(), sampled)
            })),
            totals: Totals::Counters(Arc::default()),
        })
        .expect("register");
    builder.seal().expect("registry")
}

fn without_observation_time(mut body: Value) -> Value {
    let observed = body["observedAtEpochMs"].take();
    assert!(observed.is_i64(), "{body}");
    body
}

#[test]
fn worker_diagnostics_need_the_key_and_report_incomplete_registries_as_unavailable() {
    for (executor, complete, status) in [
        (Some(ExecutorSnapshot::default()), true, StatusCode::OK),
        (None, false, StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let registry = Arc::new(registry(executor));
        let router = Router::runtime(
            Arc::new(Health::new("")),
            Metrics {
                workers: Some(Arc::clone(&registry)),
                ..metrics()
            },
            RuntimeRoutes {
                api_key: Secret::new(API_KEY),
                ..RuntimeRoutes::default()
            },
        );
        let path = "/diagnostics/workers";

        let anonymous = send(&router, Method::GET, path, &[]);
        let reply = send(&router, Method::GET, path, &[("x-api-key", API_KEY)]);

        assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(reply.status(), status);
        assert_eq!(header(&reply, "content-type"), Some("application/json"));
        let body: Value = serde_json::from_str(&body_text(&reply)).expect("json body");
        assert_eq!(body["complete"], complete);
        let expected = serde_json::to_value(registry.diagnostics(SampleTime::now()));
        assert_eq!(
            without_observation_time(body),
            without_observation_time(expected.expect("envelope"))
        );
    }
}
