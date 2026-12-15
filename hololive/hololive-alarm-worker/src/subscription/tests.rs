use std::sync::Arc;

use bytes::Bytes;
use hololive_dbtest::TestDatabase;
use hololive_shared::contracts::alarm::AlarmKind::{self, Community, Live, Shorts};
use hololive_shared::contracts::alarm::subscription::{
    ADVANCE_PATH, ENTRY_PAGE_PATH, Entry, EntryPage, EntryPageRequest, RoomName, RoomSubscription,
    SUBSCRIBE_PATH, Subscribe, Unsubscribe, live_rooms_path, room_view_path,
};
use hololive_shared::health::Health;
use hololive_shared::httpserver::{Metrics, Router, RuntimeRoutes};
use hololive_shared::postgres::{Pool, Querier, Statement};
use hololive_shared::secret::Secret;
use http::{Method, Request, StatusCode};
use http_body_util::Full;
use tokio::sync::watch;

use super::{Invalid, Removal, RoomLabel, Store, Subscription, Subscriptions, routes};
use hololive_shared::alarmtiming::Targets;

const ROLE: &str = "hololive_alarm_worker";
const KEY: &str = "test-key";
const UNIT_B: &str = "UC3OH5FKQ3qtl4uRme_vZTgA";
const PEKORA: &str = "UCtest-pekora";
const MIKO: &str = "UCtest-miko";
const UNKNOWN: &str = "UCtest-unknown";

const MINIMAL: &str = r#"{"room_id":"r","channel_id":"c"}"#;
const BIRTHDAY: &str = r#"{"room_id":"r","channel_id":"c","alarm_types":["BIRTHDAY"]}"#;
const UNKNOWN_FIELD: &str = r#"{"room_id":"r","channel_id":"c","extra":1}"#;
const STORE_UNAVAILABLE: &str = r#"{"success":false,"error":"alarm_store_unavailable","message":"alarm subscriptions unavailable"}"#;

const ROW: Statement = Statement::asset(
    "SELECT alarm_types::text[], room_name, user_name FROM alarms
     WHERE room_id = $1 AND channel_id = $2 AND host_id = $3",
);
const MEMBER: Statement = Statement::asset(
    "INSERT INTO members (id, slug, channel_id, english_name, korean_name, short_korean_name, org, sync_source)
     VALUES ($1, $2, $3, $4, $5, $6, 'Hololive', 'test')",
);
const PAUSE: Statement = Statement::asset(
    "INSERT INTO kakao_room_delivery_pauses (room_id, reason, paused_at)
     VALUES ($1, 'room_not_joined', now())",
);

type Names<'a> = (&'a str, Option<&'a str>, Option<&'a str>);

#[derive(Debug, PartialEq, Eq)]
struct Stored {
    kinds: Vec<String>,
    room_name: String,
    user_name: String,
}

impl Stored {
    fn new(kinds: &[&str], room_name: &str, user_name: &str) -> Self {
        Self {
            kinds: labels(kinds),
            room_name: room_name.to_owned(),
            user_name: user_name.to_owned(),
        }
    }
}

struct Fixture {
    db: TestDatabase,
    store: Store,
}

impl Fixture {
    async fn new() -> Self {
        let db = TestDatabase::new().await;
        let store = Store::new(db.open_role_pool(ROLE).await);
        Self { db, store }
    }

    fn admin(&self) -> &Pool {
        self.db.pool()
    }

    async fn subscribe(&self, request: Subscribe) -> bool {
        let subscription = Subscription::parse(&request).expect("valid subscription");
        self.store
            .subscribe(&subscription)
            .await
            .expect("subscribe")
    }

    async fn unsubscribe(&self, room: &str, channel: &str, kinds: &[AlarmKind]) -> bool {
        let removal = Removal::parse(&Unsubscribe {
            room_id: room.to_owned(),
            channel_id: channel.to_owned(),
            alarm_types: kinds.to_vec(),
            ..Unsubscribe::default()
        })
        .expect("valid removal");
        self.store.unsubscribe(&removal).await.expect("unsubscribe")
    }

