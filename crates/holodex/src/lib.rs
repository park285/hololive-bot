mod breaker;
mod client;
mod config;
mod coordination;
mod error;
mod fill;
mod live;
mod metrics;
pub mod official;
mod org;
mod provider;
mod retryafter;
mod settings;
mod streams;

#[cfg(test)]
mod tests;

pub use client::Client;
pub use config::{Config, DistributedRateLimit, MAX_RETRY_ATTEMPTS};
pub use coordination::Coordination;
pub use error::Error;
pub use hololive_shared::coordination::{
    Cache, CoordinationError, CoordinationFuture, Decision, Limiter, SharedState,
};
pub use live::{Channel, Stream};
pub use org::{InvalidOrg, Org, SUPPORTED_ORG_PARAMS};
pub use provider::{Operation, OrgFailure, Provider, StreamsError};
pub use settings::Settings;

pub fn export(families: &mut hololive_shared::metrics::Families) {
    official::export_metrics(families);
    metrics::export(families);
}
