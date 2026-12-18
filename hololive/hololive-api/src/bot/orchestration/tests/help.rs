use std::sync::Arc;

use hololive_bot_commands::command;
use hololive_bot_commands::handlers::{
    DispatchContext, FallbackCommand, FallbackMetrics, FallbackReason, HelpHandler,
    StaticHelpImages,
};
use kakaotalk_bot::Component;
use time::macros::datetime;

use super::support::seeded_formatter;
use crate::bot::official::ReplyBuffer;

#[tokio::test]
async fn help_sends_text_to_sinks_without_images_and_records_no_fallback() {
    let (_db, formatter) = seeded_formatter().await;
    let metrics = Arc::new(FallbackMetrics::new());
    let reply = ReplyBuffer::new("kakao:group-help", None);
    let command_ctx = command::Context {
        room: "kakao:group-help".to_owned(),
        user_id: "user-1".to_owned(),
        user_name: "Tester".to_owned(),
        ..command::Context::default()
    };
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: datetime!(2026 - 11 - 14 12:00:00 UTC),
    };

    HelpHandler::new(StaticHelpImages, Arc::clone(&metrics))
        .execute(&ctx)
        .await
        .expect("help text");

    assert!(!reply.images_rejected());
    let produced = reply.into_components(false);
    assert_ne!(produced, Vec::new());
    assert!(produced.iter().all(
        |component| matches!(component, Component::SimpleText(text) if !text.text.trim().is_empty())
    ));
    for reason in [
        FallbackReason::RenderFailed,
        FallbackReason::SendFailed,
        FallbackReason::OutcomeUnknown,
    ] {
        assert_eq!(metrics.count(FallbackCommand::Help, reason), 0);
    }
}