    async fn row(&self, room: &str, channel: &str, host: &str) -> Option<Stored> {
        let lease = self.admin().acquire().await.expect("lease");
        let row = lease
            .query_opt(&ROW, &[&room, &channel, &host])
            .await
            .expect("row")?;
        Some(Stored {
            kinds: row.get(0),
            room_name: row.get(1),
            user_name: row.get(2),
        })
    }

    async fn member(&self, id: i32, channel: &str, names: Names<'_>) {
        let (english, korean, short) = names;
        let slug = format!("test-{id}");
        self.admin()
            .acquire()
            .await
            .expect("lease")
            .execute(&MEMBER, &[&id, &slug, &channel, &english, &korean, &short])
            .await
            .expect("member");
    }
}

fn request(room: &str, channel: &str, kinds: &[AlarmKind]) -> Subscribe {
    Subscribe {
        room_id: room.to_owned(),
        channel_id: channel.to_owned(),
        alarm_types: kinds.to_vec(),
        ..Subscribe::default()
    }
}

fn labels(kinds: &[&str]) -> Vec<String> {
    kinds.iter().map(|kind| (*kind).to_owned()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subscribing_merges_kinds_and_reports_only_new_ones() {
    let fixture = Fixture::new().await;
    let named = |name: &str, kinds: &[AlarmKind]| Subscribe {
        room_name: name.to_owned(),
        user_name: "구독자".to_owned(),
        ..request("room", PEKORA, kinds)
    };

    let added = [
        fixture.subscribe(request("room", PEKORA, &[Live])).await,
        fixture.subscribe(request("room", PEKORA, &[Live])).await,
        fixture.subscribe(named("첫 방", &[Shorts, Live])).await,
        fixture.subscribe(named("바뀐 방", &[Live])).await,
        fixture
            .subscribe(request("room", PEKORA, &[Live, Shorts]))
            .await,
    ];

    assert_eq!(added, [true, false, true, false, false]);
    assert_eq!(
        fixture.row("room", PEKORA, "").await,
        Some(Stored::new(&["LIVE", "SHORTS"], "바뀐 방", "구독자"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subscription_without_kinds_covers_every_subscribable_kind() {
    let fixture = Fixture::new().await;

    assert!(fixture.subscribe(request("room", PEKORA, &[])).await);

    assert_eq!(
        fixture.row("room", PEKORA, "").await,
        Some(Stored::new(&["LIVE", "COMMUNITY", "SHORTS"], "", ""))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_subscriptions_to_one_target_all_land() {
    let fixture = Fixture::new().await;

    let added = tokio::join!(
        fixture.subscribe(request("room", PEKORA, &[Live])),
        fixture.subscribe(request("room", PEKORA, &[Community])),
        fixture.subscribe(request("room", PEKORA, &[Shorts])),
    );

    assert_eq!(added, (true, true, true));
    assert_eq!(
        fixture.row("room", PEKORA, "").await.map(|row| row.kinds),
        Some(labels(&["LIVE", "COMMUNITY", "SHORTS"]))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsubscribing_trims_kinds_and_drops_the_emptied_subscription() {
    let fixture = Fixture::new().await;
    fixture.subscribe(request("room", PEKORA, &[])).await;

    let trimmed = fixture.unsubscribe("room", PEKORA, &[Community]).await;
    let repeated = fixture.unsubscribe("room", PEKORA, &[Community]).await;
    let remaining = fixture.row("room", PEKORA, "").await.map(|row| row.kinds);
    let emptied = fixture.unsubscribe("room", PEKORA, &[Live, Shorts]).await;
    let after_empty = fixture.row("room", PEKORA, "").await;
    fixture
        .subscribe(request("room", PEKORA, &[Live, Shorts]))
        .await;
    let whole = fixture.unsubscribe("room", PEKORA, &[]).await;
    let absent = fixture.unsubscribe("room", PEKORA, &[]).await;

    assert_eq!(
        (trimmed, repeated, emptied, whole, absent),
        (true, false, true, true, false)
    );
    assert_eq!(remaining, Some(labels(&["LIVE", "SHORTS"])));
    assert_eq!(after_empty, None);
    assert_eq!(fixture.row("room", PEKORA, "").await, None);
}

#[test]
fn requests_outside_the_subscription_contract_are_invalid() {
    let hosted = |channel: &str, host: &str| Subscribe {
        host_id: host.to_owned(),
        ..request("room", channel, &[Live])
    };
    let cases = [
        (request(" ", PEKORA, &[Live]), Invalid::RoomId),
        (request(&"방".repeat(101), PEKORA, &[Live]), Invalid::RoomId),
        (request("room", "", &[Live]), Invalid::ChannelId),
        (
            request("room", &"c".repeat(65), &[Live]),
            Invalid::ChannelId,
        ),
        (hosted(UNIT_B, "nobody"), Invalid::HostId),
        (hosted(PEKORA, "kiyosumi-lyra"), Invalid::HostId),
        (
            request("room", PEKORA, &[AlarmKind::Birthday]),
            Invalid::Kind(AlarmKind::Birthday),
        ),
    ];
    for (request, invalid) in cases {
        assert_eq!(Subscription::parse(&request), Err(invalid), "{request:?}");
    }
    assert!(Subscription::parse(&request(&"방".repeat(100), PEKORA, &[Live])).is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_view_names_members_and_unit_hosts() {
    let fixture = Fixture::new().await;
    fixture
        .member(990_001, PEKORA, ("Pekora", Some("페코라"), Some("")))
        .await;
    fixture
        .member(990_002, PEKORA, ("Pekora alt", Some("다른 이름"), None))
        .await;
    fixture
        .member(990_003, MIKO, ("Miko", None, Some("미코")))
        .await;
    fixture.subscribe(request("room", PEKORA, &[Live])).await;
    fixture.subscribe(request("room", MIKO, &[Shorts])).await;
    fixture
        .subscribe(request("room", UNKNOWN, &[Community]))
        .await;
    fixture
        .subscribe(Subscribe {
            host_id: "kiyosumi-lyra".to_owned(),
            ..request("room", UNIT_B, &[Live])
        })
        .await;
    fixture.subscribe(request("other", MIKO, &[Live])).await;

    let view = fixture.store.room_view("room").await.expect("view");

    let expected = [
        (PEKORA, "", "페코라", Live),
        (MIKO, "", "미코", Shorts),
        (UNKNOWN, "", UNKNOWN, Community),
        (UNIT_B, "kiyosumi-lyra", "라이라[유닛b]", Live),
    ]
    .map(|(channel, host, name, kind)| RoomSubscription {
        channel_id: channel.to_owned(),
        host_id: host.to_owned(),
        member_name: name.to_owned(),
        alarm_types: vec![kind],
    });
    assert_eq!(view, expected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_removal_leaves_other_hosts_and_the_channel_untouched() {
    let fixture = Fixture::new().await;
    for host in ["", "kiyosumi-lyra", "reimei-mira"] {
        fixture
            .subscribe(Subscribe {
                host_id: host.to_owned(),
                ..request("room", UNIT_B, &[Live, Shorts])
            })
            .await;
    }
    let remove = Removal::parse(&Unsubscribe {
        room_id: "room".to_owned(),
        channel_id: UNIT_B.to_owned(),
        host_id: "kiyosumi-lyra".to_owned(),
        ..Unsubscribe::default()
    })
    .expect("valid host");
    assert!(fixture.store.unsubscribe(&remove).await.expect("remove"));
    assert!(
        !fixture
            .store
            .unsubscribe(&remove)
            .await
            .expect("already removed")
    );
    assert!(fixture.row("room", UNIT_B, "").await.is_some());
    assert!(fixture.row("room", UNIT_B, "reimei-mira").await.is_some());
    assert!(fixture.unsubscribe("room", UNIT_B, &[]).await);
    assert!(!fixture.unsubscribe("room", UNIT_B, &[]).await);
    assert_eq!(fixture.store.count().await.expect("room pairs"), 1);
    let remaining = fixture.store.room_view("room").await.expect("view");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].host_id, "reimei-mira");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clearing_a_room_reports_the_subscriptions_it_deleted() {
    let fixture = Fixture::new().await;
    fixture.subscribe(request("room", PEKORA, &[Live])).await;
    fixture.subscribe(request("room", MIKO, &[Live])).await;
    fixture.subscribe(request("other", MIKO, &[Live])).await;

    let first = fixture.store.clear_room("room").await.expect("clear");
    let second = fixture.store.clear_room("room").await.expect("clear again");

    assert_eq!((first, second), (2, 0));
    assert_eq!(fixture.store.count().await.expect("count"), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn entries_prefer_the_display_name_then_the_kakao_room_name() {
    let fixture = Fixture::new().await;
    fixture
        .member(990_001, PEKORA, ("Pekora", Some("페코라"), None))
        .await;
    fixture
        .subscribe(Subscribe {
            room_name: "카톡방".to_owned(),
            ..request("r1", PEKORA, &[Live])
        })
        .await;
    fixture.subscribe(request("r1", UNKNOWN, &[Shorts])).await;
    fixture.subscribe(request("r2", PEKORA, &[Live])).await;
    let label = |room: &str, name: &str| {
        RoomLabel::parse(&RoomName {
            room_id: room.to_owned(),
            room_name: name.to_owned(),
        })
        .expect("valid label")
    };
    let entry = |room: &str, name: &str, channel: &str, member: &str| Entry {
        room_id: room.to_owned(),
        room_name: name.to_owned(),
        channel_id: channel.to_owned(),
        member_name: member.to_owned(),
    };

    let before = fixture.store.entries().await.expect("entries");
    fixture
        .store
        .name_room(&label("r2", "표시명"))
        .await
        .expect("name");
    let named = fixture.store.entries().await.expect("named entries");
    fixture
        .store
        .name_room(&label("r2", " "))
        .await
        .expect("unname");
    let unnamed = fixture.store.entries().await.expect("unnamed entries");

    assert_eq!(
        before,
        [
            entry("r1", "카톡방", PEKORA, "페코라"),
            entry("r1", "카톡방", UNKNOWN, ""),
            entry("r2", "r2", PEKORA, "페코라"),
        ]
    );
    assert_eq!(named[2], entry("r2", "표시명", PEKORA, "페코라"));
    assert_eq!(unnamed, before);
    assert_eq!(fixture.store.count().await.expect("count"), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_rooms_skip_paused_rooms_and_other_kinds() {
    let fixture = Fixture::new().await;
    for (room, kinds) in [
        ("b", &[Live][..]),
        ("a", &[Live, Shorts]),
        ("c", &[Community]),
        ("paused", &[Live]),
    ] {
        fixture.subscribe(request(room, PEKORA, kinds)).await;
    }
    fixture.subscribe(request("d", MIKO, &[Live])).await;
    fixture.subscribe(request("plain", UNIT_B, &[Live])).await;
    fixture
        .subscribe(Subscribe {
            host_id: "reimei-mira".to_owned(),
            ..request("hosted", UNIT_B, &[Live])
        })
        .await;
    fixture
        .admin()
        .acquire()
        .await
        .expect("lease")
        .execute(&PAUSE, &[&"paused"])
        .await
        .expect("pause");

    let rooms = fixture.store.live_rooms(PEKORA).await.expect("live rooms");
    let unit = fixture.store.live_rooms(UNIT_B).await.expect("unit rooms");

    assert_eq!(rooms, ["a", "b"]);
    assert_eq!(unit, ["hosted", "plain"]);
}

fn router(subscriptions: Subscriptions) -> Router {
    let metrics = Metrics {
        exposition: Arc::new(|| Box::pin(async { Vec::new() })),
        workers: None,
    };
    Router::runtime(
        Arc::new(Health::new("fixture")),
        metrics,
        RuntimeRoutes {
            api_key: Secret::new(KEY),
            internal: Some(routes(Arc::new(subscriptions))),
            ..RuntimeRoutes::default()
        },
    )
}

async fn call(router: &Router, method: Method, path: &str, body: &str) -> (StatusCode, String) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("x-api-key", KEY)
        .body(Full::new(Bytes::from(body.to_owned())))
        .expect("request");
    let reply = router.respond(request, None).await;
    let text = String::from_utf8(reply.body().to_vec()).expect("utf-8 body");
    (reply.status(), text)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pages_preserve_room_names_key_order_and_grouped_hosts_up_to_the_last_key() {
    let fixture = Fixture::new().await;
    fixture
        .member(990_002, PEKORA, ("other", None, Some("나중 이름")))
        .await;
    fixture
        .member(990_001, PEKORA, ("Pekora", Some("페코라"), Some("페코")))
        .await;
    fixture.member(990_003, MIKO, ("Miko", None, None)).await;
    for room in ["a", "b", "방 1/2"] {
        for channel in [PEKORA, MIKO, UNIT_B] {
            fixture
                .subscribe(Subscribe {
                    room_name: format!("방 {room}"),
                    ..request(room, channel, &[Live])
                })
                .await;
        }
        fixture
            .subscribe(Subscribe {
                host_id: "kiyosumi-lyra".to_owned(),
                ..request(room, UNIT_B, &[Shorts])
            })
            .await;
    }
    let all = fixture.store.entries().await.expect("all");
    assert_eq!(all.len(), 9);
    for entry in &all {
        match entry.channel_id.as_str() {
            PEKORA => assert_eq!(entry.member_name, "페코"),
            MIKO => assert_eq!(entry.member_name, "Miko"),
            _ => assert_eq!(entry.channel_id, UNIT_B),
        }
    }
    let (advance, _) = watch::channel(Targets::default());
    let router = router(Subscriptions::new(fixture.store, advance));
    for limit in [1, 2, 3, 9, 200] {
        assert_pages(&router, limit, &all).await;
    }
}

async fn assert_pages(router: &Router, limit: u16, all: &[Entry]) {
    let mut entries = Vec::new();
    let mut after = None;
    loop {
        let request = EntryPageRequest { limit, after };
        let body = serde_json::to_string(&request).expect("encode page");
        let (status, reply) = call(router, Method::POST, ENTRY_PAGE_PATH, &body).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        let wire: serde_json::Value = serde_json::from_str(&reply).expect("page");
        let page: EntryPage = serde_json::from_value(wire["data"].clone()).expect("data");
        assert!(page.valid_for(&request));
        assert!((1..=usize::from(limit)).contains(&page.entries.len()));
        entries.extend(page.entries);
        assert!(entries.len() <= all.len(), "cursor must advance");
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    assert_eq!(entries, all, "limit {limit}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_rejects_bad_page_bounds_and_incomplete_keys() {
    let fixture = Fixture::new().await;
    let (advance, _) = watch::channel(Targets::default());
    let router = router(Subscriptions::new(fixture.store, advance));
    for body in [
        r#"{"limit":0}"#,
        r#"{"limit":201}"#,
        r#"{"limit":1,"after":{"room_id":"a"}}"#,
        r#"{"limit":1,"after":{"room_id":" ","channel_id":"UC"}}"#,
        r#"{"limit":1,"after":{"room_id":"room\u0000","channel_id":"UC"}}"#,
        r#"{"limit":1,"after":{"room_id":"a","channel_id":"UC\u0000"}}"#,
        r#"{"limit":1,"after_room_id":"a"}"#,
    ] {
        let (status, _) = call(&router, Method::POST, ENTRY_PAGE_PATH, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    let (status, data) = call(&router, Method::POST, ENTRY_PAGE_PATH, r#"{"limit":1}"#).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        data,
        r#"{"success":true,"data":{"entries":[],"next":null}}"#
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn internal_routes_serve_the_subscription_contract() {
    let fixture = Fixture::new().await;
    let (advance, targets) = watch::channel(Targets::default());
    let router = router(Subscriptions::new(fixture.store.clone(), advance));
    let add = r#"{"room_id":"방 1/2","channel_id":"UCtest-pekora","alarm_types":["LIVE"]}"#;

    let replies = [
        call(&router, Method::POST, SUBSCRIBE_PATH, add).await,
        call(&router, Method::POST, SUBSCRIBE_PATH, add).await,
        call(&router, Method::GET, &room_view_path("방 1/2"), "").await,
        call(&router, Method::GET, &live_rooms_path(PEKORA), "").await,
        call(&router, Method::PUT, ADVANCE_PATH, r#"{"minutes":10}"#).await,
    ];

    let ok = |data: &str| {
        (
            StatusCode::OK,
            format!(r#"{{"success":true,"data":{data}}}"#),
        )
    };
    assert_eq!(
        replies,
        [
            ok(r#"{"added":true}"#),
            ok(r#"{"added":false}"#),
            ok(
                r#"[{"channel_id":"UCtest-pekora","member_name":"UCtest-pekora","alarm_types":["LIVE"]}]"#
            ),
            ok(r#"{"room_ids":["방 1/2"]}"#),
            ok(r#"{"target_minutes":[10,3,1]}"#),
        ]
    );
    assert_eq!(targets.borrow().as_slice(), &[10, 3, 1]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn internal_routes_refuse_invalid_requests_and_report_an_unavailable_store() {
    let fixture = Fixture::new().await;
    let (advance, targets) = watch::channel(Targets::default());
    let router = router(Subscriptions::new(fixture.store.clone(), advance));
    let oversized = format!(r#"{{"room_id":"{}","channel_id":"c"}}"#, "r".repeat(5000));
    let send = |method: Method, path: &'static str, body: String| {
        let router = &router;
        async move { call(router, method, path, &body).await }
    };
    let bad = |message: &str| {
        let body =
            format!(r#"{{"success":false,"error":"invalid_request","message":"{message}"}}"#);
        (StatusCode::BAD_REQUEST, body)
    };

    let replies = [
        send(Method::POST, SUBSCRIBE_PATH, BIRTHDAY.to_owned()).await,
        send(Method::POST, SUBSCRIBE_PATH, UNKNOWN_FIELD.to_owned()).await,
        send(Method::POST, SUBSCRIBE_PATH, oversized).await,
        send(Method::PUT, ADVANCE_PATH, r#"{"minutes":0}"#.to_owned()).await,
        send(Method::POST, ADVANCE_PATH, r#"{"minutes":10}"#.to_owned()).await,
    ];
    fixture.store.pool.close();
    let unavailable = send(Method::POST, SUBSCRIBE_PATH, MINIMAL.to_owned()).await;

    assert_eq!(
        replies,
        [
            bad("alarm type BIRTHDAY cannot be subscribed"),
            bad("malformed alarm request body"),
            bad("malformed alarm request body"),
            bad("minutes must be 1 to 1440"),
            (StatusCode::NOT_FOUND, "404 page not found".to_owned()),
        ]
    );
    assert_eq!(
        unavailable,
        (
            StatusCode::SERVICE_UNAVAILABLE,
            STORE_UNAVAILABLE.to_owned()
        )
    );
    assert_eq!(*targets.borrow(), Targets::default());
}

#[test]
fn room_labels_follow_the_shared_go_room_name_rule() {
    let parse = |room: &str, name: &str| {
        RoomLabel::parse(&RoomName {
            room_id: room.to_owned(),
            room_name: name.to_owned(),
        })
    };
    let widest = ("r".repeat(100), "가".repeat(255));
    assert_eq!(
        parse(" room ", " 관리 방 ").map(RoomLabel::into_wire),
        Ok(RoomName {
            room_id: "room".to_owned(),
            room_name: "관리 방".to_owned(),
        })
    );
    assert_eq!(
        parse("room", "  ").map(|label| label.into_wire().room_name),
        Ok(String::new())
    );
    assert!(parse(&widest.0, &format!(" {} ", widest.1)).is_ok());
    assert_eq!(
        parse("room", &format!("{}가", widest.1)),
        Err(Invalid::RoomName)
    );
    assert_eq!(
        parse(&format!("{}r", widest.0), "관리 방"),
        Err(Invalid::RoomId)
    );
    assert_eq!(parse("  ", "관리 방"), Err(Invalid::RoomId));
}
