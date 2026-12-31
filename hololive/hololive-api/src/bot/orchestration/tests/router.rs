use std::assert_matches;
use std::collections::HashSet;
use std::future::{self, Future};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use hololive_bot_commands::command::{
    self, AlarmTarget, Command, CommandType, Context as CommandContext,
};
use hololive_bot_commands::formatter::Formatter;
use hololive_bot_commands::handlers::upcoming::UPCOMING_HOURS;
use hololive_bot_commands::handlers::{
    FallbackMetrics, HandlerError, ImageOptions, ReplySink, SendError, TextFile,
};
use hololive_bot_commands::messaging::ErrorKey;
use hololive_store::template::Format;
use hololive_valkey::{DualWindowDecision, Error as ValkeyError};
use time::OffsetDateTime;

use super::support::{
    EventLog, FakeRoomDir, MemoryOutbox, StubRuntime, StubService, seeded_formatter,
};
use crate::bot::orchestration::admission::{AdmissionLimiter, CommandAdmission};
use crate::bot::orchestration::router::{CommandHandlers, CommandRouter, HandlersInit, RouteError};
use crate::bot::orchestration::transport::{OutboxTransport, RequestReplySink};

struct StubLimiter {
    allowed: bool,
}

impl AdmissionLimiter for StubLimiter {
    fn admit(
        &self,
        _request: hololive_valkey::DualWindowRequest<'_>,
    ) -> impl Future<Output = Result<DualWindowDecision, ValkeyError>> + Send {
        future::ready(Ok(DualWindowDecision {
            allowed: self.allowed,
            retry_after: Duration::from_secs(5),
        }))
    }
}

fn stub_handlers(stub: StubService) -> CommandHandlers<StubRuntime> {
    CommandHandlers::new(HandlersInit {
        streams: stub.clone(),
        live_query: stub.clone(),
        collab_members: stub.clone(),
        alarms: stub.clone(),
        event_grades: stub.clone(),
        lookup: stub.clone(),
        broadcast_history: stub.clone(),
        thumbnails: stub.clone(),
        schedule_posters: stub.clone(),
        schedule_cards: stub.clone(),
        celebrations: stub.clone(),
        calendar_cards: stub,
        fallback_metrics: Arc::new(FallbackMetrics::new()),
    })
}

fn router_test_ctx() -> CommandContext {
    CommandContext {
        room: "room-1".to_owned(),
        user_id: "u1".to_owned(),
        message_id: "m1".to_owned(),
        ..CommandContext::default()
    }
}

fn router_with_limiter(
    formatter: Arc<Formatter>,
    limiter: Option<StubLimiter>,
) -> CommandRouter<StubRuntime, StubLimiter> {
    CommandRouter::new(
        stub_handlers(StubService::default()),
        formatter,
        CommandAdmission::new(limiter),
    )
}

#[derive(Default)]
struct TextSink {
    messages: Mutex<Vec<String>>,
    failure: Option<SendError>,
}

impl ReplySink for TextSink {
    fn format(&self) -> Format {
        Format::Plain
    }

    fn supports_images(&self) -> bool {
        false
    }

    fn send_message(
        &self,
        _room: &str,
        message: &str,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        self.messages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(message.to_owned());
        future::ready(self.failure.clone().map_or(Ok(()), Err))
    }

    fn send_images(
        &self,
        _room: &str,
        _images: &[Bytes],
        _options: ImageOptions<'_>,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        future::ready(Ok(()))
    }

    fn send_text_file(
        &self,
        _room: &str,
        _file: TextFile<'_>,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        future::ready(Ok(()))
    }
}

const fn fixed_now() -> OffsetDateTime {
    OffsetDateTime::UNIX_EPOCH
}

