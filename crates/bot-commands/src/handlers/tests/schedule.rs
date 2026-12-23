use std::collections::HashMap;
use std::future::{self, Future};
use std::sync::{Arc, Mutex};

use hololive_db::postgres::Error as PgError;
use hololive_holodex::StreamsError;
use hololive_shared::rfc3339::Timestamp;
use hololive_store::member::Member;
use time::Duration;
use tokio::sync::Notify;

use super::{ErrorLog, FakeReply, error_event, reported_key, test_formatter, test_now};
use crate::collabmembers;
use crate::command::{self, Schedule};
use crate::handlers::fixture::FakeLookup;
use crate::handlers::schedule::clamp_schedule_days;
use crate::handlers::{CollabMembersReader, DispatchContext, ScheduleHandler, StreamProvider};
use crate::matcher::Group;
use crate::messaging::ErrorKey;

type SeenChannels = Arc<Mutex<Vec<(String, u32)>>>;
type ChannelStreamMap = HashMap<String, Result<Vec<hololive_holodex::Stream>, bool>>;

#[derive(Clone, Default)]
struct FakeScheduleStreams {
    by_channel: ChannelStreamMap,
    seen: SeenChannels,
    first_response: Option<Arc<Notify>>,
}

impl StreamProvider for FakeScheduleStreams {
    fn upcoming_streams(
        &self,
        _hours: u32,
    ) -> impl Future<Output = Result<Vec<hololive_holodex::Stream>, StreamsError>> + Send {
        future::ready(Ok(Vec::new()))
    }

    async fn channel_schedule(
        &self,
        channel_id: &str,
        hours: u32,
        _include_live: bool,
    ) -> Result<Vec<hololive_holodex::Stream>, hololive_holodex::Error> {
        self.seen
            .lock()
            .expect("seen")
            .push((channel_id.to_owned(), hours));
        if let (Some(gate), "UC1") = (&self.first_response, channel_id) {
            gate.notified().await;
        }
        match self.by_channel.get(channel_id) {
            Some(Ok(items)) => Ok(items.clone()),
            Some(Err(_)) => Err(hololive_holodex::Error::CircuitOpen),
            None => Ok(Vec::new()),
        }
    }
}

#[derive(Clone, Default)]
struct FakeCollabs {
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
            Ok(HashMap::new())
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

fn scheduled(id: &str, channel_id: &str) -> hololive_holodex::Stream {
    hololive_holodex::Stream {
        id: id.to_owned(),
        title: format!("Stream {id}"),
        channel_id: channel_id.to_owned(),
        channel_name: "Channel".to_owned(),
        status: "upcoming".to_owned(),
        start_scheduled: Timestamp::new(test_now() + Duration::hours(3)),
        start_actual: None,
        duration: None,
        thumbnail: String::new(),
        link: String::new(),
        topic_id: None,
        viewer_count: None,
        channel: None,
    }
}

fn group_lookup() -> FakeLookup {
    let pekora = member(1, "UC1", "Pekora", "페코라");
    let marine = member(2, "UC2", "Marine", "마린");
    FakeLookup::new(vec![pekora.clone(), marine.clone()]).with_group(
        "3기생",
        Group {
            name: "3기생".to_owned(),
            members: vec![pekora, marine],
        },
    )
}

#[tokio::test]
async fn schedule_suppresses_member_placeholder_and_clamps_days() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    let mut command_ctx = super::cmd("room-sch-1");
    command_ctx.message = "!일정 멤버".to_owned();
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let handler = ScheduleHandler::new(
        FakeScheduleStreams::default(),
        FakeCollabs::default(),
        FakeLookup::new(vec![]),
    );
    let suppressed = Schedule {
        raw_command: "멤버".to_owned(),
        ..Schedule::default()
    };
    handler
        .execute(&ctx, &suppressed)
        .await
        .expect("suppressed");
    assert_eq!(reply.messages().len(), 0);

