use std::collections::HashMap;
use std::future::{self, Future};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use bytes::Bytes;
use hololive_shared::httpserver::{Reply, Router};
use hololive_shared::postgres::Error as PgError;
use http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use http::{Method, Request, StatusCode};
use http_body_util::Empty;
use time::OffsetDateTime;

use crate::bot::collabmembers;
use crate::bot::handlers::{CollabMembersReader, LiveQueryReader};
use crate::bot::livequery::{self, Item, Snapshot, Status};
use crate::bot::runtime::livepage::{self, LivePage};

#[derive(Clone)]
struct FakeLive(Option<Snapshot>);

impl LiveQueryReader for FakeLive {
    fn query(
        &self,
        _request: &livequery::Request,
    ) -> impl Future<Output = Result<Snapshot, livequery::Error>> + Send {
        future::ready(
            self.0
                .clone()
                .ok_or(livequery::Error::Query(PgError::PoolClosed)),
        )
    }
}

struct FakeCollabs;

impl CollabMembersReader for FakeCollabs {
    fn display_names(
        &self,
        _videos: &[collabmembers::Video],
    ) -> impl Future<Output = Result<HashMap<String, Vec<String>>, collabmembers::Error>> + Send
    {
        future::ready(Ok(HashMap::new()))
    }
}

fn snapshot(count: usize) -> Snapshot {
    let now = OffsetDateTime::from_unix_timestamp(1_800_000_000).expect("now");
    Snapshot {
        items: (0..count)
            .map(|index| Item {
                video_id: format!("vid{index:08}"),
                channel_id: format!("UC{index}"),
                channel_name: format!("멤버{index}"),
                org: "Hololive".to_owned(),
                title: format!("【歌枠】<b>방송</b> {index}"),
                started_at: Some(now - time::Duration::minutes(30)),
                observed_at: now,
            })
            .collect(),
        as_of: now,
        status: Status::Complete,
        channels: Vec::new(),
        truncated: false,
    }
}

async fn fetch(live: FakeLive, method: Method, path: &str) -> Reply {
    let page = Arc::new(LivePage::new(live, FakeCollabs));
    let router = Router::extra_only(livepage::extra(page, Arc::new(AtomicBool::new(false))), &[]);
    let request = Request::builder()
        .method(method)
        .uri(path)
        .body(Empty::<Bytes>::new())
        .expect("request");
    router.respond(request, None).await
}

#[tokio::test]
async fn live_page_lists_every_stream_with_escaped_text() {
    let served = fetch(FakeLive(Some(snapshot(20))), Method::GET, "/live").await;
    assert_eq!(served.status(), StatusCode::OK);
    assert_eq!(served.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
    assert!(served.headers().contains_key(CONTENT_SECURITY_POLICY));
    let html = std::str::from_utf8(served.body()).expect("utf8");
    assert!(html.contains("지금 방송 중 <em>20</em>명"), "{html}");
    assert_eq!(html.matches("<li>").count(), 20);
    assert!(
        html.contains("<span class=\"elapsed\">30분째</span>"),
        "{html}"
    );
    assert!(html.contains("&lt;b&gt;방송&lt;/b&gt; 19"), "{html}");
    assert!(!html.contains("<b>"), "{html}");
    assert!(html.contains("href=\"https://youtube.com/watch?v=vid00000019\""));
}

#[tokio::test]
async fn live_page_reports_empty_and_failed_queries() {
    let empty = fetch(FakeLive(Some(snapshot(0))), Method::GET, "/live").await;
    let html = std::str::from_utf8(empty.body()).expect("utf8");
    assert!(html.contains("현재 방송 중인 멤버가 없습니다."), "{html}");

    let failed = fetch(FakeLive(None), Method::GET, "/live").await;
    assert_eq!(failed.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(failed.headers()[CACHE_CONTROL], "no-store");

    let other = fetch(FakeLive(Some(snapshot(1))), Method::GET, "/live/x").await;
    assert_eq!(other.status(), StatusCode::NOT_FOUND);
}
