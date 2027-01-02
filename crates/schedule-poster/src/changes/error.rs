use hololive_shared::failure::Failure;

#[derive(Debug, thiserror::Error)]
pub enum ChangeError {
    #[error("schedule poster change detection service failed")]
    ServiceFailed(#[source] Failure),
    #[error("schedule poster change outcome is unknown")]
    OutcomeUnknown(#[source] Failure),
    #[error("schedule poster post failed: {reason}")]
    Fault {
        reason: &'static str,
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },
    #[error(transparent)]
    Failed(Failure),
}

impl ChangeError {
    pub(super) fn fault(
        reason: &'static str,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::Fault {
            reason,
            source: Some(Box::new(source)),
        }
    }

    pub(super) fn failed(
        message: &'static str,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::Failed(Failure::wrap(message, source))
    }

    pub(super) const fn model_stage(&self) -> bool {
        matches!(self, Self::ServiceFailed(_) | Self::OutcomeUnknown(_))
    }
}
