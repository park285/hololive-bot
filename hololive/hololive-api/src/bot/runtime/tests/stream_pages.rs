use std::collections::HashMap;
use std::future::{self, Future};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use hololive_bot_commands::collabmembers;
use hololive_bot_commands::handlers::fixture::FakeLookup;
use hololive_bot_commands::handlers::{CollabMembersReader, LiveQueryReader, StreamProvider};
use hololive_bot_commands::livequery::{self, Item, Snapshot, Status};
use hololive_db::postgres::Error as PgError;
use hololive_holodex::StreamsError;
use hololive_http::httpserver::{Reply, Router};
use hololive_shared::rfc3339::Timestamp;
use hololive_store::member::Member;
use http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use http::{Method, Request, StatusCode};
use http_body_util::Empty;
use time::{Duration, OffsetDateTime};

use crate::bot::runtime::streampage::StreamPages;

type ScheduleCalls = Mutex<Vec<(String, u32)>>;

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

#[derive(Clone)]
struct SharedStreams(Arc<FakeStreams>);

#[derive(Default)]
struct FakeStreams {
    upcoming: Vec<hololive_holodex::Stream>,
    schedule: Vec<hololive_holodex::Stream>,
    schedule_calls: ScheduleCalls,
}

impl StreamProvider for SharedStreams {
    fn upcoming_streams(
        &self,
        _hours: u32,
    ) -> impl Future<Output = Result<Vec<hololive_holodex::Stream>, StreamsError>> + Send {
        future::ready(Ok(self.0.upcoming.clone()))
    }

    fn channel_schedule(
        &self,
        channel_id: &str,
        hours: u32,
        _include_live: bool,
    ) -> impl Future<Output = Result<Vec<hololive_holodex::Stream>, hololive_holodex::Error>> + Send
    {
        self.0
            .schedule_calls
            .lock()
            .expect("calls")
            .push((channel_id.to_owned(), hours));
        future::ready(Ok(self.0.schedule.clone()))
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
                started_at: Some(now - Duration::minutes(30)),
                observed_at: now,
            })
            .collect(),
        as_of: now,
        status: Status::Complete,
        channels: Vec::new(),
        truncated: false,
    }
}

fn upcoming(id: &str, channel_id: &str) -> hololive_holodex::Stream {
    hololive_holodex::Stream {
        id: id.to_owned(),
        title: format!("Title {id}"),
        channel_id: channel_id.to_owned(),
        channel_name: format!("Channel {channel_id}"),
        status: "upcoming".to_owned(),
        start_scheduled: Timestamp::new(
            OffsetDateTime::now_utc() + Duration::hours(2) + Duration::seconds(30),
        ),
        start_actual: None,
        duration: None,
        thumbnail: String::new(),
        link: String::new(),
        topic_id: None,
        viewer_count: None,
        channel: None,
    }
}

fn pekora() -> Member {
    Member {
        id: 1,
        channel_id: "UC1".to_owned(),
        name: "Usada Pekora".to_owned(),
        short_korean_name: "페코라".to_owned(),
        ..Member::default()
    }
}

async fn fetch_with(
    live: FakeLive,
    streams: Arc<FakeStreams>,
    method: Method,
    path: &str,
) -> Reply {
    let route = StreamPages::new(
        live,
        SharedStreams(streams),
        FakeCollabs,
        FakeLookup::new(vec![pekora()]),
    )
    .route(Arc::new(AtomicBool::new(false)));
    let router = Router::extra_only(route, &[]);
    let request = Request::builder()
        .method(method)
        .uri(path)
        .body(Empty::<Bytes>::new())
        .expect("request");
    router.respond(request, None).await
}

async fn fetch(live: FakeLive, method: Method, path: &str) -> Reply {
    fetch_with(live, Arc::default(), method, path).await
}

fn body(reply: &Reply) -> &str {
    std::str::from_utf8(reply.body()).expect("utf8")
}

