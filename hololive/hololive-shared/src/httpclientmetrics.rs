#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use http::{Method, Response, StatusCode};

use crate::exposition::{Families, Metric, Observations};

const TRANSPORT_ERROR: &str = "error";
const BUCKETS: [f64; 9] = [0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0];
const REQUESTS: Metric<'static> = Metric::counter(
    "hololive_http_client_requests_total",
    "Outbound HTTP requests by client, response status code (\"error\" when no response was received) and method.",
);
const DURATION: Metric<'static> = Metric::histogram(
    "hololive_http_client_request_duration_seconds",
    "Time from sending an outbound HTTP request until response headers arrive or the transport fails.",
);

static GLOBAL: LazyLock<Arc<Recorder>> = LazyLock::new(Arc::default);

#[derive(Clone, Copy)]
struct Call<'a> {
    client: &'a str,
    method: &'a str,
    code: &'a str,
}

type MethodCounts = BTreeMap<Box<str>, u64>;

#[derive(Default)]
struct ClientSeries {
    requests: BTreeMap<Box<str>, MethodCounts>,
    durations: BTreeMap<Box<str>, Observations>,
}

impl ClientSeries {
    fn export(&self, client: &str, families: &mut Families) {
        for (code, methods) in &self.requests {
            export_methods(client, code, methods, families);
        }
        for (method, observed) in &self.durations {
            let labels = [("client", client), ("method", method.as_ref())];
            observed.export(families, DURATION, &labels);
        }
    }
}

fn export_methods(client: &str, code: &str, methods: &MethodCounts, families: &mut Families) {
    for (method, count) in methods {
        let labels = [
            ("client", client),
            ("code", code),
            ("method", method.as_ref()),
        ];
        families.add_count(REQUESTS, &labels, *count);
    }
}

#[derive(Default)]
struct State {
    clients: BTreeMap<Box<str>, ClientSeries>,
}

#[derive(Default)]
pub struct Recorder(Mutex<State>);

impl Recorder {
    pub fn global() -> Arc<Self> {
        Arc::clone(&GLOBAL)
    }

    fn record(&self, call: Call<'_>, elapsed: Duration) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let client = if let Some(series) = state.clients.get_mut(call.client) {
            series
        } else {
            state.clients.entry(Box::from(call.client)).or_default()
        };
        let methods = if let Some(methods) = client.requests.get_mut(call.code) {
            methods
        } else {
            client.requests.entry(Box::from(call.code)).or_default()
        };
        if let Some(count) = methods.get_mut(call.method) {
            *count += 1;
        } else {
            methods.insert(Box::from(call.method), 1);
        }
        if let Some(observed) = client.durations.get_mut(call.method) {
            observed.observe(elapsed.as_secs_f64());
        } else {
            let mut observed = Observations::new(&BUCKETS);
            observed.observe(elapsed.as_secs_f64());
            client.durations.insert(Box::from(call.method), observed);
        }
    }

    pub fn export(&self, families: &mut Families) {
        let state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        for (client, series) in &state.clients {
            series.export(client, families);
        }
    }
}

#[derive(Clone)]
pub struct Client {
    recorder: Arc<Recorder>,
    name: Arc<str>,
}

impl Client {
    pub fn new(recorder: Arc<Recorder>, name: &str) -> Self {
        Self {
            recorder,
            name: Arc::from(name),
        }
    }

    pub fn instrument(name: &str) -> Self {
        Self::new(Recorder::global(), name)
    }

    pub async fn send<B, E>(
        &self,
        method: &Method,
        request: impl Future<Output = Result<Response<B>, E>>,
    ) -> Result<Response<B>, E> {
        let mut pending = Pending {
            client: self,
            method: method.as_str(),
            started: Instant::now(),
            status: None,
        };
        let result = request.await;
        pending.status = result.as_ref().ok().map(Response::status);
        result
    }
}

struct Pending<'a> {
    client: &'a Client,
    method: &'a str,
    started: Instant,
    status: Option<StatusCode>,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        let call = Call {
            client: &self.client.name,
            method: self.method,
            code: self
                .status
                .as_ref()
                .map_or(TRANSPORT_ERROR, StatusCode::as_str),
        };
        self.client.recorder.record(call, self.started.elapsed());
    }
}
