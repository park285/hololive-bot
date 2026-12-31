use std::assert_matches;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use http::StatusCode;

use super::official::{json, official, page, row};
use super::provider::{Fixture, fixture, ids, list, queries, raw};
use super::server::{Reply, Script, Server};
use crate::metrics;
use crate::{Org, StreamsError};

struct Sources {
    holodex: Fixture,
    official: Server,
}

async fn sources(holodex: Script, official_script: Script) -> Sources {
    let (official_server, official) = official(official_script).await;
    let mut holodex = fixture(holodex).await;
    holodex.provider = holodex.provider.with_official(official);
    Sources {
        holodex,
        official: official_server,
    }
}

fn failing() -> Script {
    Arc::new(|_, _| Reply::status(StatusCode::BAD_REQUEST))
}

fn official_rows(rows: &[String]) -> Script {
    let body = page(rows);
    Arc::new(move |_, _| json(body.clone()))
}

fn unexpected() -> Script {
    Arc::new(|_, _| Reply::status(StatusCode::INTERNAL_SERVER_ERROR))
}

#[tokio::test]
async fn live_streams_never_use_the_official_schedule() {
    let sources = sources(failing(), unexpected()).await;
    let skipped = metrics::outcomes(false, "live_streams", "skipped");

    let error = sources
        .holodex
        .provider
        .live_by_org(Org::Hololive)
        .await
        .expect_err("failed");

    assert_matches!(error, StreamsError::Failed { fallback: None, .. });
    assert!(sources.official.seen().is_empty());
    assert!(metrics::outcomes(false, "live_streams", "skipped") > skipped);
}

#[tokio::test]
async fn other_orgs_skip_the_official_schedule() {
    let sources = sources(failing(), unexpected()).await;

    let error = sources
        .holodex
        .provider
        .upcoming_by_org(24, Org::VSpo)
        .await
        .expect_err("failed");

    assert_matches!(error, StreamsError::Failed { fallback: None, .. });
    assert!(sources.official.seen().is_empty());
}

#[tokio::test]
async fn upcoming_streams_use_the_official_schedule_only_when_the_primary_fails() {
    let sources = sources(failing(), official_rows(&[row("official", "Member", 1)])).await;
    let hits = metrics::outcomes(false, "upcoming_streams", "hit");

    let streams = sources
        .holodex
        .provider
        .upcoming_by_org(24, Org::Hololive)
        .await
        .expect("fallback");

    assert_eq!(ids(&streams), ["official"]);
    assert_eq!(streams[0].status, "upcoming");
    assert_eq!(sources.official.seen().len(), 1);
    assert!(metrics::outcomes(false, "upcoming_streams", "hit") > hits);
    assert!(sources.holodex.cache.value("upcoming_streams_24").is_some());
}

#[tokio::test]
async fn a_successful_empty_primary_does_not_fall_back() {
    let sources = sources(Arc::new(|_, _| Reply::json("[]")), unexpected()).await;

    let streams = sources
        .holodex
        .provider
        .upcoming_by_org(24, Org::Hololive)
        .await
        .expect("empty");

    assert_eq!(streams.len(), 0);
    assert!(sources.official.seen().is_empty());
}

#[tokio::test]
async fn a_partial_primary_does_not_fall_back() {
    let body = list(&[raw("holo", "upcoming", "Hololive", "")]);
    let holodex: Script = Arc::new(move |_, query: &str| {
        if query.contains("org=VSpo") {
            Reply::status(StatusCode::BAD_REQUEST)
        } else {
            Reply::owned(body.clone())
        }
    });
    let sources = sources(holodex, unexpected()).await;

    let error = sources
        .holodex
        .provider
        .upcoming_by_org(24, Org::All)
        .await
        .expect_err("partial");

    assert_matches!(error, StreamsError::Partial { .. });
    assert!(sources.official.seen().is_empty());
}

#[tokio::test]
async fn both_sources_failing_reports_the_fallback_cause() {
    let sources = sources(
        failing(),
        Arc::new(|_, _| Reply::status(StatusCode::SERVICE_UNAVAILABLE)),
    )
    .await;
    let errors = metrics::outcomes(false, "upcoming_streams", "error");

    let error = sources
        .holodex
        .provider
        .upcoming_by_org(24, Org::Hololive)
        .await
        .expect_err("failed");

    let StreamsError::Failed {
        fallback: Some(fallback),
        failures,
        ..
    } = &error
    else {
        panic!("{error:?}");
    };
    assert_eq!(fallback.status(), Some(StatusCode::SERVICE_UNAVAILABLE));
    assert_eq!(failures.len(), 1);
    assert_eq!(
        hololive_shared::failure::render(&error),
        "holodex upcoming_streams primary failed; official schedule fallback failed: official schedule API returned status 503"
    );
    assert!(metrics::outcomes(false, "upcoming_streams", "error") > errors);
    assert_eq!(sources.holodex.cache.value("upcoming_streams_24"), None);
}

