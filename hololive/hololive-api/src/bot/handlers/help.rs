use std::sync::Arc;

use bytes::Bytes;

use super::error::{HandlerError, HelpImageError};
use super::metrics::{FallbackCommand, FallbackMetrics, FallbackReason};
use super::ports::HelpImageProvider;
use super::reply::{DispatchContext, ImageOptions, ReplySink};

struct FallbackNotice<'a> {
    reason: FallbackReason,
    error: &'a str,
}

pub struct HelpHandler<P> {
    provider: P,
    metrics: Arc<FallbackMetrics>,
}

impl<P: HelpImageProvider> HelpHandler<P> {
    pub const fn new(provider: P, metrics: Arc<FallbackMetrics>) -> Self {
        Self { provider, metrics }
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
        let images = match self.load_images().await {
            Ok(images) => images,
            Err(error) => {
                let image_error = error.to_string();
                self.fallback_text(
                    ctx,
                    FallbackNotice {
                        reason: FallbackReason::RenderFailed,
                        error: &image_error,
                    },
                )
                .await?;
                return Ok(());
            }
        };
        if let Err(error) = ctx.send_images(&images, ImageOptions::default()).await {
            if error.is_outcome_unknown() {
                self.metrics
                    .observe(FallbackCommand::Help, FallbackReason::OutcomeUnknown);
                tracing::warn!(error = %error, "help_image_fallback");
                return Err(HandlerError::ReplyOutcomeUnknown(error));
            }
            let image_error = error.to_string();
            self.fallback_text(
                ctx,
                FallbackNotice {
                    reason: FallbackReason::SendFailed,
                    error: &image_error,
                },
            )
            .await?;
        }
        Ok(())
    }

    async fn load_images(&self) -> Result<Vec<Bytes>, HelpImageError> {
        let images = self.provider.help_images().await?;
        if images.is_empty() {
            return Err(HelpImageError("empty result".to_owned()));
        }
        for (index, image) in images.iter().enumerate() {
            if image.is_empty() {
                return Err(HelpImageError(format!(
                    "empty payload at {}/{}",
                    index + 1,
                    images.len()
                )));
            }
        }
        Ok(images)
    }

    async fn fallback_text<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        notice: FallbackNotice<'_>,
    ) -> Result<(), HandlerError> {
        self.metrics.observe(FallbackCommand::Help, notice.reason);
        tracing::warn!(error = %notice.error, "help_image_fallback");
        let text = ctx.reply().help_content().await?;
        ctx.send_message(&text)
            .await
            .map_err(|fallback| HandlerError::ImageAndFallbackFailed {
                image: notice.error.to_owned(),
                fallback,
            })?;
        Ok(())
    }
}
