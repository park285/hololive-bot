#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use http::{Method, Response};

use crate::exposition::{Families, Histogram, Metric};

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

#[derive(Default)]
struct Observations {
    buckets: [u64; BUCKETS.len()],
    sum: f64,
    count: u64,
}

impl Observations {
    fn observe(&mut self, seconds: f64) {
        for (bound, bucket) in BUCKETS.iter().zip(&mut self.buckets) {
            if seconds <= *bound {
                *bucket += 1;
            }
        }
        self.sum += seconds;
        self.count += 1;
    }
}

#[derive(Clone, Copy)]
struct Call<'a> {
    client: &'a str,
    method: &'a str,
    code: &'a str,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct RequestSeries {
    client: String,
    code: String,
    method: String,
}

#[derive(Default)]
struct State {
    requests: BTreeMap<RequestSeries, u64>,
    durations: BTreeMap<(String, String), Observations>,
}

#[derive(Default)]
pub struct Recorder(Mutex<State>);

impl Recorder {
    pub fn global() -> Arc<Self> {
        Arc::clone(&GLOBAL)
    }

    fn record(&self, call: Call<'_>, elapsed: Duration) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let series = RequestSeries {
            client: call.client.to_owned(),
            code: call.code.to_owned(),
            method: call.method.to_owned(),
        };
        *state.requests.entry(series).or_default() += 1;
        state
            .durations
            .entry((call.client.to_owned(), call.method.to_owned()))
            .or_default()
            .observe(elapsed.as_secs_f64());
    }

    pub fn export(&self, families: &mut Families) {
        let state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        for (series, count) in &state.requests {
            let labels = [
                ("client", series.client.as_str()),
                ("code", &series.code),
                ("method", &series.method),
            ];
            families.add_count(REQUESTS, &labels, *count);
        }
        for ((client, method), observed) in &state.durations {
            let buckets: Vec<(f64, u64)> = BUCKETS.into_iter().zip(observed.buckets).collect();
            let histogram = Histogram {
                buckets: &buckets,
                sum: observed.sum,
                count: observed.count,
            };
            let labels = [("client", client.as_str()), ("method", method)];
            families.histogram(DURATION, &labels, &histogram);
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
        pending.status = result
            .as_ref()
            .ok()
            .map(|response| response.status().as_u16());
        result
    }
}

struct Pending<'a> {
    client: &'a Client,
    method: &'a str,
    started: Instant,
    status: Option<u16>,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        let code = self
            .status
            .map_or_else(|| TRANSPORT_ERROR.to_owned(), |status| status.to_string());
        let call = Call {
            client: &self.client.name,
            method: self.method,
            code: &code,
        };
        self.client.recorder.record(call, self.started.elapsed());
    }
}
