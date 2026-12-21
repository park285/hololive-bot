use std::collections::HashSet;
use std::future::{self, Future};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use hololive_bot_commands::command::{
    AlarmTarget, Command, CommandType, Context as CommandContext,
};
use hololive_bot_commands::formatter::Formatter;
use hololive_bot_commands::handlers::{FallbackMetrics, ImageOptions, ReplySink, SendError};
use hololive_bot_commands::messaging::ErrorKey;
use hololive_store::template::Format;
use hololive_valkey::{DualWindowDecision, Error as ValkeyError};
use time::OffsetDateTime;

use super::support::{FakeRoomDir, MemoryOutbox, StubRuntime, StubService, seeded_formatter};
use crate::bot::orchestration::admission::{AdmissionLimiter, CommandAdmission};
use crate::bot::orchestration::router::{
    CollabHandlers, CommandHandlers, CommandRouter, HandlersInit,
};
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

fn stub_handlers() -> CommandHandlers<StubRuntime> {
    let stub = StubService::default();
    CommandHandlers::new(
        HandlersInit {
            streams: stub.clone(),
            live_query: stub.clone(),
            collab_members: stub.clone(),
            alarms: stub.clone(),
            event_grades: Some(stub.clone()),
            lookup: stub.clone(),
            broadcast_history: stub.clone(),
            thumbnails: stub.clone(),
            help_images: stub.clone(),
            schedule_posters: stub.clone(),
            schedule_cards: stub.clone(),
            celebrations: stub.clone(),
            calendar_cards: stub.clone(),
            fallback_metrics: Arc::new(FallbackMetrics::new()),
        },
        CollabHandlers {
            upcoming_streams: stub.clone(),
            upcoming_collabs: stub.clone(),
            schedule_collabs: stub,
        },
    )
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
    CommandRouter::new(stub_handlers(), formatter, CommandAdmission::new(limiter))
}

#[derive(Default)]
struct TextSink {
    messages: Mutex<Vec<String>>,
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
        future::ready(Ok(()))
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
        _file_name: &str,
        _text: &str,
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
    let (_db, formatter) = seeded_formatter().await;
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
    let (_db, formatter) = seeded_formatter().await;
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

#[test]
fn broadcast_history_has_a_separate_admission_scope() {
    assert_eq!(
        crate::bot::orchestration::admission::admission_scope(CommandType::BroadcastHistory),
        Some("history")
    );
}
