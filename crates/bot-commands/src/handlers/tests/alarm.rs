use std::future::{self, Future};
use std::sync::{Arc, Mutex};

use hololive_api_shared::alarmhttp;
use hololive_model::contracts::alarm::AlarmKind;
use hololive_model::contracts::alarm::subscription::{
    CLEAR_PATH, RoomSubscription, SUBSCRIBE_PATH, Subscribe, UNSUBSCRIBE_PATH, Unsubscribe,
};
use hololive_store::member::Member;

use super::{ErrorLog, FakeReply, cmd, error_event, reported_key, test_formatter, test_now};
use crate::command::{AlarmSelection, AlarmTarget};
use crate::handlers::fixture::FakeLookup;
use crate::handlers::{AlarmHandler, AlarmService, DispatchContext};
use crate::messaging::ErrorKey;

#[derive(Default)]
struct AlarmState {
    subscribed: Vec<Subscribe>,
    unsubscribed: Vec<Unsubscribe>,
    cleared: Vec<String>,
    subscriptions: Vec<RoomSubscription>,
    fail: bool,
}

#[derive(Clone, Default)]
struct FakeAlarms {
    state: Arc<Mutex<AlarmState>>,
}

fn undecodable(path: &str) -> alarmhttp::Error {
    alarmhttp::Error::Decode {
        path: path.to_owned(),
        source: serde_json::from_str::<bool>("").expect_err("empty response"),
    }
}

impl AlarmService for FakeAlarms {
    fn subscribe(
        &self,
        request: &Subscribe,
    ) -> impl Future<Output = Result<bool, alarmhttp::Error>> + Send {
        let mut guard = self.state.lock().expect("alarms");
        guard.subscribed.push(request.clone());
        future::ready(
            (!guard.fail)
                .then_some(true)
                .ok_or_else(|| undecodable(SUBSCRIBE_PATH)),
        )
    }

    fn unsubscribe(
        &self,
        request: &Unsubscribe,
    ) -> impl Future<Output = Result<bool, alarmhttp::Error>> + Send {
        let mut guard = self.state.lock().expect("alarms");
        guard.unsubscribed.push(request.clone());
        future::ready(
            (!guard.fail)
                .then_some(true)
                .ok_or_else(|| undecodable(UNSUBSCRIBE_PATH)),
        )
    }

    fn room_view(
        &self,
        _room_id: &str,
    ) -> impl Future<Output = Result<Vec<RoomSubscription>, alarmhttp::Error>> + Send {
        let guard = self.state.lock().expect("alarms");
        future::ready(if guard.fail {
            Err(alarmhttp::Error::Deadline)
        } else {
            Ok(guard.subscriptions.clone())
        })
    }

    fn clear(&self, room_id: &str) -> impl Future<Output = Result<u64, alarmhttp::Error>> + Send {
        let mut guard = self.state.lock().expect("alarms");
        guard.cleared.push(room_id.to_owned());
        future::ready(
            (!guard.fail)
                .then_some(2)
                .ok_or_else(|| undecodable(CLEAR_PATH)),
        )
    }
}

fn pekora() -> Member {
    Member {
        id: 10,
        channel_id: "UC1DCedRgGHBdm81E1llLhOQ".to_owned(),
        name: "Usada Pekora".to_owned(),
        name_ko: "우사다 페코라".to_owned(),
        short_korean_name: "페코라".to_owned(),
        ..Member::default()
    }
}

fn graduated_coco() -> Member {
    Member {
        id: 11,
        channel_id: "UCS9uQI-jC3DE0L4IpXyvr6w".to_owned(),
        name: "Kiryu Coco".to_owned(),
        name_ko: "키류 코코".to_owned(),
        is_graduated: true,
        ..Member::default()
    }
}

fn alarm_target(member: &str, selection: Option<AlarmSelection>) -> AlarmTarget {
    AlarmTarget {
        member: member.to_owned(),
        selection,
    }
}

fn assert_policy_results(
    alarms: &FakeAlarms,
    reply: &FakeReply,
    formatter: &crate::formatter::Formatter,
) {
    let state = alarms.state.lock().expect("state");
    assert_eq!(state.subscribed.len(), 2);
    assert_eq!(state.subscribed[0].alarm_types, AlarmKind::SUBSCRIBABLE);
    assert_eq!(state.subscribed[1].host_id, "reimei-mira");
    assert_eq!(state.subscribed[1].alarm_types, vec![AlarmKind::Community]);
    assert_eq!(state.unsubscribed.len(), 1);
    assert_eq!(state.unsubscribed[0].channel_id, "UCS9uQI-jC3DE0L4IpXyvr6w");
    assert_eq!(
        reply.messages()[2],
        formatter.resolve_error(ErrorKey::GraduatedMemberBlocked)
    );
}