#[tokio::test]
async fn an_empty_fallback_is_the_primary_error_and_is_not_cached() {
    let sources = sources(failing(), official_rows(&[row("late", "Member", 48)])).await;
    let misses = metrics::outcomes(false, "upcoming_streams", "miss");

    let error = sources
        .holodex
        .provider
        .upcoming_by_org(24, Org::Hololive)
        .await
        .expect_err("miss");

    assert_matches!(error, StreamsError::Failed { fallback: None, .. });
    assert_eq!(error.to_string(), "holodex upcoming_streams primary failed");
    assert!(metrics::outcomes(false, "upcoming_streams", "miss") > misses);
    assert_eq!(sources.holodex.cache.value("upcoming_streams_24"), None);
}

#[tokio::test]
async fn the_fallback_keeps_the_requested_window_and_is_cached() {
    for hours in [24_u32, 240, 0] {
        let within = if hours == 24 { 2 } else { 200 };
        let mut rows = vec![row("within", "Member", within)];
        if hours > 0 {
            rows.push(row("beyond", "Member", i64::from(hours) + 24));
        }
        let official_calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&official_calls);
        let body = page(&rows);
        let official: Script = Arc::new(move |_, _| {
            counted.fetch_add(1, Ordering::SeqCst);
            json(body.clone())
        });
        let sources = sources(failing(), official).await;

        for _ in 0..2 {
            let streams = sources
                .holodex
                .provider
                .upcoming_by_org(hours, Org::Hololive)
                .await
                .expect("window");
            assert_eq!(ids(&streams), ["within"], "hours={hours}");
        }

        let capped = hours.min(168);
        let primary = queries(&sources.holodex.server);
        assert_eq!(primary.len(), 1, "hours={hours}");
        assert!(
            primary[0].contains(&format!("max_upcoming_hours={capped}&")),
            "{primary:?}"
        );
        assert_eq!(official_calls.load(Ordering::SeqCst), 1, "hours={hours}");
    }
}

#[tokio::test]
async fn official_and_fallback_metrics_render_with_go_names_labels_and_buckets() {
    let succeeded = sources(failing(), official_rows(&[row("unmapped", "Nobody", 1)])).await;
    succeeded
        .holodex
        .provider
        .upcoming_by_org(24, Org::Hololive)
        .await
        .expect("hit");
    let rejected = sources(
        failing(),
        Arc::new(|_, _| Reply::status(StatusCode::SERVICE_UNAVAILABLE)),
    )
    .await;
    rejected
        .holodex
        .provider
        .upcoming_by_org(24, Org::Hololive)
        .await
        .expect_err("both fail");
    let mut families = hololive_shared::metrics::Families::default();

    crate::export(&mut families);

    let rendered = String::from_utf8(families.render()).expect("utf-8");
    for line in [
        "# TYPE hololive_holodex_official_schedule_fallback_total counter",
        r#"hololive_holodex_official_schedule_fallback_total{operation="official_schedule_page",outcome="hit",reason="matched"}"#,
        r#"hololive_holodex_official_schedule_fallback_total{operation="official_schedule_page",outcome="error",reason="status"}"#,
        r#"hololive_official_schedule_requests_total{outcome="error",reason="status",source="api"}"#,
        r#"hololive_official_schedule_requests_total{outcome="success",reason="matched",source="api"}"#,
        "# TYPE hololive_official_schedule_request_duration_seconds histogram",
        r#"hololive_official_schedule_request_duration_seconds_bucket{outcome="error",source="api",le="0.005"}"#,
        r#"hololive_official_schedule_request_duration_seconds_bucket{outcome="success",source="api",le="10"}"#,
        r#"hololive_official_schedule_request_duration_seconds_bucket{outcome="success",source="api",le="+Inf"}"#,
        r#"hololive_official_schedule_response_bytes_bucket{source="api",le="0.005"}"#,
        r#"hololive_official_schedule_response_bytes_bucket{source="api",le="10"}"#,
        r#"hololive_official_schedule_response_bytes_count{source="api"}"#,
        r#"hololive_official_schedule_rows_total{result="unmapped",source="api"}"#,
        "# TYPE hololive_official_schedule_last_success_timestamp_seconds gauge",
        r#"hololive_official_schedule_last_success_timestamp_seconds{source="api"}"#,
        r#"hololive_fallback_primary_total{operation="upcoming_streams",outcome="failed",service="holodex"}"#,
        r#"hololive_fallback_execution_total{operation="upcoming_streams",outcome="hit",service="holodex",trigger="on_empty_primary_with_error"}"#,
        r#"hololive_fallback_execution_total{operation="upcoming_streams",outcome="error",service="holodex",trigger="on_empty_primary_with_error"}"#,
    ] {
        assert!(rendered.contains(line), "{line}\n{rendered}");
    }
}
