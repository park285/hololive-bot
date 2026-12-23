use std::collections::HashMap;
use std::future::{self, Future};

use hololive_db::postgres::Error as PgError;
use hololive_holodex::{Operation, StreamsError, official};
use hololive_shared::rfc3339::Timestamp;
use hololive_store::member::Member;
use time::Duration;

use super::{ErrorLog, FakeReply, cmd, error_event, reported_key, test_formatter, test_now};
use crate::collabmembers;
use crate::command::Upcoming;
use crate::handlers::fixture::FakeLookup;
use crate::handlers::upcoming::normalize_display_limit;
use crate::handlers::{CollabMembersReader, DispatchContext, StreamProvider, UpcomingHandler};
use crate::matcher::Group;
use crate::messaging::ErrorKey;

#[derive(Clone)]
struct FakeStreams {
    upcoming: Result<Vec<hololive_holodex::Stream>, bool>,
}

impl StreamProvider for FakeStreams {
    fn upcoming_streams(
        &self,
        _hours: u32,
    ) -> impl Future<Output = Result<Vec<hololive_holodex::Stream>, StreamsError>> + Send {
        let out = match &self.upcoming {
            Ok(items) => Ok(items.clone()),
            Err(_) => Err(StreamsError::Failed {
                operation: Operation::UpcomingStreams,
                failures: Vec::new(),
                fallback: Some(official::Error::Timeout),
            }),
        };
        future::ready(out)
    }

