use std::future::{self, Future};
use std::sync::Arc;

use bytes::Bytes;
use hololive_shared::exposition::Families;
use kakaotalk_bot::Component;

use super::{FakeReply, cmd, test_formatter, test_now};
use crate::bot::handlers::{
    DispatchContext, FallbackCommand, FallbackMetrics, FallbackReason, HandlerError, HelpHandler,
    HelpImageError, HelpImageProvider, SendError, StaticHelpImages,
};
use crate::bot::official::ReplyBuffer;

struct StubHelpImages(Result<Vec<Bytes>, HelpImageError>);

impl HelpImageProvider for StubHelpImages {
    fn help_images(&self) -> impl Future<Output = Result<Vec<Bytes>, HelpImageError>> + Send {
        future::ready(self.0.clone())
    }
}

#[tokio::test]
async fn help_sends_static_help_album_without_text_fallback() {
    let (_db, formatter) = test_formatter().await;
    let metrics = Arc::new(FallbackMetrics::new());
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-help-1");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };

    HelpHandler::new(StaticHelpImages, Arc::clone(&metrics))
        .execute(&ctx)
        .await
        .expect("help");

    assert_eq!(reply.messages().len(), 0);
    let sent = reply.images();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].images.len(), 3);
    assert_eq!(
        metrics.count(FallbackCommand::Help, FallbackReason::RenderFailed),
        0
    );
}

#[tokio::test]
async fn help_falls_back_to_text_when_images_fail_or_are_empty() {
    let (_db, formatter) = test_formatter().await;
    let metrics = Arc::new(FallbackMetrics::new());
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-help-2");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };

    HelpHandler::new(StubHelpImages(Ok(vec![Bytes::new()])), Arc::clone(&metrics))
        .execute(&ctx)
        .await
        .expect("empty image falls back");

    reply.fail_next_image(SendError::Failed("album error".to_owned()));
    HelpHandler::new(StaticHelpImages, Arc::clone(&metrics))
        .execute(&ctx)
        .await
        .expect("send error falls back");

    assert_eq!(reply.messages().len(), 2);
    assert_eq!(
        metrics.count(FallbackCommand::Help, FallbackReason::RenderFailed),
        1
    );
    assert_eq!(
        metrics.count(FallbackCommand::Help, FallbackReason::SendFailed),
        1
    );
}

#[tokio::test]
async fn help_sends_text_to_sinks_without_images_and_records_no_fallback() {
    let (_db, formatter) = test_formatter().await;
    let metrics = Arc::new(FallbackMetrics::new());
    let reply = ReplyBuffer::new("kakao:group-help", None);
    let command_ctx = cmd("kakao:group-help");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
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

#[tokio::test]
async fn help_suppresses_text_fallback_when_image_outcome_is_unknown() {
    let (_db, formatter) = test_formatter().await;
    let metrics = Arc::new(FallbackMetrics::new());
    let reply = FakeReply::plain();
    reply.fail_next_image(SendError::OutcomeUnknown("timeout".to_owned()));
    let command_ctx = cmd("room-help-3");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };

    let err = HelpHandler::new(StaticHelpImages, Arc::clone(&metrics))
        .execute(&ctx)
        .await
        .expect_err("outcome unknown must return err");

    assert!(matches!(err, HandlerError::ReplyOutcomeUnknown(_)));
    assert_eq!(reply.messages().len(), 0);
    assert_eq!(
        metrics.count(FallbackCommand::Help, FallbackReason::OutcomeUnknown),
        1
    );

    let mut families = Families::default();
    metrics.export(&mut families);
    let rendered = String::from_utf8(families.render()).expect("utf8");
    assert!(
        rendered.contains(
            r#"hololive_bot_image_text_fallback_total{command="help",reason="outcome_unknown"} 1"#
        ),
        "{rendered}"
    );
}

#[test]
fn handler_error_is_outcome_unknown_covers_all_variants() {
    let unknown = SendError::OutcomeUnknown("uncertain".to_owned());
    let failed = SendError::Failed("fail".to_owned());
    assert!(HandlerError::Send(unknown.clone()).is_outcome_unknown());
    assert!(HandlerError::ReplyOutcomeUnknown(unknown.clone()).is_outcome_unknown());
    assert!(
        HandlerError::ImageAndFallbackFailed {
            image: "img".to_owned(),
            fallback: unknown,
        }
        .is_outcome_unknown()
    );
    assert!(!HandlerError::Send(failed.clone()).is_outcome_unknown());
    assert!(
        !HandlerError::ImageAndFallbackFailed {
            image: "img".to_owned(),
            fallback: failed,
        }
        .is_outcome_unknown()
    );
    assert!(!HandlerError::SchedulePosterNotFoundEmpty.is_outcome_unknown());
}
