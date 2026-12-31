use std::sync::Arc;
use std::time::Duration;

use hololive_store::member::{Member, Roster};
use http::{StatusCode, Version};
use time::OffsetDateTime;

use super::server::{Reply, Script, Server, serve};
use crate::official::{Config, Official, Reason};

const HTTP1: &[&[u8]] = &[b"http/1.1"];

fn exported_count(series: &str) -> u64 {
    let mut families = hololive_shared::metrics::Families::default();
    crate::export(&mut families);
    let rendered = String::from_utf8(families.render()).expect("utf-8");
    rendered
        .lines()
        .find_map(|line| line.strip_prefix(series)?.trim().parse().ok())
        .unwrap_or(0)
}

fn request_count(outcome: &str, reason: Reason) -> u64 {
    exported_count(&format!(
        r#"hololive_official_schedule_requests_total{{outcome="{outcome}",reason="{}",source="api"}}"#,
        reason.into_str()
    ))
}

fn page_count(outcome: &str, reason: Reason) -> u64 {
    exported_count(&format!(
        r#"hololive_holodex_official_schedule_fallback_total{{operation="official_schedule_page",outcome="{outcome}",reason="{}"}}"#,
        reason.into_str()
    ))
}

pub(super) fn jst(hours: i64) -> String {
    let offset = time::UtcOffset::from_hms(9, 0, 0).expect("offset");
    let at = (OffsetDateTime::now_utc() + time::Duration::hours(hours)).to_offset(offset);
    format!(
        "{:04}/{:02}/{:02} {:02}:{:02}:{:02}",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    )
}

pub(super) fn page(rows: &[String]) -> String {
    format!(
        r#"{{"dateGroupList":[{{"videoList":[{}]}}]}}"#,
        rows.join(",")
    )
}

pub(super) fn row(id: &str, name: &str, hours: i64) -> String {
    format!(
        r#"{{"datetime":"{}","url":"https://www.youtube.com/watch?v={id}","name":"{name}","title":"{id}"}}"#,
        jst(hours)
    )
}

pub(super) fn json(body: String) -> Reply {
    Reply {
        headers: vec![("content-type", "application/json; charset=utf-8".to_owned())],
        ..Reply::owned(body)
    }
}

fn roster(members: &[(&str, &str)]) -> Roster {
    Roster::new(
        members
            .iter()
            .zip(1..)
            .map(|((name, channel_id), id)| Member {
                id,
                name: (*name).to_owned(),
                channel_id: (*channel_id).to_owned(),
                ..Member::default()
            })
            .collect(),
    )
}

pub(super) async fn official_with(
    script: Script,
    tune: impl FnOnce(&mut Config),
) -> (Server, Official) {
    let server = serve(HTTP1, script).await;
    let mut config = Config {
        base_url: server.base_url.trim_end_matches("/api/v2").to_owned(),
        ..Config::default()
    };
    tune(&mut config);
    let members = roster(&[("Member One", "channel-1"), ("Member Two", "channel-2")]);
    let official = Official::new(config, members, server.client_tls()).expect("official");
    (server, official)
}

pub(super) async fn official(script: Script) -> (Server, Official) {
    official_with(script, |_| {}).await
}

#[tokio::test]
async fn the_api_is_requested_over_http1_with_go_headers_and_mapped() {
    let body = page(&[
        row("video_two", "Member Two", 2),
        row("video_one", "Member One", 1),
    ]);
    let (server, official) = official(Arc::new(move |_, _| json(body.clone()))).await;

    let streams = official.upcoming(0).await.expect("upcoming");

    let mapped: Vec<(&str, &str)> = streams
        .iter()
        .map(|stream| (stream.id.as_str(), stream.channel_id.as_str()))
        .collect();
    assert_eq!(
        mapped,
        [("video_one", "channel-1"), ("video_two", "channel-2")]
    );
    let seen = server.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path_and_query, "/api/list/2");
    assert_eq!(seen[0].version, Version::HTTP_11);
    assert_eq!(seen[0].headers["accept"], "application/json");
    assert_eq!(
        seen[0].headers["user-agent"],
        hololive_shared::useragent::KAKAOTALK_ANDROID
    );
}

type Contract = (u16, &'static str, &'static str, Option<Reason>);

const JSON_TYPE: &str = "application/json";