    fn channel_schedule(
        &self,
        _channel_id: &str,
        _hours: u32,
        _include_live: bool,
    ) -> impl Future<Output = Result<Vec<hololive_holodex::Stream>, hololive_holodex::Error>> + Send
    {
        future::ready(Ok(Vec::new()))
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

fn stream(
    id: &str,
    channel_id: &str,
    channel_name: &str,
    offset_hours: i64,
) -> hololive_holodex::Stream {
    hololive_holodex::Stream {
        id: id.to_owned(),
        title: format!("Title {id}"),
        channel_id: channel_id.to_owned(),
        channel_name: channel_name.to_owned(),
        status: "upcoming".to_owned(),
        start_scheduled: Timestamp::new(test_now() + Duration::hours(offset_hours)),
        start_actual: None,
        duration: None,
        thumbnail: String::new(),
        link: String::new(),
        topic_id: None,
        viewer_count: None,
        channel: Some(hololive_holodex::Channel {
            id: channel_id.to_owned(),
            name: channel_name.to_owned(),
            org: Some("Hololive".to_owned()),
            ..hololive_holodex::Channel::default()
        }),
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

#[tokio::test]
async fn upcoming_replaces_member_names_keeps_unregistered_and_applies_limit() {
    let (_db, formatter) = test_formatter().await;
    let provider = FakeStreams {
        upcoming: Ok(vec![
            stream("v1", "UC1", "Usada Pekora", 2),
            stream("v2", "UC2", "Unknown Talent", 3),
        ]),
    };
    let mut collabs = FakeCollabs::default();
    collabs
        .names
        .insert("v1".to_owned(), vec!["마린".to_owned()]);
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-up-1");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let handler = UpcomingHandler::new(provider, collabs, FakeLookup::new(vec![pekora()]));
    handler
        .execute(
            &ctx,
            &Upcoming {
                member: String::new(),
                limit: 1,
                all: false,
            },
        )
        .await
        .expect("limit 1");
    handler
        .execute(&ctx, &Upcoming::default())
        .await
        .expect("all");

    let messages = reply.messages();
    assert!(messages[0].contains("페코라"));
    assert!(messages[0].contains("마린"));
    assert!(!messages[0].contains("Unknown Talent"));
    assert!(messages[1].contains("Unknown Talent"));
}

#[tokio::test]
async fn upcoming_reports_a_member_without_upcoming_streams() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-up-2");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let member_param = Upcoming {
        member: "페코라".to_owned(),
        ..Upcoming::default()
    };
    UpcomingHandler::new(
        FakeStreams {
            upcoming: Ok(vec![]),
        },
        FakeCollabs::default(),
        FakeLookup::new(vec![pekora()]),
    )
    .execute(&ctx, &member_param)
    .await
    .expect("no upcoming");

    assert!(reply.messages()[0].contains("페코라"));
}

#[tokio::test]
async fn upcoming_dependency_failures_reply_once_and_log_the_cause() {
    let (_db, formatter) = test_formatter().await;
    let streams = FakeStreams {
        upcoming: Ok(vec![stream("v1", "UC1", "Raw", 2)]),
    };
    let broken = FakeStreams {
        upcoming: Err(true),
    };
    let failing_collabs = FakeCollabs {
        fail: true,
        ..FakeCollabs::default()
    };
    let lookup = || FakeLookup::new(vec![pekora()]);
    let unnamed = lookup().with_display_names_error();
    let command_ctx = cmd("room-up-fail");
    for (handler, message, cause) in [
        (
            UpcomingHandler::new(broken, FakeCollabs::default(), lookup()),
            "upcoming stream query failed",
            "holodex upcoming_streams primary failed; official schedule fallback failed: request official schedule API: deadline exceeded",
        ),
        (
            UpcomingHandler::new(streams.clone(), FakeCollabs::default(), unnamed),
            "upcoming member display names failed",
            "load members: postgres: pool is closed",
        ),
        (
            UpcomingHandler::new(streams, failing_collabs, lookup()),
            "upcoming collab lookup failed",
            "query official collab members: postgres: pool is closed",
        ),
    ] {
        let reply = FakeReply::plain();
        let ctx = DispatchContext {
            cmd: &command_ctx,
            reply: &reply,
            formatter: &formatter,
            now: test_now(),
        };
        let log = ErrorLog::default();
        let _logging = tracing::subscriber::set_default(log.clone());
        let failed = handler.execute(&ctx, &Upcoming::default()).await;
        assert_eq!(reported_key(failed), ErrorKey::UpcomingStreamQueryFailed);
        assert_eq!(
            reply.messages(),
            [formatter.resolve_error(ErrorKey::UpcomingStreamQueryFailed)]
        );
        assert_eq!(log.events(), [error_event(message, cause)]);
    }
}

#[test]
fn upcoming_normalizes_display_limit() {
    assert_eq!(normalize_display_limit(-1, false), 0);
    assert_eq!(normalize_display_limit(5, true), 0);
    assert_eq!(normalize_display_limit(200, false), 100);
    assert_eq!(normalize_display_limit(12, false), 12);
}

#[tokio::test]
async fn upcoming_handles_group_member_streams() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-up-3");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let p = pekora();
    let lookup = FakeLookup::new(vec![p.clone()]).with_group(
        "3기생",
        Group {
            name: "3기생".to_owned(),
            members: vec![p],
        },
    );
    let provider = FakeStreams {
        upcoming: Ok(vec![stream("v1", "UC1", "Raw", 2)]),
    };
    UpcomingHandler::new(provider, FakeCollabs::default(), lookup)
        .execute(
            &ctx,
            &Upcoming {
                member: "3기생".to_owned(),
                ..Upcoming::default()
            },
        )
        .await
        .expect("group upcoming");

    assert!(reply.messages()[0].contains("페코라"));
}

#[tokio::test]
async fn upcoming_lists_the_earliest_streams_up_to_the_sink_capacity() {
    let (_db, formatter) = test_formatter().await;
    let provider = FakeStreams {
        upcoming: Ok(vec![
            stream("v1", "UC1", "Usada Pekora", 2),
            stream("v2", "UC2", "Unknown Talent", 3),
        ]),
    };
    let mut collabs = FakeCollabs::default();
    collabs
        .names
        .insert("v1".to_owned(), vec!["마린".to_owned()]);
    let handler = UpcomingHandler::new(provider, collabs, FakeLookup::new(vec![pekora()]));
    let command_ctx = cmd("room-up-list");
    for capacity in [2, 1] {
        let reply = FakeReply::with_lists(capacity);
        let ctx = DispatchContext {
            cmd: &command_ctx,
            reply: &reply,
            formatter: &formatter,
            now: test_now(),
        };
        handler
            .execute(&ctx, &Upcoming::default())
            .await
            .expect("upcoming");
        assert_eq!(reply.messages(), Vec::<String>::new());
        if capacity == 1 {
            let lists = reply.lists();
            assert_eq!(lists[0].title, "예정 방송 2개 · 24시간 이내");
            assert_eq!(lists[0].entries.len(), 1);
            assert_eq!(lists[0].more_path.as_deref(), Some("/upcoming"));
            continue;
        }
        let lists = reply.lists();
        let [list] = lists.as_slice() else {
            panic!("expected one list, got {lists:?}");
        };
        assert_eq!(list.title, "예정 방송 2개 · 24시간 이내");
        let first = &list.entries[0];
        assert_eq!(first.title, "페코라");
        assert!(
            first.description.ends_with(" · 콜라보 마린 · Title v1"),
            "{}",
            first.description
        );
        assert_eq!(list.entries[1].title, "Unknown Talent");
    }
}

#[tokio::test]
async fn upcoming_cards_stop_at_five_and_link_the_matching_page() {
    let (_db, formatter) = test_formatter().await;
    let provider = FakeStreams {
        upcoming: Ok((0..7)
            .map(|index| stream(&format!("v{index}"), "UC1", "Usada Pekora", index + 1))
            .chain([stream("x1", "UC2", "Unknown Talent", 2)])
            .collect()),
    };
    let handler = UpcomingHandler::new(
        provider,
        FakeCollabs::default(),
        FakeLookup::new(vec![pekora()]),
    );
    let command_ctx = cmd("room-up-more");
    let reply = FakeReply::with_lists(15);
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    handler
        .execute(&ctx, &Upcoming::default())
        .await
        .expect("all");
    handler
        .execute(
            &ctx,
            &Upcoming {
                member: "페코라".to_owned(),
                ..Upcoming::default()
            },
        )
        .await
        .expect("member");

    let lists = reply.lists();
    let [all, member] = lists.as_slice() else {
        panic!("expected two lists, got {lists:?}");
    };
    assert_eq!(all.title, "예정 방송 8개 · 24시간 이내");
    assert_eq!(all.entries.len(), 5);
    assert_eq!(all.more_path.as_deref(), Some("/upcoming"));
    assert_eq!(member.title, "예정 방송 7개 · 24시간 이내");
    assert_eq!(member.entries.len(), 5);
    assert_eq!(member.more_path.as_deref(), Some("/upcoming?ch=UC1"));
}
