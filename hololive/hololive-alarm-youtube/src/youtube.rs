use std::fmt;
use std::str::FromStr;

use thiserror::Error;

pub mod engine;
pub mod fence;
pub mod lifecycle;
pub mod payload;
pub mod resolver;
pub mod store;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeliveryStatus {
    Pending,
    Sending,
    Sent,
    Failed,
    Quarantined,
}

impl DeliveryStatus {
    pub const ALL: [Self; 5] = [
        Self::Pending,
        Self::Sending,
        Self::Sent,
        Self::Failed,
        Self::Quarantined,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Sending => "SENDING",
            Self::Sent => "SENT",
            Self::Failed => "FAILED",
            Self::Quarantined => "QUARANTINED",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("unknown youtube delivery status")]
pub struct ParseDeliveryStatusError;

impl FromStr for DeliveryStatus {
    type Err = ParseDeliveryStatusError;

    fn from_str(label: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|status| status.label() == label)
            .ok_or(ParseDeliveryStatusError)
    }
}

impl fmt::Display for DeliveryStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LedgerStatus {
    Sent,
    Quarantined,
}

impl LedgerStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Sent => "SENT",
            Self::Quarantined => "QUARANTINED",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("unknown youtube ledger status")]
pub struct ParseLedgerStatusError;

impl FromStr for LedgerStatus {
    type Err = ParseLedgerStatusError;

    fn from_str(label: &str) -> Result<Self, Self::Err> {
        [Self::Sent, Self::Quarantined]
            .into_iter()
            .find(|status| status.label() == label)
            .ok_or(ParseLedgerStatusError)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OutboxStatus {
    Pending,
    Sent,
    Failed,
}

impl OutboxStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Sent => "SENT",
            Self::Failed => "FAILED",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("unknown youtube outbox status")]
pub struct ParseOutboxStatusError;

impl FromStr for OutboxStatus {
    type Err = ParseOutboxStatusError;

    fn from_str(label: &str) -> Result<Self, Self::Err> {
        [Self::Pending, Self::Sent, Self::Failed]
            .into_iter()
            .find(|status| status.label() == label)
            .ok_or(ParseOutboxStatusError)
    }
}