#[tokio::test]
async fn live_page_lists_every_stream_with_escaped_text() {
    let served = fetch(FakeLive(Some(snapshot(20))), Method::GET, "/live").await;
    assert_eq!(served.status(), StatusCode::OK);
    assert_eq!(served.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
    assert!(served.headers().contains_key(CONTENT_SECURITY_POLICY));
    let html = body(&served);
    assert!(html.contains("지금 방송 중 <em>20</em>명"), "{html}");
    assert_eq!(html.matches("<li>").count(), 20);
    assert!(
        html.contains("<span class=\"when\">30분째</span>"),
        "{html}"
    );
    assert!(html.contains("&lt;b&gt;방송&lt;/b&gt; 19"), "{html}");
    assert!(!html.contains("<b>"), "{html}");
    assert!(html.contains("href=\"https://youtube.com/watch?v=vid00000019\""));
}

#[tokio::test]
async fn live_page_reports_empty_and_failed_queries() {
    let empty = fetch(FakeLive(Some(snapshot(0))), Method::GET, "/live").await;
    assert!(body(&empty).contains("현재 방송 중인 멤버가 없습니다."));

    let failed = fetch(FakeLive(None), Method::GET, "/live").await;
    assert_eq!(failed.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(failed.headers()[CACHE_CONTROL], "no-store");

    let other = fetch(FakeLive(Some(snapshot(1))), Method::GET, "/live/x").await;
    assert_eq!(other.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn upcoming_page_lists_all_or_only_the_linked_channels() {
    let streams = Arc::new(FakeStreams {
        upcoming: vec![
            upcoming("v1", "UC1"),
            upcoming("v2", "UC1"),
            upcoming("v3", "UC2"),
        ],
        ..FakeStreams::default()
    });

    let all = fetch_with(
        FakeLive(None),
        Arc::clone(&streams),
        Method::GET,
        "/upcoming",
    )
    .await;
    assert_eq!(all.status(), StatusCode::OK);
    let html = body(&all);
    assert!(html.contains("24시간 내 예정 방송 <em>3</em>개"), "{html}");
    assert_eq!(html.matches("<li>").count(), 3);
    assert!(
        html.contains("<span class=\"badge soon\">예정</span>"),
        "{html}"
    );
    assert!(
        html.contains("<strong class=\"name\">Channel UC2</strong>"),
        "{html}"
    );

    let member = fetch_with(
        FakeLive(None),
        streams,
        Method::GET,
        "/upcoming?ch=UC1&ch=UC1",
    )
    .await;
    let html = body(&member);
    assert!(
        html.contains("페코라 24시간 내 예정 방송 <em>2</em>개"),
        "{html}"
    );
    assert_eq!(html.matches("<li>").count(), 2);
    assert!(
        html.contains("<span class=\"note\">2시간 후 시작</span>"),
        "{html}"
    );
    assert!(html.contains("href=\"/upcoming?ch=UC1\""), "{html}");
}

#[tokio::test]
async fn schedule_page_serves_known_members_for_the_linked_days() {
    let streams = Arc::new(FakeStreams {
        schedule: vec![upcoming("s1", "UC1"), upcoming("s2", "UC1")],
        ..FakeStreams::default()
    });
    let served = fetch_with(
        FakeLive(None),
        Arc::clone(&streams),
        Method::GET,
        "/schedule?ch=UC1&days=3",
    )
    .await;
    assert_eq!(served.status(), StatusCode::OK);
    let html = body(&served);
    assert!(html.contains("페코라 3일 일정 <em>2</em>개"), "{html}");
    assert_eq!(
        html.matches("<strong class=\"name\">페코라</strong>")
            .count(),
        2,
        "{html}"
    );
    assert!(
        html.contains("href=\"/schedule?ch=UC1&amp;days=3\""),
        "{html}"
    );
    assert_eq!(
        *streams.schedule_calls.lock().expect("calls"),
        vec![("UC1".to_owned(), 72)]
    );
}

#[tokio::test]
async fn alarm_pages_list_the_linked_streams_in_order() {
    let streams = Arc::new(FakeStreams {
        upcoming: vec![
            upcoming("upc00000001", "UC1"),
            upcoming("upc00000002", "UC2"),
        ],
        ..FakeStreams::default()
    });
    let path = "/streams?v=upc00000001&v=vid00000002&v=gone0000000";
    let served = fetch_with(FakeLive(Some(snapshot(3))), streams, Method::GET, path).await;
    assert_eq!(served.status(), StatusCode::OK);
    let html = body(&served);
    assert!(html.contains("알림 방송 <em>2</em>개"), "{html}");
    assert_eq!(html.matches("<li>").count(), 2);
    let upcoming_at = html.find("watch?v=upc00000001").expect("upcoming row");
    let live_at = html.find("watch?v=vid00000002").expect("live row");
    assert!(upcoming_at < live_at, "{html}");
    assert!(!html.contains("upc00000002") && !html.contains("vid00000001"));
    assert!(
        html.contains("href=\"/streams?v=upc00000001&amp;v=vid00000002&amp;v=gone0000000\""),
        "{html}"
    );

    let gone = fetch(
        FakeLive(Some(snapshot(1))),
        Method::GET,
        "/streams?v=gone0000000",
    )
    .await;
    assert!(body(&gone).contains("알림 방송이 끝났거나"));
}

#[tokio::test]
async fn stream_pages_reject_malformed_or_unknown_targets() {
    let streams = Arc::new(FakeStreams::default());
    for path in [
        "/schedule",
        "/schedule?ch=UC1&ch=UC2",
        "/schedule?ch=%3Cscript%3E",
        "/schedule?ch=UC1&days=abc",
        "/schedule?ch=UC9",
        "/upcoming?ch=",
        "/upcoming?ch=a%22b",
        "/streams",
        "/streams?v=short",
        "/streams?v=%3Cscript%3E",
    ] {
        let served = fetch_with(FakeLive(None), Arc::clone(&streams), Method::GET, path).await;
        assert_eq!(served.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let too_many = (0..17)
        .map(|index| format!("ch=UC{index}"))
        .collect::<Vec<_>>()
        .join("&");
    let served = fetch_with(
        FakeLive(None),
        Arc::clone(&streams),
        Method::GET,
        &format!("/upcoming?{too_many}"),
    )
    .await;
    assert_eq!(served.status(), StatusCode::NOT_FOUND);
    assert!(streams.schedule_calls.lock().expect("calls").is_empty());
}