async fn owned_replies(formatter: &Formatter) -> Vec<(Command, String)> {
    let error = |key| formatter.resolve_error(key).to_owned();
    let reply = formatter.reply(Format::Plain, fixed_now());
    let missing = "없는멤버";
    vec![
        (
            Command::Live {
                member: String::new(),
            },
            error(ErrorKey::LiveStreamQueryFailed),
        ),
        (
            Command::Upcoming(command::Upcoming::default()),
            reply.upcoming_streams(&[], i64::from(UPCOMING_HOURS)).await,
        ),
        (
            Command::Schedule(command::Schedule::default()),
            error(ErrorKey::ScheduleNeedMemberName),
        ),
        (
            Command::EventGrade(None),
            "사용법: !이벤트등급 <점수> [jp|us|global] (기본: jp)".to_owned(),
        ),
        (
            Command::Calendar(command::Calendar::default()),
            reply.calendar(1, 1970, &[]).await,
        ),
        (
            Command::BroadcastHistory(command::BroadcastHistory {
                broadcast_type: "invalid".to_owned(),
                ..command::BroadcastHistory::default()
            }),
            error(ErrorKey::BroadcastTypeUnknown),
        ),
        (
            Command::BroadcastTime(command::BroadcastTime::default()),
            formatter.broadcast_time_usage(),
        ),
        (
            Command::SchedulePoster {
                member: String::new(),
            },
            error(ErrorKey::SchedulePosterNeedMemberName),
        ),
        (
            Command::BroadcastThumbnail {
                video_id: String::new(),
            },
            error(ErrorKey::BroadcastThumbnailUsage),
        ),
        (
            Command::MemberInfo {
                query: missing.to_owned(),
            },
            reply.member_not_found(missing).await,
        ),
        (
            Command::AlarmAdd(AlarmTarget::default()),
            error(ErrorKey::AlarmNeedMemberNameAdd),
        ),
        (
            Command::AlarmRemove(AlarmTarget::default()),
            error(ErrorKey::AlarmNeedMemberNameRemove),
        ),
        (Command::AlarmList, reply.alarm_list(&[]).await),
        (Command::AlarmClear, reply.alarm_cleared(0).await),
        (Command::AlarmInvalid, error(ErrorKey::InvalidAlarmUsage)),
        (Command::Unknown, error(ErrorKey::UnknownCommand)),
        (Command::Help, reply.help_content().await.expect("help")),
    ]
}

