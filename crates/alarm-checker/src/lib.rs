use thiserror::Error;

mod build;
mod clock;
mod dedup;
mod error;
mod guardrail;
mod holodex;
mod metrics;
mod notifier;
mod policy;
mod recovery;
mod scan;
mod scheduler;
mod sessions;
mod stream;
mod targets;
mod tier;
mod work;

#[cfg(test)]
mod testing;

pub use clock::Clock;
pub use dedup::{DedupError, NOTIFICATION_TTL};
pub use error::Error;
use error::ledger_error;
pub use holodex::LiveSource;
pub use metrics::Metrics;
pub use policy::Policy;
pub use scheduler::{Checker, Parts, run};
use stream::{channel_of, ensure_scheduled, is_past, is_upcoming};

#[cfg(test)]
mod tests;
