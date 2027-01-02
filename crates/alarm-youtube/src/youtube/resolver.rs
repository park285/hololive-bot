use super::delivery::Delivery;
use super::{DeliveryStatus, LedgerStatus};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
pub enum Outcome {
    Active,
    Fulfilled,
    Unresolved,
    InFlight,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
pub enum InvariantReason {
    InvalidSnapshot,
    NonCanonicalIdentity,
    #[strum(serialize = "ledger_quarantine_and_sending")]
    LedgerQuarantineSending,
    TerminalLedgerMissing,
}

pub type Resolution = Result<Outcome, InvariantReason>;

pub const fn label(resolution: Resolution) -> &'static str {
    match resolution {
        Ok(outcome) => outcome.into_str(),
        Err(_) => "invariant_breach",
    }
}

const fn valid(row: &Delivery) -> bool {
    row.id > 0
        && row.outbox_id > 0
        && row.attempt_count >= 0
        && row.row_version >= 0
        && (row.locked_at.is_some() || !matches!(row.status, DeliveryStatus::Sending))
}

pub const fn resolve(row: &Delivery, ledger: Option<LedgerStatus>) -> Resolution {
    if !valid(row) {
        return Err(InvariantReason::InvalidSnapshot);
    }
    match (ledger, row.status) {
        (Some(LedgerStatus::Sent), _) => Ok(Outcome::Fulfilled),
        (Some(LedgerStatus::Quarantined), DeliveryStatus::Sending) => {
            Err(InvariantReason::LedgerQuarantineSending)
        }
        (Some(LedgerStatus::Quarantined), _) => Ok(Outcome::Unresolved),
        (None, DeliveryStatus::Sent | DeliveryStatus::Quarantined) => {
            Err(InvariantReason::TerminalLedgerMissing)
        }
        (None, DeliveryStatus::Sending) => Ok(Outcome::InFlight),
        (None, DeliveryStatus::Pending) => Ok(Outcome::Active),
        (None, DeliveryStatus::Failed) => Ok(Outcome::Failed),
    }
}
