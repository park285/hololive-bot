use std::time::Duration;

use envutil::Env;
use thiserror::Error;

use crate::failure::Failure;
use crate::runtimepolicy;

use super::{
    LoadError, OFFICIAL_SCHEDULE_DEFAULT_BASE_URL, OFFICIAL_SCHEDULE_DEFAULT_PAGE_CACHE_TTL,
    OFFICIAL_SCHEDULE_DEFAULT_TIMEOUT, Strict,
};

pub const DEFAULT_MAX_RESPONSE_BODY_BYTES: i64 = 2 << 20;

#[derive(Debug, Error)]
pub enum OfficialScheduleSettingsError {
    #[error("load official schedule runtime config: {0}")]
    Load(#[from] LoadError),
    #[error("OFFICIAL_SCHEDULE_TIMEOUT_SECONDS must be non-negative")]
    NegativeTimeout,
    #[error("OFFICIAL_SCHEDULE_PAGE_CACHE_TTL_SECONDS must be >= 0")]
    NegativePageCacheTtl,
}

#[derive(Debug, Error)]
pub enum OfficialScheduleValidationError {
    #[error(transparent)]
    Policy(#[from] Failure),
    #[error("OFFICIAL_SCHEDULE_TIMEOUT_SECONDS exceeds supported range")]
    TimeoutOverflow,
    #[error("MAX_RESPONSE_BODY_BYTES must be positive")]
    NonPositiveMaxResponseBodyBytes,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfficialScheduleSettings {
    pub base_url: String,
    pub timeout: Duration,
    pub page_cache_ttl: Duration,
    pub max_response_body_bytes: i64,
}

impl Default for OfficialScheduleSettings {
    fn default() -> Self {
        Self {
            base_url: OFFICIAL_SCHEDULE_DEFAULT_BASE_URL.to_owned(),
            timeout: OFFICIAL_SCHEDULE_DEFAULT_TIMEOUT,
            page_cache_ttl: OFFICIAL_SCHEDULE_DEFAULT_PAGE_CACHE_TTL,
            max_response_body_bytes: DEFAULT_MAX_RESPONSE_BODY_BYTES,
        }
    }
}

impl OfficialScheduleSettings {
    pub fn from_env(env: &Env) -> Result<Self, OfficialScheduleSettingsError> {
        let d = Self::default();
        let mut strict = Strict::new(env);
        let base_url = strict.string("OFFICIAL_SCHEDULE_BASE_URL", &d.base_url);
        let timeout_raw = strict.seconds(
            "OFFICIAL_SCHEDULE_TIMEOUT_SECONDS",
            time::Duration::seconds(15),
        );
        let cache_raw = strict.seconds(
            "OFFICIAL_SCHEDULE_PAGE_CACHE_TTL_SECONDS",
            time::Duration::seconds(15),
        );
        let max_response_body_bytes =
            strict.int64("MAX_RESPONSE_BODY_BYTES", d.max_response_body_bytes);
        strict.finish("load official schedule runtime config")?;

        let timeout = Duration::try_from(timeout_raw)
            .map_err(|_| OfficialScheduleSettingsError::NegativeTimeout)?;
        let page_cache_ttl = Duration::try_from(cache_raw)
            .map_err(|_| OfficialScheduleSettingsError::NegativePageCacheTtl)?;

        Ok(Self {
            base_url,
            timeout,
            page_cache_ttl,
            max_response_body_bytes,
        })
    }

    pub fn validate(&self) -> Result<(), OfficialScheduleValidationError> {
        runtimepolicy::validate_official_schedule_base_url(&self.base_url)?;
        let timeout = time::Duration::try_from(self.timeout)
            .map_err(|_| OfficialScheduleValidationError::TimeoutOverflow)?;
        runtimepolicy::validate_official_schedule_timeout(timeout)?;
        if self.max_response_body_bytes <= 0 {
            return Err(OfficialScheduleValidationError::NonPositiveMaxResponseBodyBytes);
        }
        Ok(())
    }
}