#[tokio::test]
async fn alarm_add_and_remove_support_hosts_selections_and_graduated_policy() {
    let (_db, formatter) = test_formatter().await;
    let alarms = FakeAlarms::default();
    let lookup = FakeLookup::new(vec![pekora(), graduated_coco()]);
    let handler = AlarmHandler::new(alarms.clone(), lookup);
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-alarm-1");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };

    handler
        .add(&ctx, &alarm_target("페코라", Some(AlarmSelection::All)))
        .await
        .expect("add all");
    handler
        .add(
            &ctx,
            &alarm_target("미라", Some(AlarmSelection::Kind(AlarmKind::Community))),
        )
        .await
        .expect("add host");
    handler
        .add(&ctx, &alarm_target("키류 코코", None))
        .await
        .expect("graduated add blocked");
    handler
        .remove(&ctx, &alarm_target("키류 코코", None))
        .await
        .expect("graduated remove allowed");

    assert_policy_results(&alarms, &reply, &formatter);
}

#[tokio::test]
async fn alarm_handles_list_clear_invalid_and_empty_member_errors() {
    let (_db, formatter) = test_formatter().await;
    let alarms = FakeAlarms::default();
    alarms.state.lock().expect("state").subscriptions = vec![RoomSubscription {
        channel_id: "UC1DCedRgGHBdm81E1llLhOQ".to_owned(),
        host_id: String::new(),
        member_name: "페코라".to_owned(),
        alarm_types: vec![AlarmKind::Live],
    }];
    let handler = AlarmHandler::new(alarms, FakeLookup::new(vec![pekora()]));
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-alarm-2");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };

    handler.list(&ctx).await.expect("list");
    handler.clear(&ctx).await.expect("clear");
    handler.invalid(&ctx).await.expect("invalid");
    handler
        .add(&ctx, &AlarmTarget::default())
        .await
        .expect("missing add member");

    let messages = reply.messages();
    assert!(messages[0].contains("페코라"));
    assert!(messages[1].contains('2'));
    assert_eq!(
        messages[2],
        formatter.resolve_error(ErrorKey::InvalidAlarmUsage)
    );
    assert_eq!(
        messages[3],
        formatter.resolve_error(ErrorKey::AlarmNeedMemberNameAdd)
    );
}

#[tokio::test]
async fn alarm_change_failures_reply_once_and_log_the_cause() {
    let (_db, formatter) = test_formatter().await;
    let alarms = FakeAlarms::default();
    alarms.state.lock().expect("state").fail = true;
    let handler = AlarmHandler::new(alarms, FakeLookup::new(vec![pekora()]));
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-alarm-4");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let target = alarm_target("페코라", None);
    let log = ErrorLog::default();
    let _logging = tracing::subscriber::set_default(log.clone());

    let added = handler.add(&ctx, &target).await;
    let removed = handler.remove(&ctx, &target).await;
    let cleared = handler.clear(&ctx).await;

    let keys = [
        ErrorKey::AlarmAddFailed,
        ErrorKey::AlarmRemoveFailed,
        ErrorKey::AlarmClearFailed,
    ];
    assert_eq!([added, removed, cleared].map(reported_key), keys);
    assert_eq!(
        reply.messages(),
        keys.map(|key| formatter.resolve_error(key))
    );
    let cause = |path| {
        format!("alarm-api: {path}: decode envelope: EOF while parsing a value at line 1 column 0")
    };
    assert_eq!(
        log.events(),
        [
            error_event("Failed to add alarm", &cause(SUBSCRIBE_PATH)),
            error_event("Failed to remove alarm", &cause(UNSUBSCRIBE_PATH)),
            error_event("Failed to clear alarms", &cause(CLEAR_PATH)),
        ]
    );
}

#[tokio::test]
async fn alarm_list_failure_replies_and_logs_the_cause() {
    let (_db, formatter) = test_formatter().await;
    let alarms = FakeAlarms::default();
    alarms.state.lock().expect("state").fail = true;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-alarm-3");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let log = ErrorLog::default();
    let _logging = tracing::subscriber::set_default(log.clone());

    let failed = AlarmHandler::new(alarms, FakeLookup::new(vec![pekora()]))
        .list(&ctx)
        .await;

    assert_eq!(reported_key(failed), ErrorKey::AlarmListFailed);
    assert_eq!(
        reply.messages(),
        [formatter.resolve_error(ErrorKey::AlarmListFailed)]
    );
    assert_eq!(
        log.events(),
        [error_event(
            "Failed to list alarms",
            "alarm-api: request deadline exceeded"
        )]
    );
}