const CONTRACT: [Contract; 12] = [
    (
        200,
        "application/json; charset=utf-8",
        r#"{"dateGroupList":[]}"#,
        None,
    ),
    (200, "text/html", "<html></html>", Some(Reason::ContentType)),
    (404, JSON_TYPE, "{}", Some(Reason::Status)),
    (403, JSON_TYPE, "{}", Some(Reason::Status)),
    (429, JSON_TYPE, "{}", Some(Reason::Status)),
    (503, JSON_TYPE, "{}", Some(Reason::Status)),
    (200, JSON_TYPE, "{", Some(Reason::Decode)),
    (200, JSON_TYPE, "{}", Some(Reason::Schema)),
    (200, JSON_TYPE, "[]", Some(Reason::Schema)),
    (
        200,
        JSON_TYPE,
        r#"{"dateGroupList":null}"#,
        Some(Reason::Schema),
    ),
    (
        200,
        JSON_TYPE,
        r#"{"dateGroupList":{}}"#,
        Some(Reason::Schema),
    ),
    (
        200,
        "",
        r#"{"dateGroupList":[{}]}"#,
        Some(Reason::ContentType),
    ),
];

async fn check_contract((status, content_type, body, reason): Contract) {
    let headers = if content_type.is_empty() {
        Vec::new()
    } else {
        vec![("content-type", content_type.to_owned())]
    };
    let reply = Reply {
        status: StatusCode::from_u16(status).expect("status"),
        headers,
        ..Reply::json(body)
    };
    let (_server, official) = official(Arc::new(move |_, _| reply.clone())).await;
    let before = reason.map_or(0, |reason| request_count("error", reason));

    let outcome = official.upcoming(24).await;

    let Some(reason) = reason else {
        assert_eq!(outcome.expect("valid empty page").len(), 0);
        return;
    };
    let error = outcome.expect_err("rejected");
    assert_eq!(error.reason(), reason, "{status} {content_type} {body}");
    assert!(request_count("error", reason) > before);
}

#[tokio::test]
async fn response_contract_failures_are_classified_like_go() {
    for contract in CONTRACT {
        check_contract(contract).await;
    }
}

#[tokio::test]
async fn redirects_are_rejected_without_following_them() {
    let body = page(&[]);
    let (server, official) = official(Arc::new(move |_, path| {
        if path.contains("elsewhere") {
            json(body.clone())
        } else {
            Reply {
                headers: vec![("location", "/elsewhere".to_owned())],
                ..Reply::status(StatusCode::FOUND)
            }
        }
    }))
    .await;

    let error = official.upcoming(24).await.expect_err("302");

    assert_eq!(error.reason(), Reason::Status);
    assert_eq!(server.seen().len(), 1);
}

#[tokio::test]
async fn oversized_bodies_are_rejected() {
    let (_server, official) = official_with(Arc::new(|_, _| json("x".repeat(128))), |config| {
        config.max_response_body_bytes = 32;
    })
    .await;

    let error = official.upcoming(24).await.expect_err("oversize");

    assert_eq!(error.reason(), Reason::Oversize);
}

#[tokio::test]
async fn concurrent_reads_share_one_request_and_the_page_cache_expires() {
    let body = page(&[row("cached", "Member", 1)]);
    let script: Script = Arc::new(move |_, _| Reply {
        delay: Duration::from_millis(200),
        ..json(body.clone())
    });
    let (server, official) = official_with(script, |config| {
        config.page_cache_ttl = Duration::from_millis(600);
    })
    .await;
    let hits = page_count("hit", Reason::Matched);

    let mut readers = tokio::task::JoinSet::new();
    for _ in 0..6 {
        let official = official.clone();
        readers.spawn(async move { official.upcoming(0).await });
    }
    let results = readers.join_all().await;
    let cached = official.upcoming(0).await.expect("cached");

    assert!(
        results
            .iter()
            .all(|result| result.as_ref().is_ok_and(|streams| streams.len() == 1))
    );
    assert_eq!(cached[0].id, "cached");
    assert_eq!(server.seen().len(), 1);
    assert!(page_count("hit", Reason::Matched) >= hits + 7);
    tokio::time::sleep(Duration::from_millis(700)).await;
    official.upcoming(0).await.expect("expired");
    assert_eq!(server.seen().len(), 2);
}

#[tokio::test]
async fn a_shared_load_survives_its_first_caller_being_dropped() {
    let script: Script = Arc::new(|_, _| Reply {
        delay: Duration::from_millis(300),
        ..json(r#"{"dateGroupList":[]}"#.to_owned())
    });
    let (server, official) = official(script).await;
    let first = official.clone();
    let leader = tokio::spawn(async move { first.upcoming(24).await });
    while server.seen().is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    leader.abort();
    let waiter = official.upcoming(24).await;

    assert!(leader.await.is_err_and(|error| error.is_cancelled()));
    assert_eq!(waiter.expect("waiter").len(), 0);
    assert_eq!(server.seen().len(), 1);
}
