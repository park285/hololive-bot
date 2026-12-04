#[cfg(test)]
mod tests;

use std::fmt;
use std::time::Duration;

use crate::failure::Failure;

pub const SCHEME_HTTPS: &str = "https";
pub const ENVIRONMENT_PRODUCTION: &str = "production";
pub const POSTGRES_SSL_MODE_VERIFY_FULL: &str = "verify-full";

pub const RUNTIME_BOT: &str = "bot";
pub const RUNTIME_ALARM_WORKER: &str = "alarm-worker";
pub const RUNTIME_ADMIN_API: &str = "admin-api";
pub const RUNTIME_COLLECTOR: &str = "collector";

pub const NOTIFICATION_EGRESS_ROLE_ENV: &str = "NOTIFICATION_EGRESS_ROLE";
pub const NOTIFICATION_SCHEDULER_ROLE_ENV: &str = "NOTIFICATION_SCHEDULER_ROLE";
pub const NOTIFICATION_EGRESS_ROLE_OWNER: &str = "owner";
pub const NOTIFICATION_EGRESS_ROLE_PRODUCER: &str = "producer";
pub const NOTIFICATION_EGRESS_ROLE_OFF: &str = "off";
pub const NOTIFICATION_SCHEDULER_ROLE_WORKER: &str = "worker";
pub const NOTIFICATION_SCHEDULER_ROLE_OFF: &str = "off";

pub const POSTGRES_SCRAPER_ROLE_USER: &str = "hololive_scraper";
pub const POSTGRES_RUNTIME_ROLE_USER: &str = "hololive_runtime";
pub const POSTGRES_ALARM_WORKER_ROLE_USER: &str = "hololive_alarm_worker";
pub const POSTGRES_COLLECTOR_A_ROLE_USER: &str = "hololive_collector_a";
pub const POSTGRES_COLLECTOR_B_ROLE_USER: &str = "hololive_collector_b";
pub const POSTGRES_COLLECTOR_C_ROLE_USER: &str = "hololive_collector_c";
pub const POSTGRES_COLLECTOR_D_ROLE_USER: &str = "hololive_collector_d";

const MAX_PROFILE_MILLIS: i64 = 30 * 24 * 60 * 60 * 1000;
const KNOWN_SSL_MODES: [&str; 6] = [
    "disable",
    "allow",
    "prefer",
    "require",
    "verify-ca",
    POSTGRES_SSL_MODE_VERIFY_FULL,
];

pub fn is_production(environment: &str) -> bool {
    environment
        .trim()
        .eq_ignore_ascii_case(ENVIRONMENT_PRODUCTION)
}

pub fn postgres_collector_role_user(instance_id: &str) -> Option<&'static str> {
    match instance_id {
        "collector-a" => Some(POSTGRES_COLLECTOR_A_ROLE_USER),
        "collector-b" => Some(POSTGRES_COLLECTOR_B_ROLE_USER),
        "collector-c" => Some(POSTGRES_COLLECTOR_C_ROLE_USER),
        "collector-d" => Some(POSTGRES_COLLECTOR_D_ROLE_USER),
        _ => None,
    }
}

pub fn validate_no_notification_egress_ownership(
    runtime: &str,
    egress_role: &str,
    scheduler_role: &str,
) -> Result<(), Failure> {
    validate_notification_role_env_values(egress_role, scheduler_role)?;
    reject_reserved_egress_roles(runtime, egress_role, scheduler_role)
}

pub fn validate_notification_role_env_values(
    egress_role: &str,
    scheduler_role: &str,
) -> Result<(), Failure> {
    validate_known_role(
        NOTIFICATION_EGRESS_ROLE_ENV,
        egress_role,
        &[
            NOTIFICATION_EGRESS_ROLE_OWNER,
            NOTIFICATION_EGRESS_ROLE_PRODUCER,
            NOTIFICATION_EGRESS_ROLE_OFF,
        ],
    )?;
    validate_known_role(
        NOTIFICATION_SCHEDULER_ROLE_ENV,
        scheduler_role,
        &[
            NOTIFICATION_SCHEDULER_ROLE_WORKER,
            NOTIFICATION_SCHEDULER_ROLE_OFF,
        ],
    )
}

pub fn reject_reserved_egress_roles(
    runtime: &str,
    egress_role: &str,
    scheduler_role: &str,
) -> Result<(), Failure> {
    if matches_notification_role(egress_role, &[NOTIFICATION_EGRESS_ROLE_OWNER]) {
        return Err(Failure::new(format!(
            "{runtime} must not own proactive notification egress; {NOTIFICATION_EGRESS_ROLE_ENV}={NOTIFICATION_EGRESS_ROLE_OWNER} is reserved for alarm-worker"
        )));
    }
    if matches_notification_role(scheduler_role, &[NOTIFICATION_SCHEDULER_ROLE_WORKER]) {
        return Err(Failure::new(format!(
            "{runtime} must not run the alarm scheduler role; {NOTIFICATION_SCHEDULER_ROLE_ENV}={NOTIFICATION_SCHEDULER_ROLE_WORKER} is reserved for alarm-worker"
        )));
    }
    Ok(())
}

