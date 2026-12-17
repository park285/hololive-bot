use std::future::Future;
use std::time::Duration;

use hololive_bot_commands::command::{CommandType, Context as CommandContext};
use hololive_shared::sha256::sha256;
use hololive_shared::valkey::{DualSlidingWindow, DualWindowDecision, DualWindowRequest, Error};
use hololive_shared::youtube::hex;

pub const ADMISSION_KEY_PREFIX: &str = "bot:command:{history-admission}";
pub const EXPENSIVE_ROOM_LIMIT: i64 = 40;
pub const EXPENSIVE_USER_LIMIT: i64 = 10;
pub const EXPENSIVE_WINDOW: Duration = Duration::from_mins(1);
const UNSTABLE_USER_ID: &str = "unknown";

pub trait AdmissionLimiter: Send + Sync {
    fn admit(
        &self,
        request: DualWindowRequest<'_>,
    ) -> impl Future<Output = Result<DualWindowDecision, Error>> + Send;
}

impl AdmissionLimiter for DualSlidingWindow {
    fn admit(
        &self,
        request: DualWindowRequest<'_>,
    ) -> impl Future<Output = Result<DualWindowDecision, Error>> + Send {
        Self::admit(self, request)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AdmissionError {
    #[error("command rate limited: retry after {retry_after:?}")]
    RateLimited { retry_after: Duration },
    #[error("command admission unavailable: {0}")]
    Unavailable(String),
}

pub struct CommandAdmission<L> {
    limiter: Option<L>,
}

impl<L: AdmissionLimiter> CommandAdmission<L> {
    pub const fn new(limiter: Option<L>) -> Self {
        Self { limiter }
    }

    pub async fn admit(
        &self,
        cmd_ctx: &CommandContext,
        command_type: CommandType,
    ) -> Result<(), AdmissionError> {
        let Some(scope) = admission_scope(command_type) else {
            return Ok(());
        };
        let limiter = self
            .limiter
            .as_ref()
            .ok_or_else(|| AdmissionError::Unavailable("limiter is not configured".to_owned()))?;
        validate_context(cmd_ctx)?;
        let member = admission_member(&cmd_ctx.message_id)?;
        let room_bucket = hashed_bucket(scope, "room", &cmd_ctx.room);
        let user_bucket = hashed_bucket(scope, "user", &cmd_ctx.user_id);
        let decision = limiter
            .admit(DualWindowRequest {
                member: &member,
                primary_bucket: &room_bucket,
                primary_limit: EXPENSIVE_ROOM_LIMIT,
                secondary_bucket: &user_bucket,
                secondary_limit: EXPENSIVE_USER_LIMIT,
                window: EXPENSIVE_WINDOW,
            })
            .await
            .map_err(|error| {
                AdmissionError::Unavailable(format!("evaluate command rate limit: {error}"))
            })?;
        if !decision.allowed {
            return Err(AdmissionError::RateLimited {
                retry_after: decision.retry_after,
            });
        }
        Ok(())
    }
}

pub const fn admission_scope(command_type: CommandType) -> Option<&'static str> {
    match command_type {
        CommandType::BroadcastHistory
        | CommandType::BroadcastThumbnail
        | CommandType::BroadcastTime => Some("history"),
        CommandType::Live => Some("live"),
        CommandType::SchedulePoster => Some("poster"),
        _ => None,
    }
}

fn validate_context(cmd_ctx: &CommandContext) -> Result<(), AdmissionError> {
    let user = cmd_ctx.user_id.trim();
    let stable_user = !user.is_empty() && !user.eq_ignore_ascii_case(UNSTABLE_USER_ID);
    if !stable_user || cmd_ctx.room.trim().is_empty() {
        return Err(AdmissionError::Unavailable(
            "stable user and room identities are required".to_owned(),
        ));
    }
    Ok(())
}

fn admission_member(message_id: &str) -> Result<String, AdmissionError> {
    let trimmed = message_id.trim();
    if trimmed.is_empty() {
        return Err(AdmissionError::Unavailable(
            "message identity is required".to_owned(),
        ));
    }
    Ok(hex(&sha256(trimmed.as_bytes())))
}

fn hashed_bucket(scope: &str, kind: &str, identity: &str) -> String {
    let digest = hex(&sha256(identity.trim().as_bytes()));
    format!("{scope}:{kind}:{digest}")
}
