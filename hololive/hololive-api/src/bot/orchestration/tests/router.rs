use std::future::{self, Future};
use std::sync::Arc;
use std::time::Duration;

use hololive_shared::holodex;
use hololive_shared::member::Member;
use hololive_shared::valkey::{DualWindowDecision, Error as ValkeyError};

use super::support::{FakeRoomDir, MemoryOutbox, StubRuntime, StubService, seeded_formatter};
use crate::bot::command::{Command, CommandType, Context as CommandContext};
use crate::bot::handlers::FallbackMetrics;
use crate::bot::orchestration::admission::{AdmissionLimiter, CommandAdmission};
use crate::bot::orchestration::router::{
    CollabHandlers, CommandHandlers, CommandRouter, HandlersInit, RouteError,
};
use crate::bot::orchestration::transport::{OutboxTransport, RequestReplySink};
use crate::bot::orchestration::{BotDependencies, Shared};

struct RejectingLimiter;

impl AdmissionLimiter for RejectingLimiter {
    fn admit(
        &self,
        _request: hololive_shared::valkey::DualWindowRequest<'_>,
    ) -> impl Future<Output = Result<DualWindowDecision, ValkeyError>> + Send {
        future::ready(Ok(DualWindowDecision {
            allowed: false,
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
            collected_schedules: stub.clone(),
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
    formatter: Arc<crate::bot::formatter::Formatter>,
    limiter: Option<RejectingLimiter>,
) -> CommandRouter<StubRuntime, RejectingLimiter> {
    CommandRouter::new(stub_handlers(), formatter, CommandAdmission::new(limiter))
}

#[tokio::test]
async fn router_executes_help_sends_rate_limit_and_propagates_outcome_unknown() {
    let (_db, formatter) = seeded_formatter().await;
    let formatter = Arc::new(formatter);
    let outbox = Arc::new(MemoryOutbox::default());
    let transport = OutboxTransport::new(Arc::clone(&outbox), None::<FakeRoomDir>, false);
    let sink = RequestReplySink::new(
        &transport,
        "message:m1",
        None,
        hololive_shared::template::Format::Plain,
    );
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

    let gated = router_with_limiter(formatter, Some(RejectingLimiter));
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

#[tokio::test]
async fn shared_adapter_sanity_and_misc_types_compile() {
    let dir = Arc::new(FakeRoomDir::default());
    let shared = Shared(dir);
    assert_eq!(
        crate::bot::orchestration::admission::admission_scope(CommandType::BroadcastHistory),
        Some("history")
    );
    let _ = (
        shared,
        size_of::<RouteError>(),
        size_of::<holodex::Stream>(),
        size_of::<Member>(),
        size_of::<BotDependencies>(),
    );
}
