use std::collections::HashMap;
use std::future::{self, Future};
use std::sync::{Arc, Mutex};

use hololive_db::postgres::Error as PgError;
use hololive_store::member::Member;

use super::{ErrorLog, FakeReply, cmd, error_event, reported_key, test_formatter, test_now};
use crate::collabmembers;
use crate::handlers::fixture::FakeLookup;
use crate::handlers::{CollabMembersReader, DispatchContext, LiveHandler, LiveQueryReader};
use crate::livequery::{
    self, Channel, Diagnostics, Item, Reason, Request, Scope, Snapshot, Status,
};
use crate::matcher::Group;
use crate::messaging::ErrorKey;

#[derive(Clone, Default)]
struct FakeLiveState {
    seen: Vec<Request>,
    snapshot: Option<Snapshot>,
    fail: bool,
}

#[derive(Clone, Default)]
struct FakeLiveReader {
    state: Arc<Mutex<FakeLiveState>>,
}

impl FakeLiveReader {
    fn ok(snapshot: Snapshot) -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeLiveState {
                seen: Vec::new(),
                snapshot: Some(snapshot),
                fail: false,
            })),
        }
    }

    fn failing() -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeLiveState {
                seen: Vec::new(),
                snapshot: None,
                fail: true,
            })),
        }
    }
}

impl LiveQueryReader for FakeLiveReader {
    fn query(
        &self,
        request: &Request,
    ) -> impl Future<Output = Result<Snapshot, livequery::Error>> + Send {
        let mut guard = self.state.lock().expect("live");
        guard.seen.push(request.clone());
        let outcome = if guard.fail {
            Err(livequery::Error::Query(PgError::PoolClosed))
        } else {
            Ok(guard.snapshot.clone().expect("snapshot"))
        };
        future::ready(outcome)
    }
}

#[derive(Clone, Default)]
struct FakeCollabs {
    names: HashMap<String, Vec<String>>,
    fail: bool,
}

impl CollabMembersReader for FakeCollabs {
    fn display_names(
        &self,
        _videos: &[collabmembers::Video],
    ) -> impl Future<Output = Result<HashMap<String, Vec<String>>, collabmembers::Error>> + Send
    {
        let out = if self.fail {
            Err(collabmembers::Error::Query(PgError::PoolClosed))
        } else {
            Ok(self.names.clone())
        };
        future::ready(out)
    }
}

fn member(id: i32, channel_id: &str, name: &str, short_ko: &str) -> Member {
    Member {
        id,
        channel_id: channel_id.to_owned(),
        name: name.to_owned(),
        short_korean_name: short_ko.to_owned(),
        ..Member::default()
    }
}

fn live_snapshot(status: Status, items: Vec<Item>) -> Snapshot {
    Snapshot {
        items,
        as_of: test_now(),
        status,
        channels: vec![Channel {
            channel_id: "UC1".to_owned(),
            reason: Reason::Stale,
            covered_at: None,
            diagnostics: Diagnostics::default(),
        }],
        truncated: false,
    }
}

#[tokio::test]
async fn live_sends_text_with_collabs_for_all_group_and_member() {
    let (_db, formatter) = test_formatter().await;
    let item = Item {
        video_id: "vid12345678".to_owned(),
        channel_id: "UC1".to_owned(),
        channel_name: "페코라".to_owned(),
        org: "Hololive".to_owned(),
        title: "방송 테스트".to_owned(),
        started_at: Some(test_now()),
        observed_at: test_now(),
    };
    let live = FakeLiveReader::ok(live_snapshot(Status::Complete, vec![item]));
    let mut collabs = FakeCollabs::default();
    collabs
        .names
        .insert("vid12345678".to_owned(), vec!["마린".to_owned()]);
    let pekora = member(1, "UC1", "Usada Pekora", "페코라");
    let lookup = FakeLookup::new(vec![pekora.clone()]).with_group(
        "3기생",
        Group {
            name: "3기생".to_owned(),
            members: vec![pekora],
        },
    );
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-live-1");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let handler = LiveHandler::new(live.clone(), collabs, lookup);
    handler.execute(&ctx, "").await.expect("all live");
    handler.execute(&ctx, "3기생").await.expect("group live");
    handler.execute(&ctx, "페코라").await.expect("member live");

    assert_eq!(reply.images().len(), 0);
    assert_eq!(reply.messages().len(), 3);
    assert!(reply.messages()[0].contains("마린"));
    let seen = &live.state.lock().expect("seen").seen;
    assert_eq!(seen[0].scope, Scope::All);
    let scope = |member_name: &str| Scope::Member {
        channel_ids: vec!["UC1".to_owned()],
        member_name: member_name.to_owned(),
    };
    assert_eq!(seen[1].scope, scope(""));
    assert_eq!(seen[2].scope, scope("페코라"));
}

fn live_item(index: usize) -> Item {
    Item {
        video_id: format!("vid{index:08}"),
        channel_id: format!("UC{index}"),
        channel_name: format!("멤버{index}"),
        org: "Hololive".to_owned(),
        title: format!("【歌枠】방송 {index}【#테스트】"),
        started_at: Some(test_now() - time::Duration::minutes(90)),
        observed_at: test_now(),
    }
}

