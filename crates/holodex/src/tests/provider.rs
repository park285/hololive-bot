use std::assert_matches;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hololive_shared::rfc3339::{Timestamp, format};
use hololive_shared::secret::Secret;
use http::StatusCode;
use time::OffsetDateTime;

use super::server::{Reply, Script, Server, serve};
use crate::metrics;
use crate::{
    Cache, Client, Config, CoordinationError, CoordinationFuture, Org, Provider, Stream,
    StreamsError,
};

const H2: &[&[u8]] = &[b"h2"];
const LIVE_QUERY: &str = "/api/v2/live?limit=50&org=Hololive&status=live&type=stream";
const UPCOMING_QUERY: &str = "/api/v2/live?limit=50&max_upcoming_hours=24&order=asc&org=Hololive&sort=start_scheduled&status=upcoming&type=stream";
const INDIE_QUERY: &str = "/api/v2/users/live?channels=UCrV1Hf5r8P148idjoSfrGEQ%2CUCxsZ6NCzjU_t4YSxQLBcM5A%2CUCt30jJgChL8qeT9VPadidSw";

#[derive(Default)]
pub(super) struct Memory {
    values: Mutex<HashMap<String, String>>,
    broken: AtomicBool,
    sets: AtomicUsize,
}

impl Memory {
    pub(super) fn value(&self, key: &str) -> Option<String> {
        self.values
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .cloned()
    }

    fn put(&self, key: &str, value: &str) {
        self.values
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.to_owned(), value.to_owned());
    }

    fn outage(&self) -> Result<(), CoordinationError> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(CoordinationError(Box::new(std::io::Error::other(
                "cache down",
            ))));
        }
        Ok(())
    }
}

impl Cache for Memory {
    fn get<'a>(&'a self, key: &'a str) -> CoordinationFuture<'a, Option<String>> {
        Box::pin(async move {
            self.outage()?;
            Ok(self.value(key))
        })
    }

    fn set<'a>(&'a self, key: &'a str, value: String, ttl: Duration) -> CoordinationFuture<'a, ()> {
        Box::pin(async move {
            assert_eq!(ttl, Duration::from_mins(5));
            self.sets.fetch_add(1, Ordering::SeqCst);
            self.outage()?;
            self.put(key, &value);
            Ok(())
        })
    }
}

pub(super) struct Fixture {
    pub server: Server,
    pub cache: Arc<Memory>,
    pub provider: Provider,
}

pub(super) async fn fixture(script: Script) -> Fixture {
    let server = serve(H2, script).await;
    let mut config = Config {
        base_url: server.base_url.clone(),
        max_retry_attempts: 0,
        request_delay: Duration::ZERO,
        ..Config::default()
    };
    config.distributed.enabled = false;
    let client =
        Client::new(config, &Secret::new("key"), server.client_tls(), None).expect("client");
    let cache = Arc::new(Memory::default());
    let provider =
        Provider::new(Arc::new(client), 2).with_cache(Arc::clone(&cache) as Arc<dyn Cache>);
    Fixture {
        server,
        cache,
        provider,
    }
}

pub(super) fn raw(id: &str, status: &str, org: &str, extra: &str) -> String {
    format!(
        r#"{{"id":"{id}","title":"t","status":"{status}","channel_id":"ch-{id}","channel":{{"id":"ch-{id}","name":"Member","org":"{org}"{extra}}}}}"#
    )
}

fn scheduled(id: &str, org: &str, hours: i64) -> String {
    let at = format(OffsetDateTime::now_utc() + time::Duration::hours(hours));
    format!(
        r#"{{"id":"{id}","status":"upcoming","channel_id":"window","start_scheduled":"{at}","channel":{{"id":"window","name":"Member","org":"{org}"}}}}"#
    )
}

pub(super) fn list(items: &[String]) -> String {
    format!("[{}]", items.join(","))
}

pub(super) fn ids(streams: &[Stream]) -> Vec<&str> {
    streams.iter().map(|stream| stream.id.as_str()).collect()
}

pub(super) fn queries(server: &Server) -> Vec<String> {
    server
        .seen()
        .into_iter()
        .map(|seen| seen.path_and_query)
        .collect()
}

