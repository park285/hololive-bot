mod connection;
mod deadline;
mod dual_window;
mod error;
mod kv;
mod queue;
mod script;
mod settings;
mod signal;
#[cfg(any(test, feature = "test-support"))]
pub mod testvalkey;
mod time;
mod window;

#[cfg(test)]
mod tests;

use hololive_shared::coordination::CoordinationError;

pub use connection::Valkey;
pub use dual_window::{DualSlidingWindow, DualWindowDecision, DualWindowRequest};
pub use error::Error;
pub(crate) use error::command;
pub use queue::Queue;
pub(crate) use script::CachedScript;
pub use settings::{Config, PortOutOfRange};
pub use signal::{Channel, Signal, Signaler, YOUTUBE_DELIVERY};
pub(crate) use time::{from_unix_millis, unix_millis};
pub use window::SlidingWindow;

impl From<Error> for CoordinationError {
    fn from(error: Error) -> Self {
        Self(Box::new(error))
    }
}
