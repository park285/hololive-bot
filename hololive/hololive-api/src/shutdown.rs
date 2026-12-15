use std::time::Duration;

pub const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);
pub const POOL_CLOSE_BUDGET: Duration = Duration::from_secs(5);
pub const PLANES_SHUTDOWN_BUDGET: Duration = SHUTDOWN_TIMEOUT.saturating_sub(POOL_CLOSE_BUDGET);

const SOURCE_OBSERVATION_DRAIN: Duration = Duration::from_secs(5);

pub fn fits_source_observation_shutdown(transaction_timeout: Duration) -> bool {
    transaction_timeout
        .saturating_mul(2)
        .saturating_add(SOURCE_OBSERVATION_DRAIN)
        <= PLANES_SHUTDOWN_BUDGET
}
