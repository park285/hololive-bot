use std::future::{self, Future};
use std::sync::{Arc, Mutex};

use hololive_db::postgres::Error as PgError;
use hololive_store::member::Member;
use time::Duration;

use super::{FakeReply, cmd, reported_key, test_formatter, test_now};
use crate::command::BroadcastTime;
use crate::handlers::fixture::FakeLookup;
use crate::handlers::{
    BroadcastHistoryQuery, BroadcastHistoryResult, BroadcastHistoryStore,
    BroadcastHistoryStoreError, BroadcastTimeHandler, DispatchContext, EndedBroadcast,
};
use crate::matcher::Group;
use crate::messaging::ErrorKey;

#[derive(Clone, Default)]
struct FakeTimeState {
    queries: Vec<BroadcastHistoryQuery>,
    entries: Vec<EndedBroadcast>,
    truncated: bool,
    fail: bool,
}

#[derive(Clone, Default)]
struct FakeTimeStore {
    state: Arc<Mutex<FakeTimeState>>,
}

impl BroadcastHistoryStore for FakeTimeStore {
    fn list_ended_broadcasts(
        &self,
        query: &BroadcastHistoryQuery,
    ) -> impl Future<Output = Result<BroadcastHistoryResult, BroadcastHistoryStoreError>> + Send
    {
        let mut guard = self.state.lock().expect("time");
        guard.queries.push(query.clone());
        let out = if guard.fail {
            Err(BroadcastHistoryStoreError::Query(PgError::DeadlineExceeded))
        } else {
            Ok(BroadcastHistoryResult {
                entries: guard.entries.clone(),
                truncated: guard.truncated,
            })
        };
        future::ready(out)
    }

    fn get_ended_broadcast(
        &self,
        _video_id: &str,
    ) -> impl Future<Output = Result<Option<EndedBroadcast>, BroadcastHistoryStoreError>> + Send
    {
        future::ready(Ok(None))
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

fn broadcast(video_id: &str, mins: i64) -> EndedBroadcast {
    let now = test_now();
    EndedBroadcast {
        video_id: video_id.to_owned(),
        channel_id: "UC1".to_owned(),
        member_name: "페코라".to_owned(),
        title: "방송".to_owned(),
        topic_id: String::new(),
        thumbnail_url: String::new(),
        broadcast_type: crate::broadcasttype::Type::Talk,
        scheduled_start_time: None,
        started_at: Some(now - Duration::minutes(mins + 30)),
        ended_at: Some(now - Duration::minutes(30)),
        last_seen_at: now - Duration::minutes(30),
        lifecycle_origin: "observed".to_owned(),
        last_live_positive_at: Some(now - Duration::minutes(30)),
        times_source: "observed".to_owned(),
        finalization_outcome: None,
        finalization_reason: None,
    }
}

fn group_lookup() -> FakeLookup {
    let member = pekora();
    FakeLookup::new(vec![member.clone()]).with_group(
        "3기생",
        Group {
            name: "3기생".to_owned(),
            members: vec![member],
        },
    )
}

#[tokio::test]
async fn broadcast_time_handles_usage_group_partial_and_errors() {
    let (_db, formatter) = test_formatter().await;
    let store = FakeTimeStore::default();
    store.state.lock().expect("state").entries = (0..50)
        .map(|i| broadcast(&format!("vid{i:08}"), 60))
        .collect();
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-bt-1");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let handler = BroadcastTimeHandler::new(store.clone(), group_lookup());
    handler
        .execute(&ctx, &BroadcastTime::default())
        .await
        .expect("usage");
    handler
        .execute(
            &ctx,
            &BroadcastTime {
                member: "3기생".to_owned(),
                days: 30,
            },
        )
        .await
        .expect("group partial");
    store.state.lock().expect("state").fail = true;
    let failed = handler
        .execute(
            &ctx,
            &BroadcastTime {
                member: "페코라".to_owned(),
                days: 0,
            },
        )
        .await;

    assert_eq!(reported_key(failed), ErrorKey::BroadcastTimeQueryFailed);
    assert_eq!(reply.messages()[0], formatter.broadcast_time_usage());
    assert!(reply.messages()[1].contains("조회 한도에 도달해 최근 방송 일부만 합산했습니다."));
    assert_eq!(store.state.lock().expect("state").queries[0].limit, 50);
    assert_eq!(
        reply.messages()[2],
        formatter.resolve_error(ErrorKey::BroadcastTimeQueryFailed)
    );
}