pub fn require_notification_role_env(
    runtime: &str,
    key: &str,
    value: &str,
    allowed: &[&str],
) -> Result<(), Failure> {
    if matches_notification_role(value, allowed) {
        return Ok(());
    }
    Err(Failure::new(format!(
        "{runtime} production requires {key}={}",
        allowed.join("|")
    )))
}

fn validate_known_role(key: &str, value: &str, allowed: &[&str]) -> Result<(), Failure> {
    if value.is_empty() || matches_notification_role(value, allowed) {
        return Ok(());
    }
    Err(Failure::new(format!("unsupported {key}={value}")))
}

pub fn matches_notification_role(value: &str, allowed: &[&str]) -> bool {
    allowed
        .iter()
        .any(|candidate| value.eq_ignore_ascii_case(candidate))
}

pub fn validate_api_secret_key(environment: &str, api_key: &str) -> Result<(), Failure> {
    if !is_production(environment) || !api_key.trim().is_empty() {
        return Ok(());
    }
    Err(Failure::new("API_SECRET_KEY is required in production"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SslModeError {
    Required,
    Invalid(String),
    Insecure(String),
}

impl fmt::Display for SslModeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Required => f.write_str("POSTGRES_SSLMODE is required"),
            Self::Invalid(mode) => write!(f, "invalid POSTGRES_SSLMODE: {mode}"),
            Self::Insecure(mode) => write!(
                f,
                "POSTGRES_SSLMODE={mode} is not allowed in production; use verify-full with POSTGRES_SSLROOTCERT"
            ),
        }
    }
}

impl std::error::Error for SslModeError {}

pub fn validate_postgres_ssl_mode(
    environment: &str,
    ssl_mode: &str,
    socket_path: &str,
) -> Result<(), SslModeError> {
    let mode = ssl_mode.trim().to_lowercase();
    if mode.is_empty() {
        return Err(SslModeError::Required);
    }
    if !KNOWN_SSL_MODES.contains(&mode.as_str()) {
        return Err(SslModeError::Invalid(ssl_mode.to_owned()));
    }
    let socket_without_tls = !socket_path.is_empty() && mode == "disable";
    if is_production(environment) && mode != POSTGRES_SSL_MODE_VERIFY_FULL && !socket_without_tls {
        return Err(SslModeError::Insecure(ssl_mode.to_owned()));
    }
    Ok(())
}

pub fn validate_holodex_api_key(api_key: &str) -> Result<(), Failure> {
    if api_key.trim().is_empty() {
        return Err(Failure::new("HOLODEX_API_KEY is required"));
    }
    Ok(())
}

pub fn validate_holodex_timeout(timeout: time::Duration) -> Result<Duration, Failure> {
    positive(timeout, "HOLODEX_TIMEOUT_SECONDS must be positive")
}

pub fn validate_official_schedule_timeout(timeout: time::Duration) -> Result<Duration, Failure> {
    positive(
        timeout,
        "OFFICIAL_SCHEDULE_TIMEOUT_SECONDS must be positive",
    )
}

fn positive(value: time::Duration, message: &'static str) -> Result<Duration, Failure> {
    Duration::try_from(value)
        .ok()
        .filter(|value| !value.is_zero())
        .ok_or_else(|| Failure::new(message))
}

pub fn validate_official_schedule_base_url(raw: &str) -> Result<(), Failure> {
    let trimmed = raw.trim();
    let (origin, suffix) = trimmed
        .find(['?', '#'])
        .map_or((trimmed, false), |index| (&trimmed[..index], true));
    let https = origin
        .split_at_checked(SCHEME_HTTPS.len() + 3)
        .is_some_and(|(prefix, rest)| {
            prefix.eq_ignore_ascii_case("https://") && !rest.is_empty() && !rest.starts_with('/')
        });
    let uri = if https {
        Some(
            origin
                .parse::<http::Uri>()
                .map_err(|error| Failure::wrap("parse OFFICIAL_SCHEDULE_BASE_URL", error))?,
        )
    } else {
        None
    };
    let Some(uri) = uri.filter(|uri| uri.host().is_some_and(|host| !host.is_empty())) else {
        return Err(Failure::new(
            "OFFICIAL_SCHEDULE_BASE_URL must be an HTTPS origin",
        ));
    };
    let userinfo = uri
        .authority()
        .is_some_and(|authority| authority.as_str().contains('@'));
    if userinfo || !matches!(uri.path(), "" | "/") {
        return Err(Failure::new(
            "OFFICIAL_SCHEDULE_BASE_URL must not contain userinfo or path",
        ));
    }
    if suffix {
        return Err(Failure::new(
            "OFFICIAL_SCHEDULE_BASE_URL must not contain query or fragment",
        ));
    }
    Ok(())
}

pub fn positive_value_problems(values: &[(&str, i64)]) -> Vec<String> {
    values
        .iter()
        .filter(|(_, value)| !(1..=MAX_PROFILE_MILLIS).contains(value))
        .map(|(name, _)| format!("{name} must be in 1..{MAX_PROFILE_MILLIS}"))
        .collect()
}

pub fn join_worker_profile_problems(role: &str, mut problems: Vec<String>) -> Result<(), Failure> {
    if problems.is_empty() {
        return Ok(());
    }
    problems.sort();
    Err(Failure::new(format!(
        "validate Hololive {role} worker profile: {}",
        problems.join("; ")
    )))
}