    let plain_cmd = command::Context {
        message: "member".to_owned(),
        ..command_ctx.clone()
    };
    let plain_ctx = DispatchContext {
        cmd: &plain_cmd,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    handler
        .execute(&plain_ctx, &Schedule::default())
        .await
        .expect("suppressed msg");
    assert_eq!(reply.messages().len(), 0);

    handler
        .execute(&ctx, &Schedule::default())
        .await
        .expect("need member");
    assert_eq!(
        reply.messages(),
        vec![formatter.resolve_error(ErrorKey::ScheduleNeedMemberName)]
    );
    assert_eq!(clamp_schedule_days(-3), 7);
    assert_eq!(clamp_schedule_days(14), 14);
    assert_eq!(clamp_schedule_days(60), 30);
}

#[tokio::test]
async fn schedule_handles_single_group_idle_and_errors() {
    let (_db, formatter) = test_formatter().await;
    let mut streams = FakeScheduleStreams::default();
    streams
        .by_channel
        .insert("UC1".to_owned(), Ok(vec![scheduled("s1", "UC1")]));
    streams.by_channel.insert("UC2".to_owned(), Ok(vec![]));
    let reply = FakeReply::plain();
    let command_ctx = super::cmd("room-sch-2");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };

    ScheduleHandler::new(streams.clone(), FakeCollabs::default(), group_lookup())
        .execute(
            &ctx,
            &Schedule {
                member: "3기생".to_owned(),
                days: 3,
                raw_command: String::new(),
            },
        )
        .await
        .expect("group schedule");
    assert!(reply.messages()[0].contains("페코라"));
    assert!(reply.messages()[0].contains("마린"));
    assert_eq!(streams.seen.lock().expect("seen")[0].1, 72);

    streams.by_channel.insert("UC2".to_owned(), Err(true));
    let handler = ScheduleHandler::new(streams, FakeCollabs::default(), group_lookup());
    for member in ["3기생", "마린"] {
        let command = Schedule {
            member: member.to_owned(),
            days: 1,
            raw_command: String::new(),
        };
        let failed = handler.execute(&ctx, &command).await;
        assert_eq!(reported_key(failed), ErrorKey::ScheduleQueryFailed);
    }
    let expected = formatter.resolve_error(ErrorKey::ScheduleQueryFailed);
    assert_eq!(reply.messages()[1..], [expected, expected]);
}

#[tokio::test]
async fn schedule_collab_failures_reply_and_log_the_cause() {
    let (_db, formatter) = test_formatter().await;
    let streams = FakeScheduleStreams {
        by_channel: HashMap::from([("UC1".to_owned(), Ok(vec![scheduled("s1", "UC1")]))]),
        ..FakeScheduleStreams::default()
    };
    let handler = ScheduleHandler::new(streams, FakeCollabs { fail: true }, group_lookup());
    let reply = FakeReply::plain();
    let command_ctx = super::cmd("room-sch-collab");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let log = ErrorLog::default();
    let _logging = tracing::subscriber::set_default(log.clone());
    for member in ["페코라", "3기생"] {
        let command = Schedule {
            member: member.to_owned(),
            days: 3,
            raw_command: String::new(),
        };
        let failed = handler.execute(&ctx, &command).await;
        assert_eq!(reported_key(failed), ErrorKey::ScheduleQueryFailed);
    }

    let expected = formatter.resolve_error(ErrorKey::ScheduleQueryFailed);
    assert_eq!(reply.messages(), [expected, expected]);
    let cause = "query official collab members: postgres: pool is closed";
    assert_eq!(
        log.events(),
        [
            error_event("schedule collab lookup failed", cause),
            error_event("group schedule collab lookup failed", cause),
        ]
    );
}

