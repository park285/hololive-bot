use std::sync::Arc;
use std::time::Duration;

use http::{Method, Response};

use super::{Call, Client, Recorder};
use crate::exposition::Families;

fn render(recorder: &Recorder) -> String {
    let mut families = Families::default();
    recorder.export(&mut families);
    String::from_utf8(families.render()).expect("utf-8 exposition")
}

#[test]
fn exposition_renders_histograms_and_counters_per_client_method_and_code() {
    let recorder = Recorder::default();
    let calls = [
        ("holodex", "GET", "200"),
        ("holodex", "GET", "200"),
        ("holodex", "GET", "404"),
        ("youtubejs", "POST", "503"),
        ("youtubejs", "POST", "error"),
        ("official", "GET", "error"),
    ];
    for (client, method, code) in calls {
        let call = Call {
            client,
            method,
            code,
        };
        recorder.record(call, Duration::from_micros(3));
    }
    let text = render(&recorder);
    for expected in [
        "# HELP hololive_http_client_request_duration_seconds Time from sending an outbound HTTP request until response headers arrive or the transport fails.",
        "# TYPE hololive_http_client_request_duration_seconds histogram",
        "hololive_http_client_request_duration_seconds_bucket{client=\"holodex\",method=\"GET\",le=\"0.05\"} 3",
        "hololive_http_client_request_duration_seconds_bucket{client=\"holodex\",method=\"GET\",le=\"+Inf\"} 3",
        "hololive_http_client_request_duration_seconds_count{client=\"holodex\",method=\"GET\"} 3",
        "hololive_http_client_request_duration_seconds_count{client=\"official\",method=\"GET\"} 1",
        "hololive_http_client_request_duration_seconds_count{client=\"youtubejs\",method=\"POST\"} 2",
        "# HELP hololive_http_client_requests_total Outbound HTTP requests by client, response status code (\"error\" when no response was received) and method.",
        "# TYPE hololive_http_client_requests_total counter",
        "hololive_http_client_requests_total{client=\"holodex\",code=\"200\",method=\"GET\"} 2",
        "hololive_http_client_requests_total{client=\"holodex\",code=\"404\",method=\"GET\"} 1",
        "hololive_http_client_requests_total{client=\"official\",code=\"error\",method=\"GET\"} 1",
        "hololive_http_client_requests_total{client=\"youtubejs\",code=\"503\",method=\"POST\"} 1",
        "hololive_http_client_requests_total{client=\"youtubejs\",code=\"error\",method=\"POST\"} 1",
    ] {
        assert!(
            text.lines().any(|line| line == expected),
            "missing {expected}\n{text}"
        );
    }
}

#[test]
fn bucket_bounds_are_inclusive_and_sums_add_seconds() {
    let recorder = Recorder::default();
    let call = Call {
        client: "c",
        method: "GET",
        code: "200",
    };
    recorder.record(call, Duration::from_millis(50));
    recorder.record(call, Duration::from_secs(31));
    let text = render(&recorder);
    for line in [
        "hololive_http_client_request_duration_seconds_bucket{client=\"c\",method=\"GET\",le=\"0.05\"} 1",
        "hololive_http_client_request_duration_seconds_bucket{client=\"c\",method=\"GET\",le=\"30\"} 1",
        "hololive_http_client_request_duration_seconds_bucket{client=\"c\",method=\"GET\",le=\"+Inf\"} 2",
        "hololive_http_client_request_duration_seconds_sum{client=\"c\",method=\"GET\"} 31.05",
        "hololive_http_client_request_duration_seconds_count{client=\"c\",method=\"GET\"} 2",
    ] {
        assert!(
            text.lines().any(|rendered| rendered == line),
            "{line}\n{text}"
        );
    }
}

#[test]
fn nothing_is_exposed_before_the_first_request() {
    assert_eq!(render(&Recorder::default()), "");
}

#[tokio::test]
async fn send_counts_statuses_failures_and_abandoned_requests() {
    let recorder = Arc::new(Recorder::default());
    let client = Client::new(Arc::clone(&recorder), "holodex");
    let ok = client
        .send(&Method::GET, async {
            Ok::<_, ()>(Response::builder().status(503).body(()).expect("response"))
        })
        .await;
    assert_eq!(ok.expect("response").status(), 503);
    let failed = client.send(&Method::GET, async { Err::<Response<()>, _>(()) });
    assert!(failed.await.is_err());
    let abandoned = client.send(
        &Method::POST,
        std::future::pending::<Result<Response<()>, ()>>(),
    );
    assert!(
        tokio::time::timeout(Duration::ZERO, abandoned)
            .await
            .is_err()
    );
    let text = render(&recorder);
    for line in [
        "hololive_http_client_requests_total{client=\"holodex\",code=\"503\",method=\"GET\"} 1",
        "hololive_http_client_requests_total{client=\"holodex\",code=\"error\",method=\"GET\"} 1",
        "hololive_http_client_requests_total{client=\"holodex\",code=\"error\",method=\"POST\"} 1",
        "hololive_http_client_request_duration_seconds_count{client=\"holodex\",method=\"POST\"} 1",
    ] {
        assert!(
            text.lines().any(|rendered| rendered == line),
            "{line}\n{text}"
        );
    }
}