async fn routed_messages(
    router: &CommandRouter<StubRuntime, StubLimiter>,
    command: &Command,
) -> Vec<String> {
    let sink = TextSink::default();
    router
        .execute(&router_test_ctx(), command, &sink)
        .await
        .expect("command handled");
    sink.messages
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[tokio::test]
async fn router_runs_the_handler_that_owns_each_command() {
    let formatter = seeded_formatter().await;
    let formatter = Arc::new(formatter);
    let cases = owned_replies(&formatter).await;
    let distinct: HashSet<&str> = cases.iter().map(|(_, reply)| reply.as_str()).collect();
    assert_eq!(distinct.len(), cases.len());
    let router =
        router_with_limiter(formatter, Some(StubLimiter { allowed: true })).with_clock(fixed_now);
    for (command, reply) in &cases {
        assert_eq!(
            routed_messages(&router, command).await,
            [reply.as_str()],
            "{command:?}"
        );
    }
}

#[tokio::test]
async fn router_executes_help_sends_rate_limit_and_propagates_outcome_unknown() {
    let formatter = seeded_formatter().await;
    let formatter = Arc::new(formatter);
    let outbox = Arc::new(MemoryOutbox::default());
    let transport = OutboxTransport::new(Arc::clone(&outbox), None::<FakeRoomDir>, false);
    let sink = RequestReplySink::new(&transport, "message:m1", None, Format::Plain);
    let ctx = router_test_ctx();
    let router = router_with_limiter(Arc::clone(&formatter), None);
    router
        .execute(&ctx, &Command::Help, &sink)
        .await
        .expect("help");
    router
        .execute(&ctx, &Command::Unknown, &sink)
        .await
        .expect("unknown handled");

    let gated = router_with_limiter(formatter, Some(StubLimiter { allowed: false }));
    gated
        .execute(
            &ctx,
            &Command::Live {
                member: String::new(),
            },
            &sink,
        )
        .await
        .expect("rate limit sends reply");

    *outbox
        .fail_next
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some("io failure".to_owned());
    let err = router
        .execute(&ctx, &Command::Help, &sink)
        .await
        .expect_err("outbox failure must propagate");
    assert!(err.is_outcome_unknown(), "{err:?}");
    let entries_len = outbox
        .entries
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .len();
    assert_eq!(entries_len, 3);
}

const COMMAND_OUTCOME: &str = " command=";

fn assert_outcome(line: &str, event: &str, detail: &str) {
    assert!(
        line.starts_with(event) && line.ends_with(detail),
        "expected {event:?} with {detail:?}, got {line:?}"
    );
}

const fn live_for_all() -> Command {
    Command::Live {
        member: String::new(),
    }
}

#[tokio::test]
async fn dependency_failures_reply_once_and_are_not_logged_as_succeeded() {
    let formatter = seeded_formatter().await;
    let formatter = Arc::new(formatter);
    let router = router_with_limiter(Arc::clone(&formatter), Some(StubLimiter { allowed: true }));
    let log = EventLog::start();

    let failed = routed_messages(&router, &live_for_all()).await;
    let usage = routed_messages(&router, &Command::AlarmAdd(AlarmTarget::default())).await;

    assert_eq!(
        failed,
        [formatter.resolve_error(ErrorKey::LiveStreamQueryFailed)]
    );
    assert_eq!(
        usage,
        [formatter.resolve_error(ErrorKey::AlarmNeedMemberNameAdd)]
    );
    let outcomes = log.lines_with(COMMAND_OUTCOME);
    let [failed, usage] = outcomes.as_slice() else {
        panic!("expected one outcome per command, got {outcomes:?}");
    };
    assert_outcome(
        failed,
        "WARN command failed after error reply ",
        " error_key=LiveStreamQueryFailed",
    );
    assert_outcome(usage, "INFO command execution succeeded ", "");
}

#[tokio::test]
async fn failed_error_replies_keep_their_send_outcome() {
    let formatter = seeded_formatter().await;
    let router = router_with_limiter(Arc::new(formatter), Some(StubLimiter { allowed: true }));
    for (failure, unknown, event, detail) in [
        (
            SendError::OutcomeUnknown("no ack".to_owned()),
            true,
            "WARN command reply outcome unknown ",
            " error=\"iris reply outcome unknown: no ack\"",
        ),
        (
            SendError::Failed("reply rejected".to_owned()),
            false,
            "ERROR command execution failed ",
            " error=\"reply rejected\"",
        ),
    ] {
        for command in [live_for_all(), Command::Unknown] {
            let log = EventLog::start();
            let sink = TextSink {
                failure: Some(failure.clone()),
                ..TextSink::default()
            };
            let error = router
                .execute(&router_test_ctx(), &command, &sink)
                .await
                .expect_err("error reply failed");
            assert_eq!(error.is_outcome_unknown(), unknown);
            assert_matches!(
                &error,
                RouteError::Handler(HandlerError::Send(sent)) if *sent == failure,
                "{command:?}: {error:?}",
            );
            let outcomes = log.lines_with(COMMAND_OUTCOME);
            assert_eq!(outcomes.len(), 1, "{outcomes:?}");
            assert_outcome(&outcomes[0], event, detail);
        }
    }
}

#[tokio::test]
async fn member_lookup_failures_log_each_cause_once() {
    let formatter = seeded_formatter().await;
    let stub = StubService {
        fail_lookup: true,
        ..StubService::default()
    };
    let router = CommandRouter::new(
        stub_handlers(stub),
        Arc::new(formatter),
        CommandAdmission::new(Some(StubLimiter { allowed: true })),
    );
    let log = EventLog::start();
    let command = Command::Live {
        member: "페코라".to_owned(),
    };
    router
        .execute(&router_test_ctx(), &command, &TextSink::default())
        .await
        .expect_err("member lookup failed");

    let outcomes = log.lines_with(COMMAND_OUTCOME);
    assert_eq!(outcomes.len(), 1, "{outcomes:?}");
    assert_outcome(
        &outcomes[0],
        "ERROR command execution failed ",
        " error=\"member lookup: load members: postgres: pool is closed\"",
    );
}

#[test]
fn broadcast_history_has_a_separate_admission_scope() {
    assert_eq!(
        crate::bot::orchestration::admission::admission_scope(CommandType::BroadcastHistory),
        Some("history")
    );
}
