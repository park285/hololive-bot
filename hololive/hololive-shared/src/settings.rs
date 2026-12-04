mod logging;
mod postgres;
mod strict;
#[cfg(test)]
mod tests;

pub use logging::LoggingSettings;
pub use postgres::{PostgresSettings, SslModeError, validate_postgres_ssl_mode};
pub use strict::{EnvError, EnvErrors, LoadError, Strict};

pub const ENVIRONMENT_PRODUCTION: &str = "production";

pub fn is_production(environment: &str) -> bool {
    environment
        .trim()
        .eq_ignore_ascii_case(ENVIRONMENT_PRODUCTION)
}
