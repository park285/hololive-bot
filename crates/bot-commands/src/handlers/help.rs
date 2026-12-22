use std::sync::Arc;

use bytes::Bytes;

use super::error::{HandlerError, SendError};
use super::metrics::{FallbackCommand, FallbackMetrics, FallbackReason};
use super::reply::{DispatchContext, ImageOptions, ReplySink};

pub struct HelpHandler {
    metrics: Arc<FallbackMetrics>,
}

impl HelpHandler {
    pub const fn new(metrics: Arc<FallbackMetrics>) -> Self {
        Self { metrics }
    }

    pub async fn execute<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
    ) -> Result<(), HandlerError> {
        if ctx.supports_images() {
            self.send_album(ctx).await
        } else {
            let text = ctx.reply().help_content().await?;
            ctx.send_message(&text).await?;
            Ok(())
        }
    }

    async fn send_album<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
    ) -> Result<(), HandlerError> {
        let images = hololive_render::help::images().map(Bytes::from_static);
        if let Err(error) = ctx.send_images(&images, ImageOptions::default()).await {
            if error.is_outcome_unknown() {
                self.metrics
                    .observe(FallbackCommand::Help, FallbackReason::OutcomeUnknown);
                tracing::warn!(error = %error, "help_image_fallback");
                return Err(HandlerError::ReplyOutcomeUnknown(error));
            }
            self.fallback_text(ctx, &error).await?;
        }
        Ok(())
    }

    async fn fallback_text<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        image: &SendError,
    ) -> Result<(), HandlerError> {
        self.metrics
            .observe(FallbackCommand::Help, FallbackReason::SendFailed);
        tracing::warn!(error = %image, "help_image_fallback");
        let text = ctx.reply().help_content().await?;
        ctx.send_message(&text)
            .await
            .map_err(|fallback| HandlerError::ImageAndFallbackFailed {
                image: image.to_string(),
                fallback,
            })?;
        Ok(())
    }
}