fn group_with_tail() -> FakeLookup {
    let members = vec![
        member(1, "UC1", "First", "첫째"),
        member(2, "UC2", "Second", "둘째"),
        member(3, "UC3", "Last", "셋째"),
    ];
    FakeLookup::new(members.clone()).with_group(
        "팀",
        Group {
            name: "팀".to_owned(),
            members,
        },
    )
}

fn team_schedule() -> Schedule {
    Schedule {
        member: "팀".to_owned(),
        days: 2,
        raw_command: String::new(),
    }
}

#[tokio::test]
async fn group_waits_for_both_members_and_preserves_order_before_querying_the_odd_tail() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    let cmd = super::cmd("room-slow");
    let ctx = DispatchContext {
        cmd: &cmd,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let gate = Arc::new(Notify::new());
    let streams = FakeScheduleStreams {
        first_response: Some(Arc::clone(&gate)),
        by_channel: HashMap::from([
            ("UC1".to_owned(), Ok(vec![scheduled("one", "UC1")])),
            ("UC2".to_owned(), Ok(vec![scheduled("two", "UC2")])),
        ]),
        ..FakeScheduleStreams::default()
    };
    let seen = Arc::clone(&streams.seen);
    let handler = ScheduleHandler::new(streams, FakeCollabs::default(), group_with_tail());
    let command = team_schedule();
    let task = handler.execute(&ctx, &command);
    tokio::pin!(task);
    tokio::select! {
        biased;
        _ = &mut task => panic!("replied without the first member"),
        () = tokio::task::yield_now() => {}
    }
    assert_eq!(seen.lock().expect("seen").len(), 2);
    assert_eq!(reply.messages(), Vec::<String>::new());
    gate.notify_one();
    task.await.expect("ordered schedule");
    assert_eq!(
        *seen.lock().expect("seen"),
        [
            ("UC1".to_owned(), 48),
            ("UC2".to_owned(), 48),
            ("UC3".to_owned(), 48)
        ]
    );
    let messages = reply.messages();
    assert_eq!(messages.len(), 1);
    let text = &messages[0];
    assert!(text.find("첫째").expect("first") < text.find("둘째").expect("second"));
    assert!(text.contains("예정 없음: 셋째"));
}

#[tokio::test]
async fn group_failure_cancels_its_peer_and_never_queries_another_pair() {
    let (_db, formatter) = test_formatter().await;
    for (failed, calls) in [("UC1", 1), ("UC2", 2)] {
        let reply = FakeReply::plain();
        let cmd = super::cmd("room-failure");
        let ctx = DispatchContext {
            cmd: &cmd,
            reply: &reply,
            formatter: &formatter,
            now: test_now(),
        };
        let streams = FakeScheduleStreams {
            first_response: (failed == "UC2").then(|| Arc::new(Notify::new())),
            by_channel: HashMap::from([(failed.to_owned(), Err(true))]),
            ..FakeScheduleStreams::default()
        };
        let seen = Arc::clone(&streams.seen);
        let handler = ScheduleHandler::new(streams, FakeCollabs::default(), group_with_tail());
        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            handler.execute(&ctx, &team_schedule()),
        )
        .await
        .expect("pending peer cancelled");
        assert_eq!(reported_key(outcome), ErrorKey::ScheduleQueryFailed);
        assert_eq!(seen.lock().expect("seen").len(), calls);
        assert_eq!(
            reply.messages(),
            [formatter.resolve_error(ErrorKey::ScheduleQueryFailed)]
        );
    }
}

fn large_group_fixture() -> (FakeScheduleStreams, FakeLookup) {
    let mut members = Vec::new();
    let mut streams = FakeScheduleStreams::default();
    let suffix = "가".repeat(60);
    for i in 0..40 {
        let cid = format!("UC-big-{i}");
        let m = member(
            100 + i,
            &cid,
            &format!("Member{i}"),
            &format!("멤버{i}-{suffix}"),
        );
        let list: Vec<hololive_holodex::Stream> = (0..5)
            .map(|j| hololive_holodex::Stream {
                title: format!("Broadcast-{i}-{j}-{suffix}"),
                ..scheduled(&format!("s-{i}-{j}"), &cid)
            })
            .collect();
        streams.by_channel.insert(cid, Ok(list));
        members.push(m);
    }
    let lookup = FakeLookup::new(members.clone()).with_group(
        "대규모",
        Group {
            name: "대규모".to_owned(),
            members,
        },
    );
    (streams, lookup)
}