#[tokio::test]
async fn live_lists_the_first_streams_up_to_the_sink_capacity() {
    let (_db, formatter) = test_formatter().await;
    let mut collabs = FakeCollabs::default();
    collabs
        .names
        .insert("vid00000000".to_owned(), vec!["마린".to_owned()]);
    let reply = FakeReply::with_lists(2);
    let command_ctx = cmd("room-live-list");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    for count in [2, 3] {
        let items = (0..count).map(live_item).collect();
        LiveHandler::new(
            FakeLiveReader::ok(live_snapshot(Status::Complete, items)),
            collabs.clone(),
            FakeLookup::new(vec![]),
        )
        .execute(&ctx, "")
        .await
        .expect("live");
    }

    let lists = reply.lists();
    assert_eq!(lists.len(), 2);
    assert_eq!(lists[1].title, "방송 중 3명");
    assert_eq!(lists[1].entries.len(), 2);
    assert_eq!(lists[1].more_path.as_deref(), Some("/live"));
    assert_eq!(lists[0].more_path, None);
    let list = &lists[0];
    assert_eq!(list.title, "방송 중 2명");
    assert_eq!(list.entries.len(), 2);
    let first = &list.entries[0];
    assert_eq!(first.title, "멤버0");
    assert_eq!(first.description, "1시간 30분째 · 콜라보 마린 · 방송 0");
    assert_eq!(list.entries[1].description, "1시간 30분째 · 방송 1");
    assert_eq!(first.link, "https://youtube.com/watch?v=vid00000000");
    assert_eq!(
        first.image_url,
        "https://i.ytimg.com/vi/vid00000000/mqdefault.jpg"
    );
    assert_eq!(reply.messages(), Vec::<String>::new());
}

#[tokio::test]
async fn live_reports_query_failure_and_partial_unavailable() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-live-2");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let log = ErrorLog::default();
    let _logging = tracing::subscriber::set_default(log.clone());
    let failed = LiveHandler::new(
        FakeLiveReader::failing(),
        FakeCollabs::default(),
        FakeLookup::new(vec![]),
    )
    .execute(&ctx, "")
    .await;
    LiveHandler::new(
        FakeLiveReader::ok(live_snapshot(Status::Partial, vec![])),
        FakeCollabs::default(),
        FakeLookup::new(vec![]),
    )
    .execute(&ctx, "")
    .await
    .expect("partial empty");

    assert_eq!(reported_key(failed), ErrorKey::LiveStreamQueryFailed);
    assert_eq!(
        log.events(),
        [error_event(
            "live stream query failed",
            "read live query snapshot: postgres: pool is closed",
        )]
    );
    assert_eq!(
        reply.messages()[0],
        formatter.resolve_error(ErrorKey::LiveStreamQueryFailed)
    );
    assert_eq!(reply.messages()[1], "현재 방송 상태를 확인할 수 없습니다.");
}

#[tokio::test]
async fn live_collab_failure_logs_the_cause() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-live-collab");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let log = ErrorLog::default();
    let _logging = tracing::subscriber::set_default(log.clone());
    let failed = LiveHandler::new(
        FakeLiveReader::ok(live_snapshot(Status::Complete, vec![])),
        FakeCollabs {
            fail: true,
            ..FakeCollabs::default()
        },
        FakeLookup::new(vec![]),
    )
    .execute(&ctx, "")
    .await;

    assert_eq!(reported_key(failed), ErrorKey::LiveStreamQueryFailed);
    assert_eq!(
        reply.messages(),
        [formatter.resolve_error(ErrorKey::LiveStreamQueryFailed)]
    );
    assert_eq!(
        log.events(),
        [error_event(
            "live collab lookup failed",
            "query official collab members: postgres: pool is closed",
        )]
    );
}

#[tokio::test]
async fn live_blocks_graduated_and_reports_ambiguous_member() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-live-3");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let mut grad = member(1, "UCg", "Kiryu Coco", "코코");
    grad.is_graduated = true;
    let m1 = member(2, "UC1", "Hoshimachi Suisei", "스이세이");
    let m2 = member(3, "UC2", "Inugami Korone", "코로네");
    let lookup = FakeLookup::new(vec![grad, m1, m2]);
    let handler = LiveHandler::new(
        FakeLiveReader::ok(live_snapshot(Status::Complete, vec![])),
        FakeCollabs::default(),
        lookup,
    );
    handler.execute(&ctx, "코코").await.expect("graduated");
    handler.execute(&ctx, "코").await.expect("ambiguous");

    assert_eq!(
        reply.messages()[0],
        formatter.resolve_error(ErrorKey::GraduatedMemberBlocked)
    );
    assert!(reply.messages()[1].contains("코코"));
}

#[tokio::test]
async fn live_shows_one_card_of_five_and_links_the_rest() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::with_lists(15);
    let command_ctx = cmd("room-live-more");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    LiveHandler::new(
        FakeLiveReader::ok(live_snapshot(
            Status::Complete,
            (0..7).map(live_item).collect(),
        )),
        FakeCollabs::default(),
        FakeLookup::new(vec![]),
    )
    .execute(&ctx, "")
    .await
    .expect("live");

    let lists = reply.lists();
    let [list] = lists.as_slice() else {
        panic!("expected one list, got {lists:?}");
    };
    assert_eq!(list.title, "방송 중 7명");
    assert_eq!(list.entries.len(), 5);
    assert_eq!(list.more_path.as_deref(), Some("/live"));
}

#[tokio::test]
async fn live_hides_streams_running_for_more_than_three_days() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::with_lists(15);
    let command_ctx = cmd("room-live-station");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let mut station = live_item(1);
    station.started_at = Some(test_now() - time::Duration::days(19));
    LiveHandler::new(
        FakeLiveReader::ok(live_snapshot(Status::Complete, vec![live_item(0), station])),
        FakeCollabs::default(),
        FakeLookup::new(vec![]),
    )
    .execute(&ctx, "")
    .await
    .expect("live");

    let lists = reply.lists();
    assert_eq!(lists.len(), 1);
    assert_eq!(lists[0].title, "방송 중 1명");
    assert_eq!(lists[0].entries[0].title, "멤버0");
}