#[tokio::test]
async fn live_streams_are_filtered_cached_and_requested_like_go() {
    let body = list(&[
        raw("live-1", "live", "Hololive", ""),
        raw("live-stars", "live", "Hololive", r#","suborg":"HOLOSTARS""#),
        raw("upcoming-ignored", "upcoming", "Hololive", ""),
    ]);
    let fx = fixture(Arc::new(move |_, _| Reply::owned(body.clone()))).await;

    let first = fx.provider.live_by_org(Org::Hololive).await.expect("live");
    let second = fx
        .provider
        .live_by_org(Org::Hololive)
        .await
        .expect("cached");

    assert_eq!(ids(&first), ["live-1"]);
    assert_eq!(first, second);
    assert_eq!(queries(&fx.server), [LIVE_QUERY]);
    let stored = fx.cache.value("live_streams").expect("cached");
    assert_eq!(stored, serde_json::to_string(&first).expect("encode"));
}

#[tokio::test]
async fn provider_results_are_capped_at_fifty() {
    let live: Vec<String> = (0..55)
        .map(|index| raw(&format!("l{index}"), "live", "Hololive", ""))
        .collect();
    let body = list(&live);
    let fx = fixture(Arc::new(move |_, _| Reply::owned(body.clone()))).await;

    let streams = fx.provider.live_by_org(Org::Hololive).await.expect("live");

    assert_eq!(streams.len(), 50);
}

#[tokio::test]
async fn a_failed_primary_is_an_error_and_is_not_cached() {
    let fx = fixture(Arc::new(|_, _| Reply::status(StatusCode::BAD_REQUEST))).await;
    let skipped = metrics::outcomes(false, "live_streams", "skipped");
    let failed = metrics::outcomes(true, "live_streams", "failed");

    let error = fx
        .provider
        .live_by_org(Org::Hololive)
        .await
        .expect_err("failed");

    assert_matches!(&error, StreamsError::Failed { failures, .. } if failures.len() == 1);
    assert_eq!(error.to_string(), "holodex live_streams primary failed");
    assert_eq!(
        hololive_shared::failure::render(&error),
        format!(
            "holodex live_streams primary failed: get streams by org (Hololive): holodex: api: {}: status=400",
            fx.server.base_url.clone() + "/live"
        )
    );
    assert_eq!(fx.cache.value("live_streams"), None);
    assert!(metrics::outcomes(false, "live_streams", "skipped") > skipped);
    assert!(metrics::outcomes(true, "live_streams", "failed") > failed);
}

#[tokio::test]
async fn a_partial_all_org_result_reports_failed_orgs_and_is_not_cached() {
    let body = list(&[raw("holo", "live", "Hololive", "")]);
    let fx = fixture(Arc::new(move |_, query: &str| {
        if query.contains("org=VSpo") {
            Reply::status(StatusCode::BAD_REQUEST)
        } else if query.contains("org=Hololive") {
            Reply::owned(body.clone())
        } else {
            Reply::json("[]")
        }
    }))
    .await;

    let error = fx
        .provider
        .live_by_org(Org::All)
        .await
        .expect_err("partial");

    let StreamsError::Partial { streams, .. } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(ids(streams), ["holo"]);
    assert_eq!(error.failed_orgs(), [Org::VSpo]);
    assert_eq!(
        error.to_string(),
        "holodex live_streams partial result: failed orgs [VSpo]"
    );
    assert_eq!(fx.cache.value("live_streams_all"), None);
    assert_eq!(fx.server.seen().len(), 4);
}

#[tokio::test]
async fn upcoming_streams_use_go_parameters_and_cache_the_window() {
    let body = list(&[
        scheduled("upcoming-1", "Hololive", 2),
        raw("live-ignored", "live", "Hololive", ""),
    ]);
    let fx = fixture(Arc::new(move |_, _| Reply::owned(body.clone()))).await;

    let first = fx
        .provider
        .upcoming_by_org(24, Org::Hololive)
        .await
        .expect("upcoming");
    let second = fx
        .provider
        .upcoming_by_org(24, Org::Hololive)
        .await
        .expect("cached");

    assert_eq!(ids(&first), ["upcoming-1"]);
    assert_eq!(first, second);
    assert_eq!(queries(&fx.server), [UPCOMING_QUERY]);
    assert!(fx.cache.value("upcoming_streams_24").is_some());
}

fn window_reply(query: &str, org: Org, indie: &str, holo: &str) -> Reply {
    if query.starts_with("/api/v2/users/live") {
        Reply::owned(indie.to_owned())
    } else if org == Org::All {
        Reply::json("[]")
    } else {
        Reply::owned(holo.to_owned())
    }
}

#[tokio::test]
async fn upcoming_windows_hold_for_independent_all_and_single_orgs() {
    for org in [Org::Independents, Org::All, Org::Hololive] {
        let payload = |org: &str| {
            list(&[
                scheduled("upcoming-2h", org, 2),
                scheduled("upcoming-48h", org, 48),
            ])
        };
        let (indie, holo) = (payload("Independents"), payload("Hololive"));
        let fx = fixture(Arc::new(move |_, query: &str| {
            window_reply(query, org, &indie, &holo)
        }))
        .await;

        for _ in 0..2 {
            let streams = fx
                .provider
                .upcoming_by_org(24, org)
                .await
                .expect("upcoming");
            assert_eq!(ids(&streams), ["upcoming-2h"], "{org}");
        }
        assert_eq!(fx.server.seen().len(), org.targets().len(), "{org}");
    }
}

#[tokio::test]
async fn upcoming_selection_uses_the_time_of_filtering() {
    let fx = fixture(Arc::new(|_, _| Reply::status(StatusCode::BAD_REQUEST))).await;
    let now = OffsetDateTime::now_utc();
    let at = |offset: Duration, past: bool| {
        Timestamp::new(if past { now - offset } else { now + offset })
    };
    let mut streams: Vec<Stream> = ["delayed", "soon", "later", "started", "unscheduled"]
        .iter()
        .map(|id| Stream {
            id: (*id).to_owned(),
            status: "upcoming".to_owned(),
            ..Stream::default()
        })
        .collect();
    streams[0].start_scheduled = at(Duration::from_hours(1), true);
    streams[1].start_scheduled = at(Duration::from_hours(2), false);
    streams[2].start_scheduled = at(Duration::from_hours(48), false);
    streams[3].start_actual = at(Duration::from_mins(1), true);
    let cached = serde_json::to_string(&streams).expect("encode");
    fx.cache.put("upcoming_streams_independents_24", &cached);
    fx.cache.put("upcoming_streams_independents_0", &cached);

    let within = fx
        .provider
        .upcoming_by_org(24, Org::Independents)
        .await
        .expect("cached");
    let unbounded = fx
        .provider
        .upcoming_by_org(0, Org::Independents)
        .await
        .expect("cached");

    assert_eq!(ids(&within), ["soon", "unscheduled"]);
    assert_eq!(ids(&unbounded), ["soon", "later", "unscheduled"]);
    assert!(fx.server.seen().is_empty());
}

#[tokio::test]
async fn cached_upcoming_streams_written_by_go_are_refiltered() {
    let fx = fixture(Arc::new(|_, _| Reply::status(StatusCode::BAD_REQUEST))).await;
    let now = OffsetDateTime::now_utc();
    let at = |hours: i64| format(now + time::Duration::hours(hours));
    fx.cache.put(
        "upcoming_streams_independents_24",
        &format!(
            r#"[{{"id":"within","title":"","channel_id":"","channel_name":"","status":"upcoming","start_scheduled":"{}","is_premiere":false}},{{"id":"beyond","title":"","channel_id":"","channel_name":"","status":"upcoming","start_scheduled":"{}","is_premiere":false}},{{"id":"delayed","title":"","channel_id":"","channel_name":"","status":"upcoming","start_scheduled":"{}","is_premiere":false}}]"#,
            at(2),
            at(48),
            at(-1)
        ),
    );

    let streams = fx
        .provider
        .upcoming_by_org(24, Org::Independents)
        .await
        .expect("cached");

    assert_eq!(ids(&streams), ["within"]);
    assert!(fx.server.seen().is_empty());
}

#[tokio::test]
async fn independent_streams_come_from_users_live_with_hydrated_orgs() {
    let body = list(&[
        r#"{"id":"sakuna","status":"live","channel_id":"UCrV1Hf5r8P148idjoSfrGEQ"}"#.to_owned(),
        r#"{"id":"override","status":"live","channel_id":"UCt30jJgChL8qeT9VPadidSw","channel":{"id":"UCt30jJgChL8qeT9VPadidSw","name":"O","org":"Somewhere"}}"#.to_owned(),
    ]);
    let fx = fixture(Arc::new(move |_, _| Reply::owned(body.clone()))).await;

    let independents = fx
        .provider
        .live_by_org(Org::Independents)
        .await
        .expect("indie");

    assert_eq!(ids(&independents), ["sakuna"]);
    assert_eq!(queries(&fx.server), [INDIE_QUERY]);
}

#[tokio::test]
async fn concurrent_misses_share_one_fetch_and_failures_do_not_poison_followers() {
    let body = list(&[raw("live-1", "live", "Hololive", "")]);
    let fx = fixture(Arc::new(move |index, _| {
        if index == 0 {
            Reply::status(StatusCode::BAD_REQUEST)
        } else {
            Reply {
                delay: Duration::from_millis(50),
                ..Reply::owned(body.clone())
            }
        }
    }))
    .await;

    let failed = fx.provider.live_by_org(Org::Hololive).await;
    let (first, second) = tokio::join!(
        fx.provider.live_by_org(Org::Hololive),
        fx.provider.live_by_org(Org::Hololive)
    );

    assert!(failed.is_err());
    assert_eq!(ids(&first.expect("first")), ["live-1"]);
    assert_eq!(ids(&second.expect("second")), ["live-1"]);
    assert_eq!(fx.server.seen().len(), 2);
}

#[tokio::test]
async fn cache_outages_still_return_fresh_results_to_each_caller() {
    let body = list(&[raw("live-1", "live", "Hololive", "")]);
    let fx = fixture(Arc::new(move |_, _| Reply::owned(body.clone()))).await;
    fx.cache.broken.store(true, Ordering::SeqCst);

    for _ in 0..2 {
        let streams = fx.provider.live_by_org(Org::Hololive).await.expect("live");
        assert_eq!(ids(&streams), ["live-1"]);
    }

    assert_eq!(fx.server.seen().len(), 2);
    assert_eq!(fx.cache.sets.load(Ordering::SeqCst), 2);
}

fn channels(range: std::ops::Range<usize>) -> String {
    let items: Vec<String> = range
        .map(|index| match index % 3 {
            0 => format!(r#"{{"id":"UC{index}","name":"c","photo":"https://x/{index}=s88-c"}}"#),
            1 => format!(r#"{{"id":"UC{index}","name":"c","photo":""}}"#),
            _ => format!(r#"{{"id":"UC{index}","name":"c"}}"#),
        })
        .collect();
    list(&items)
}

#[tokio::test]
async fn channel_photos_paginate_once_and_skip_channels_without_photos() {
    let fx = fixture(Arc::new(|index, _| {
        Reply::owned(if index == 0 {
            channels(0..50)
        } else {
            channels(50..53)
        })
    }))
    .await;

    let photos = fx.provider.channel_photos().await.expect("photos");
    let cached = fx.provider.channel_photos().await.expect("cached");

    assert_eq!(photos.len(), 18);
    assert_eq!(photos.get("UC50"), None);
    assert_eq!(photos.get("UC52"), None);
    assert_eq!(
        photos.get("UC0").map(String::as_str),
        Some("https://x/0=s88-c")
    );
    assert_eq!(photos, cached);
    assert_eq!(
        queries(&fx.server),
        [
            "/api/v2/channels?limit=50&offset=0&org=Hololive&type=vtuber",
            "/api/v2/channels?limit=50&offset=50&org=Hololive&type=vtuber",
        ]
    );
    assert!(fx.cache.value("hololive_channel_list").is_some());
}

#[tokio::test]
async fn channel_pagination_stops_at_the_go_offset_limit() {
    let fx = fixture(Arc::new(|_, _| Reply::owned(channels(0..50)))).await;

    fx.provider.channel_photos().await.expect("photos");

    assert_eq!(fx.server.seen().len(), 10);
}

#[tokio::test]
async fn channel_schedule_filters_sorts_caches_and_skips_error_cache() {
    let body = list(&[
        scheduled("later", "Hololive", 6),
        raw("live-now", "live", "Hololive", ""),
        scheduled("sooner", "Hololive", 2),
        raw("stars", "live", "Hololive", r#","suborg":"HOLOSTARS""#),
    ]);
    let fx = fixture(Arc::new(move |_, _| Reply::owned(body.clone()))).await;
    let with_live = fx
        .provider
        .channel_schedule("UC1", 24, true)
        .await
        .expect("with live");
    let cached = fx
        .provider
        .channel_schedule("UC1", 24, true)
        .await
        .expect("cached");
    let upcoming_only = fx
        .provider
        .channel_schedule("UC1", 24, false)
        .await
        .expect("upcoming only");

    assert_eq!(ids(&with_live), ["live-now", "sooner", "later"]);
    assert_eq!(with_live, cached);
    assert_eq!(ids(&upcoming_only), ["sooner", "later"]);
    assert_eq!(queries(&fx.server).len(), 2);
    assert!(queries(&fx.server)[0].contains("status=live%2Cupcoming"));
    assert!(queries(&fx.server)[1].contains("status=upcoming"));
    assert!(fx.cache.value("channel_schedule_UC1_24_true").is_some());

    let fail_fx = fixture(Arc::new(|_, _| Reply::status(StatusCode::BAD_GATEWAY))).await;
    assert!(
        fail_fx
            .provider
            .channel_schedule("UC1", 24, true)
            .await
            .is_err()
    );
    assert_eq!(fail_fx.cache.value("channel_schedule_UC1_24_true"), None);
}

#[tokio::test]
async fn channel_schedule_handles_huge_hours_and_upcoming_cache_hit() {
    let body = list(&[
        scheduled("soon", "Hololive", 2),
        scheduled("later", "Hololive", 48),
    ]);
    let fx = fixture(Arc::new(move |_, _| Reply::owned(body.clone()))).await;

    let uncached = fx
        .provider
        .channel_schedule("UC1", u32::MAX, false)
        .await
        .expect("huge hours must not panic");
    let cached = fx
        .provider
        .channel_schedule("UC1", u32::MAX, false)
        .await
        .expect("upcoming cache hit");

    assert_eq!(ids(&uncached), ["soon", "later"]);
    assert_eq!(uncached, cached);
    assert_eq!(queries(&fx.server).len(), 1);
}