#[tokio::test]
async fn schedule_covers_single_member_empty_group_and_multichunk_group() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    let command_ctx = super::cmd("room-sch-3");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let (streams, big_lookup) = large_group_fixture();
    let cmd_big = Schedule {
        member: "대규모".to_owned(),
        days: 7,
        raw_command: String::new(),
    };
    ScheduleHandler::new(streams, FakeCollabs::default(), big_lookup)
        .execute(&ctx, &cmd_big)
        .await
        .expect("chunked group");
    let chunk_count = reply.messages().len();
    assert!(chunk_count >= 2, "chunks={chunk_count}");

    let mut single = FakeScheduleStreams::default();
    single
        .by_channel
        .insert("UC1".to_owned(), Ok(vec![scheduled("s1", "UC1")]));
    let cmd_one = Schedule {
        member: "페코라".to_owned(),
        days: 7,
        raw_command: String::new(),
    };
    ScheduleHandler::new(single, FakeCollabs::default(), group_lookup())
        .execute(&ctx, &cmd_one)
        .await
        .expect("single member");
    assert!(reply.messages()[chunk_count].contains("페코라"));
}

#[tokio::test]
async fn member_schedule_is_a_list_with_times_as_titles_for_list_sinks() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::with_lists(15);
    let command_ctx = super::cmd("room-sch-list");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let mut streams = FakeScheduleStreams::default();
    let mut titled = scheduled("s1", "UC1");
    titled.title = "【歌枠】Stream s1".to_owned();
    streams
        .by_channel
        .insert("UC1".to_owned(), Ok(vec![titled, scheduled("s2", "UC1")]));
    let cmd_one = Schedule {
        member: "페코라".to_owned(),
        days: 7,
        raw_command: String::new(),
    };
    ScheduleHandler::new(streams, FakeCollabs::default(), group_lookup())
        .execute(&ctx, &cmd_one)
        .await
        .expect("single member");

    assert_eq!(reply.messages(), Vec::<String>::new());
    let lists = reply.lists();
    let [list] = lists.as_slice() else {
        panic!("expected one list, got {lists:?}");
    };
    assert_eq!(list.title, "페코라 일정 2개");
    assert_eq!(list.more_path, None);
    let first = &list.entries[0];
    assert_ne!(first.title, "");
    assert_eq!(first.description, "Stream s1");
    assert_eq!(first.image_url, "https://i.ytimg.com/vi/s1/mqdefault.jpg");
}

#[tokio::test]
async fn member_schedule_shows_five_and_links_the_full_schedule() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::with_lists(15);
    let command_ctx = super::cmd("room-sch-more");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let mut streams = FakeScheduleStreams::default();
    streams.by_channel.insert(
        "UC1".to_owned(),
        Ok((0..7)
            .map(|index| scheduled(&format!("s{index}"), "UC1"))
            .collect()),
    );
    let command = Schedule {
        member: "페코라".to_owned(),
        days: 3,
        raw_command: String::new(),
    };
    ScheduleHandler::new(streams, FakeCollabs::default(), group_lookup())
        .execute(&ctx, &command)
        .await
        .expect("schedule");

    let lists = reply.lists();
    let [list] = lists.as_slice() else {
        panic!("expected one list, got {lists:?}");
    };
    assert_eq!(list.title, "페코라 일정 7개");
    assert_eq!(list.entries.len(), 5);
    assert_eq!(list.more_path.as_deref(), Some("/schedule?ch=UC1&days=3"));
}
