use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use hololive_bot_commands::command::{Command, CommandType, Context as CommandContext};
use hololive_bot_commands::messaging::Adapter;
use hololive_shared::testvalkey;
use hololive_shared::valkey::{DualSlidingWindow, Valkey};

use super::support::{FakeRoomDir, text_msg};
use crate::bot::orchestration::admission::{
    ADMISSION_KEY_PREFIX, AdmissionError, AdmissionLimiter, CommandAdmission, EXPENSIVE_ROOM_LIMIT,
    EXPENSIVE_USER_LIMIT,
};
use crate::bot::orchestration::ingress::MessageIngress;

#[tokio::test]
async fn message_ingress_filters_self_non_text_acl_unknown_and_observes_valid() {
    let dir = FakeRoomDir {
        denied_rooms: vec!["blocked".to_owned()],
        ..FakeRoomDir::default()
    };
    let ingress = MessageIngress::new(Adapter::new("!"), dir.clone(), "HoloBot", Some(dir.clone()));

    let mut non_text = text_msg("room-1", "u1", Some("Alice"), "!도움말");
    non_text.json.message_type = "2".to_owned();
    assert!(!ingress.accepts(&non_text));

    let mut untyped = text_msg("room-1", "u1", Some("Alice"), "!도움말");
    untyped.json.message_type.clear();
    assert!(ingress.accepts(&untyped));

    let self_msg = text_msg("room-1", "u1", Some(" holobot "), "!도움말");
    assert!(!ingress.accepts(&self_msg));

    let denied = text_msg("blocked", "u1", Some("Alice"), "!도움말");
    assert!(ingress.prepare(&denied).await.is_none());

    let chat = text_msg("room-1", "", None, "plain chat");
    assert!(ingress.prepare(&chat).await.is_none());

    let mut cmd = text_msg("room-1", " u1 ", Some("Alice"), "!도움말");
    cmd.json.thread_id = Some(" th-9 ".to_owned());
    let prepared = ingress.prepare(&cmd).await.expect("prepared");
    assert_eq!(prepared.command, Command::Help);
    assert_eq!(prepared.context.user_id, "u1");
    assert_eq!(prepared.context.user_name, "Alice");
    assert_eq!(prepared.context.thread_id.as_deref(), Some("th-9"));

    let display_only = text_msg("room-1", " ", Some("Alice"), "!도움말");
    assert!(ingress.prepare(&display_only).await.is_none());
    let observed = dir.observed.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(observed.len(), 3);
}

type RecordedAdmissions = Arc<Mutex<Vec<(String, i64, i64)>>>;

#[derive(Default)]
struct CountingLimiter {
    calls: RecordedAdmissions,
}

impl AdmissionLimiter for CountingLimiter {
    fn admit(
        &self,
        request: hololive_shared::valkey::DualWindowRequest<'_>,
    ) -> impl Future<
        Output = Result<
            hololive_shared::valkey::DualWindowDecision,
            hololive_shared::valkey::Error,
        >,
    > + Send {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((
                request.primary_bucket.to_owned(),
                request.primary_limit,
                request.secondary_limit,
            ));
        std::future::ready(Ok(hololive_shared::valkey::DualWindowDecision {
            allowed: true,
            retry_after: std::time::Duration::ZERO,
        }))
    }
}

#[tokio::test]
async fn command_admission_scopes_bypass_and_fails_closed_on_invalid_identity() {
    let bypass = CommandAdmission::new(None::<CountingLimiter>);
    let ctx = CommandContext {
        room: "r1".to_owned(),
        user_id: "u1".to_owned(),
        message_id: "m1".to_owned(),
        ..CommandContext::default()
    };
    assert!(bypass.admit(&ctx, CommandType::Help).await.is_ok());
    assert!(matches!(
        bypass.admit(&ctx, CommandType::Live).await,
        Err(AdmissionError::Unavailable(_))
    ));

    let limiter = CountingLimiter::default();
    let calls = Arc::clone(&limiter.calls);
    let gated = CommandAdmission::new(Some(limiter));
    let mut bad_user = ctx.clone();
    bad_user.user_id = "unknown".to_owned();
    assert!(matches!(
        gated.admit(&bad_user, CommandType::BroadcastHistory).await,
        Err(AdmissionError::Unavailable(_))
    ));
    assert!(gated.admit(&ctx, CommandType::SchedulePoster).await.is_ok());
    let recorded = calls.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(recorded.len(), 1);
    assert!(recorded[0].0.starts_with("poster:room:"));
    assert_eq!(recorded[0].1, EXPENSIVE_ROOM_LIMIT);
    assert_eq!(recorded[0].2, EXPENSIVE_USER_LIMIT);
}

static UNIQUE_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_tag(label: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = UNIQUE_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{label}-{nanos}-{seq}")
}

#[tokio::test]
async fn command_admission_enforces_user_limit_against_live_valkey() {
    let valkey = Valkey::connect(&testvalkey::service(testvalkey::Service::Api, 5))
        .await
        .expect("valkey");
    let prefix = format!("{ADMISSION_KEY_PREFIX}:test:{}", unique_tag("p"));
    let window = DualSlidingWindow::new(&valkey, &prefix).expect("window");
    let admission = CommandAdmission::new(Some(window));
    let room = unique_tag("room");
    let user = unique_tag("user");
    for idx in 0..EXPENSIVE_USER_LIMIT {
        let ctx = CommandContext {
            room: room.clone(),
            user_id: user.clone(),
            message_id: format!("msg-{idx}-{}", unique_tag("id")),
            ..CommandContext::default()
        };
        admission
            .admit(&ctx, CommandType::BroadcastTime)
            .await
            .expect("within limit");
    }
    let blocked = CommandContext {
        room,
        user_id: user,
        message_id: format!("msg-over-{}", unique_tag("id")),
        ..CommandContext::default()
    };
    let err = admission
        .admit(&blocked, CommandType::BroadcastTime)
        .await
        .expect_err("11th user call must be limited");
    assert!(matches!(err, AdmissionError::RateLimited { .. }), "{err:?}");
}
